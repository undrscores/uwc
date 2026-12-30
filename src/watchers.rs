//! Who keeps looking at the screen: a program that shares it or makes a film of it. `watched` in the state says so, for a
//! bar to show. (Whoever takes one picture is none of them.)

use std::time::{Duration, Instant};

use smithay::reexports::wayland_server::{backend::ClientId, Resource};

use crate::{protocol::Watcher, state::Uwc};

/// Who has looked for longer than this keeps looking.
const LONG: Duration = Duration::from_secs(1);
/// And who has not for this long has stopped.
const GAP: Duration = Duration::from_secs(3);

/// What pictures are taken of.
#[derive(Clone, PartialEq)]
pub enum Seen {
    Monitor(String),
    Window(u32),
}

struct Watch {
    client: ClientId,
    pid: i32,
    seen: Seen,
    since: Instant,
    last: Instant,
}

#[derive(Default)]
pub struct Watchers {
    all: Vec<Watch>,
    /// As the state has them.
    pub told: Vec<Watcher>,
}

impl Uwc {
    /// The program that `frame` belongs to asks for a picture.
    pub fn watched_by(&mut self, frame: &impl Resource, seen: Seen) {
        let Some(client) = frame.client() else { return };
        let now = Instant::now();
        let all = &mut self.captures.watchers.all;
        match all.iter_mut().find(|w| w.client == client.id() && w.seen == seen) {
            Some(w) => w.last = now,
            None => {
                let pid = client.get_credentials(&self.display_handle).map_or(0, |c| c.pid);
                all.push(Watch { client: client.id(), pid, seen, since: now, last: now });
            }
        }
    }

    /// Now and then: who began, and who has stopped.
    pub fn watchers_check(&mut self) {
        let mut watchers = std::mem::take(&mut self.captures.watchers);
        if watchers.all.is_empty() && watchers.told.is_empty() {
            return;
        }
        let now = Instant::now();
        // (Nothing moves on the screen: it waits for the next picture.)
        let c = &self.captures;
        let waits = |w: &Watch| {
            c.ext.waits(&w.client, &w.seen)
                || c.screencopy.waits(&w.client, &w.seen)
                || c.export.waits(&w.client, &w.seen)
        };
        watchers.all.retain(|w| now - w.last < GAP || waits(w));
        let keeps = |w: &&Watch| (if waits(w) { now } else { w.last }) - w.since >= LONG;
        let tell = |w: &Watch| {
            let program = std::fs::read_to_string(format!("/proc/{}/comm", w.pid)).unwrap_or_default();
            let (monitor, window) = match &w.seen {
                Seen::Monitor(name) => (Some(name.clone()), None),
                Seen::Window(id) => (None, Some(*id)),
            };
            Watcher { program: program.trim_end().into(), pid: w.pid, monitor, window }
        };
        let told = watchers.all.iter().filter(keeps).map(tell).collect();
        self.ipc.dirty |= watchers.told != told;
        watchers.told = told;
        self.captures.watchers = watchers;
    }
}
