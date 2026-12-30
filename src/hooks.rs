//! Event hooks: run a command when something happens, so a desktop can be scripted without a bar or
//! a listener process (`uwc msg subscribe` still exists for anything richer).
//!
//! ```kdl
//! hooks {
//!     window-open  "notify-send opened \"$UWC_TITLE\""
//!     window-close "echo closed $UWC_APP_ID >> ~/.cache/uwc-closed"
//!     focus        "~/.config/uwc/on-focus"
//!     tag-change   "pkill -RTMIN+8 waybar"
//!     urgent       "canberra-gtk-play -i bell"
//!     lid-close    "uwc msg dpms off"
//! }
//! ```
//!
//! Window titles and app-ids come from the apps: quote them (`"$UWC_TITLE"`) and never `eval` them or build
//! another command from them.
//!
//! Each command runs through `sh -c` with the event in its environment: `UWC_EVENT`, and for
//! window events `UWC_WINDOW_ID`, `UWC_APP_ID`, `UWC_TITLE` and `UWC_TAGS` (a bit mask, tag 1 = 1);
//! `UWC_TAGSET` is the tags in view. Commands run in the background and must not rely on uwc waiting
//! for them.

use smithay::reexports::rustix::{
    self,
    process::{getrlimit, prlimit, setrlimit, Pid, Resource, Rlimit},
};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;

use crate::state::Uwc;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hook {
    WindowOpen,
    WindowClose,
    Focus,
    TagChange,
    Urgent,
    LidClose,
    LidOpen,
    TabletModeOn,
    TabletModeOff,
}

const NAMES: &[(&str, Hook)] = &[
    ("window-open", Hook::WindowOpen),
    ("window-close", Hook::WindowClose),
    ("focus", Hook::Focus),
    ("tag-change", Hook::TagChange),
    ("urgent", Hook::Urgent),
    ("lid-close", Hook::LidClose),
    ("lid-open", Hook::LidOpen),
    ("tablet-mode-on", Hook::TabletModeOn),
    ("tablet-mode-off", Hook::TabletModeOff),
];

/// The command for each event that has one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Hooks(Vec<(Hook, String)>);

impl Hooks {
    /// The `hooks { ... }` section: one command per event.
    pub fn parse(node: &crate::kdl::Node) -> anyhow::Result<Hooks> {
        let mut h = Hooks::default();
        for k in &node.kids {
            let cmd = k.args.first().and_then(|a| a.as_str());
            let cmd =
                cmd.ok_or_else(|| anyhow::anyhow!("hook `{}` needs a command in quotes (line {})", k.name, k.line))?;
            let Some((_, hook)) = NAMES.iter().find(|(n, _)| *n == k.name) else {
                let known: Vec<&str> = NAMES.iter().map(|(n, _)| *n).collect();
                anyhow::bail!("unknown hook `{}` (line {}); known: {}", k.name, k.line, known.join(", "));
            };
            h.0.retain(|(x, _)| x != hook);
            h.0.push((*hook, cmd.to_string()));
        }
        Ok(h)
    }

    pub fn command(&self, hook: Hook) -> Option<&str> {
        self.0.iter().find(|(h, c)| *h == hook && !c.is_empty()).map(|(_, c)| c.as_str())
    }
}

/// A switch in the machine itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Switch {
    /// On is closed.
    Lid,
    /// On is folded over, or without its keyboard.
    TabletMode,
}

impl Uwc {
    /// Run the command for `hook`, if one is set, with window `client` (an index) described in its
    /// environment.
    pub fn run_hook(&self, hook: Hook, client: Option<usize>) {
        let Some(cmd) = self.config.hooks.command(hook) else { return };
        let name = NAMES.iter().find(|(_, h)| *h == hook).map_or("", |(n, _)| n);
        let mut c = self.command("sh");
        c.args(["-c", cmd]).env("UWC_EVENT", name).env("UWC_TAGSET", self.tagset.to_string());
        if let Some(w) = client.and_then(|i| self.clients.get(i)) {
            c.env("UWC_WINDOW_ID", w.id.to_string())
                .env("UWC_APP_ID", w.app_id())
                .env("UWC_TITLE", w.title())
                .env("UWC_TAGS", w.tags.to_string());
        }
        // (The log says it if it does not.)
        let _ = run_apart(c, name);
    }

