//! Waits for the config to change, or a file that belongs to it. The kernel says when something happened in a directory
//! on the way to one of them (inotify); whether it is about these files is seen from their `stamp`. Where the kernel
//! cannot say it (it has a limit for that), they are looked at twice a second.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    ffi::OsString,
    os::fd::OwnedFd,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
use smithay::reexports::calloop::{
    generic::Generic,
    timer::{TimeoutAction, Timer},
    Interest, Mode, PostAction, RegistrationToken,
};

use super::Stamp;
use crate::state::Uwc;

/// Editors move the old file away before the new one is there, and rebuilding a system changes many: all of that is
/// one change.
const SETTLE: Duration = Duration::from_millis(100);
/// Without help from the kernel.
const LOOK: Duration = Duration::from_millis(500);

#[derive(Default)]
pub struct Watch {
    /// The files as they were when they were read.
    stamps: Vec<Option<Stamp>>,
    source: Option<RegistrationToken>,
}

/// The directories where a change can make `file` another one, and whether it is what is in them that counts (it itself,
/// a link on the way to it, or what is missing) or only that they stay where they are.
fn directories(file: &Path) -> BTreeMap<PathBuf, bool> {
    let mut found = BTreeMap::new();
    let names = |p: &Path| -> Vec<OsString> {
        let named = |c: &Component| matches!(c, Component::Normal(_) | Component::ParentDir);
        p.components().filter(named).map(|c| c.as_os_str().to_owned()).collect()
    };
    let mut at = PathBuf::from("/");
    let mut left: VecDeque<_> = std::path::absolute(file).map_or(Vec::new(), |f| names(&f)).into();
    let mut links = 0;
    while let Some(name) = left.pop_front() {
        if name == ".." {
            at.pop();
            continue;
        }
        let next = at.join(&name);
        let is = std::fs::symlink_metadata(&next).map(|m| m.file_type());
        if is.as_ref().is_ok_and(std::fs::FileType::is_dir) {
            found.entry(at).or_insert(false);
            at = next;
            continue;
        }
        found.insert(at.clone(), true);
        // (As many as the kernel follows.)
        let Some(to) = std::fs::read_link(&next).ok().filter(|_| links < 40) else { break };
        links += 1;
        if to.is_absolute() {
            at = "/".into();
        }
        names(&to).into_iter().rev().for_each(|n| left.push_front(n));
    }
    found
}

/// Can be read when something happens to one of `files`. None: the kernel does not say all of it.
fn notify(files: &[PathBuf]) -> Option<OwnedFd> {
    let fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).ok()?;
    let itself = WatchFlags::DELETE_SELF | WatchFlags::MOVE_SELF;
    let inside = WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::MOVED_FROM
        | WatchFlags::MOVED_TO
        | WatchFlags::CLOSE_WRITE
        | WatchFlags::ATTRIB;
    for (dir, counts) in files.iter().flat_map(|f| directories(f)) {
        // (One directory can be on the way to several of them.)
        let what = WatchFlags::MASK_ADD | itself | if counts { inside } else { WatchFlags::empty() };
        let done = inotify::add_watch(&fd, &dir, what);
        if counts && done.is_err() {
            tracing::info!("cannot watch {}: the config is looked at twice a second", dir.display());
            return None;
        }
    }
    Some(fd)
}

impl Uwc {
    /// From now on, a change of the config's files has them read again.
    pub fn config_watch(&mut self) {
        if let Some(old) = self.config_file.watch.source.take() {
            self.loop_handle.remove(old);
        }
        let files = &self.config.files;
        let source = notify(files).and_then(|fd| {
            // (What happened is not read: this one has done its work, and the next one begins from how it is then.)
            let happened = |_, _: &mut _, state: &mut Uwc| {
                state.config_file.watch.source = state.config_look_after(SETTLE);
                Ok(PostAction::Remove)
            };
            self.loop_handle.insert_source(Generic::new(fd, Interest::READ, Mode::Level), happened).ok()
        });
        let source = source.or_else(|| self.config_look_after(LOOK));
        // (After that, so that nothing gets lost in between.)
        let stamps = files.iter().map(|f| super::stamp(f)).collect();
        self.config_file.watch = Watch { stamps, source };
    }

    /// The files are these now, as they were just read.
    pub fn config_watch_too(&mut self, files: &[PathBuf]) {
        if self.config.files == files {
            return;
        }
        let was = std::mem::replace(&mut self.config.files, files.to_vec());
        let known: HashMap<_, _> = was.into_iter().zip(std::mem::take(&mut self.config_file.watch.stamps)).collect();
        self.config_watch();
        // What changed while it was read was not noticed by anybody.
        let mut missed = false;
        for (file, now) in files.iter().zip(&mut self.config_file.watch.stamps) {
            if let Some(was) = known.get(file) {
                missed |= was != now;
                *now = *was;
            }
        }
        if missed {
            if let Some(old) = self.config_file.watch.source.take() {
                self.loop_handle.remove(old);
            }
            self.config_file.watch.source = self.config_look_after(SETTLE);
        }
    }

    fn config_look_after(&self, time: Duration) -> Option<RegistrationToken> {
        let look = |_: Instant, (): &mut (), state: &mut Uwc| {
            state.config_file.watch.source = None;
            state.config_look();
            TimeoutAction::Drop
        };
        self.loop_handle.insert_source(Timer::from_duration(time), look).ok()
    }

    /// Something happened: is it about the config?
    fn config_look(&mut self) {
        let was = std::mem::take(&mut self.config_file.watch.stamps);
        self.config_watch();
        if self.config_file.watch.stamps != was && self.reload_config().is_ok() {
            tracing::info!("config reloaded");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_link_on_the_way_counts() {
        let dir = std::env::temp_dir().join(format!("uwc-watch-{}", std::process::id()));
        // (The directory for temporary files may be a link itself.)
        std::fs::create_dir_all(dir.join("etc/xdg/uwc")).unwrap();
        let dir = dir.canonicalize().unwrap();
        std::fs::create_dir_all(dir.join("store/one/uwc")).unwrap();
        std::fs::write(dir.join("store/one/uwc/config.kdl"), "").unwrap();
        std::os::unix::fs::symlink("../store/one", dir.join("etc/static")).unwrap();
        let to = dir.join("etc/static/uwc/config.kdl");
        std::os::unix::fs::symlink(&to, dir.join("etc/xdg/uwc/config.kdl")).unwrap();
        let count = |file: &str| {
            let all = directories(&dir.join(file)).into_iter().filter(|d| d.1).map(|d| d.0);
            all.map(|d| d.strip_prefix(&dir).unwrap().to_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        assert_eq!(count("etc/xdg/uwc/config.kdl"), ["etc", "etc/xdg/uwc", "store/one/uwc"]);
        assert_eq!(count("etc/xdg/../xdg/uwc/none.kdl"), ["etc/xdg/uwc"]);
        assert_eq!(count("none/uwc/config.kdl"), [""], "the first directory that is missing");
        assert_eq!(directories(&dir.join("none")).get(Path::new("/")), Some(&false));
        // One that goes in a circle ends too.
        std::os::unix::fs::symlink("round", dir.join("round")).unwrap();
        assert_eq!(count("round"), [""]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