    /// The lid was closed or opened, or the machine folded into a tablet or back.
    pub fn switched(&mut self, which: Switch, on: bool) {
        tracing::info!("{which:?}: {}", if on { "on" } else { "off" });
        self.run_hook(
            match (which, on) {
                (Switch::Lid, true) => Hook::LidClose,
                (Switch::Lid, false) => Hook::LidOpen,
                (Switch::TabletMode, true) => Hook::TabletModeOn,
                (Switch::TabletMode, false) => Hook::TabletModeOff,
            },
            None,
        );
    }

    /// `program`, to be run in the session: it finds uwc, and has the variables of `environment { }`.
    pub fn command(&self, program: &str) -> Command {
        let mut c = Command::new(program);
        c.env("WAYLAND_DISPLAY", &self.socket_name)
            .env("UWC_SOCKET", &self.ipc.path)
            .env("XDG_CURRENT_DESKTOP", "uwc")
            .stdin(Stdio::null());
        for (name, value) in &self.config.environment {
            match value {
                Some(v) => c.env(name, v),
                None => c.env_remove(name),
            };
        }
        c
    }

    /// The `startup { }` section, once: everything is up.
    pub fn run_startup(&mut self) {
        for action in self.config.startup.clone() {
            self.run_action(&action);
        }
    }
}

/// How many files uwc could have open at first.
static FILES: OnceLock<Rlimit> = OnceLock::new();

/// Every picture that a program shares is an open file here too, and a session may have no more than 1024 of them unless
/// it asks: with that many, programs lose their connection. So this asks for all there can be.
pub fn ask_for_files() {
    let now = *FILES.get_or_init(|| getrlimit(Resource::Nofile));
    if let Err(e) = setrlimit(Resource::Nofile, Rlimit { current: now.maximum, ..now }) {
        tracing::warn!("no more than {:?} open files: {e}", now.current);
    }
}

/// Starts `c`, with what it would have had without uwc: old programs cannot count further than 1024 files. (Right after
/// its start and not before that, for which all of uwc would have to be copied: programs do not look that soon.)
fn begin(c: &mut Command) -> std::io::Result<Child> {
    let child = c.spawn()?;
    if let Some(files) = FILES.get() {
        let _ = prlimit(Pid::from_raw(child.id() as i32), Resource::Nofile, *files);
    }
    Ok(child)
}

/// What `-s` started, with everything that this started in turn and that did not go its own way (`setsid`).
pub struct Startup(Option<Pid>);

impl Startup {
    pub fn run(mut c: Command) -> Startup {
        use std::os::unix::process::CommandExt;
        let child = begin(c.process_group(0)).map_err(|e| tracing::warn!("startup: {e}"));
        let Ok(mut child) = child else { return Startup(None) };
        let pid = Pid::from_raw(child.id() as i32);
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Startup(pid)
    }

    /// The session is over. Programs with a window or a bar go by themselves, but a script that keeps starting one
    /// again would go on for good. (The group is there as long as one of it is, also when the first has ended.)
    pub fn end(self) {
        if let Some(p) = self.0 {
            let _ = rustix::process::kill_process_group(p, rustix::process::Signal::TERM);
        }
    }
}

/// Start `c` and leave it to itself; `what` is for the log if it cannot be started.
pub fn run_apart(mut c: Command, what: &str) -> std::io::Result<()> {
    match begin(&mut c) {
        // Reap it so it doesn't linger as a zombie.
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        Err(e) => {
            tracing::warn!("{what}: {e}");
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_known_hooks_and_rejects_the_rest() {
        let nodes = crate::kdl::parse("hooks {\n window-open \"a\"\n tag-change \"b\"\n}").unwrap();
        let h = Hooks::parse(&nodes[0]).unwrap();
        assert_eq!(
            [Hook::WindowOpen, Hook::TagChange, Hook::Focus].map(|x| h.command(x)),
            [Some("a"), Some("b"), None]
        );
        let bad = crate::kdl::parse("hooks { sunrise \"x\" }").unwrap();
        assert!(Hooks::parse(&bad[0]).unwrap_err().to_string().contains("unknown hook `sunrise`"));
        let none = crate::kdl::parse("hooks { focus }").unwrap();
        assert!(Hooks::parse(&none[0]).is_err());
    }
}
