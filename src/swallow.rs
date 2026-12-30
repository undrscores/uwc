//! Swallowing: a program started from a terminal takes the terminal's place until it closes, so looking at a
//! picture or a video from the shell does not leave an idle terminal next to it. Terminals do this when a rule
//! says so (`rule { match app-id="foot"; swallow true }`); `open { swallow false }` is for programs that should
//! not take the place.
//!
//! The terminal is minimized meanwhile, so `restore-window` brings it back early.

use crate::{
    client::{Client, Shell},
    state::Uwc,
};

/// The processes above `pid`, nearest first.
fn ancestors(pid: i32) -> Vec<i32> {
    let mut found = Vec::new();
    let mut at = pid;
    while found.len() < 64 {
        // "PID (NAME) STATE PPID ...", where NAME may have anything in it, also brackets.
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{at}/stat")) else { break };
        let ppid = stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(1)?.parse().ok());
        match ppid {
            Some(p) if p > 1 => found.push(p),
            _ => break,
        }
        at = found[found.len() - 1];
    }
    found
}

impl Uwc {
    fn pid_of(&self, c: &Client) -> Option<i32> {
        use smithay::reexports::wayland_server::Resource;
        match &c.shell {
            Shell::Wayland(_) => Some(c.surface()?.client()?.get_credentials(&self.display_handle).ok()?.pid),
            Shell::X11(x) => x.pid().map(|p| p as i32),
        }
    }

    /// The terminal whose place the new window `i` takes.
    pub fn swallower(&self, i: usize) -> Option<usize> {
        let c = &self.clients[i];
        if c.open.swallow == Some(false) || c.open.minimized || c.fullscreen {
            return None;
        }
        let terminal = |t: &Client| {
            t.id != c.id
                && t.mapped
                && t.minimized == 0
                && !self.tabs.is_behind(t.id)
                && !t.fullscreen
                && self.deco_for(t).swallow
        };
        let terminals: Vec<(usize, i32)> = (0..self.clients.len())
            .filter(|&t| terminal(&self.clients[t]))
            .filter_map(|t| Some((t, self.pid_of(&self.clients[t])?)))
            .collect();
        if terminals.is_empty() || self.parent_of(i).is_some() {
            return None;
        }
        // One process may have many terminal windows (foot --server); which one it was cannot be seen from here,
        // so it is the one used last.
        ancestors(self.pid_of(c)?).into_iter().find_map(|above| {
            let its = terminals.iter().filter(|(_, pid)| *pid == above).map(|(t, _)| *t);
            its.max_by_key(|&t| (self.focus == Some(self.clients[t].id), self.clients[t].used))
        })
    }

    /// Terminal `terminal` makes room for its program's window `id`.
    pub fn swallow(&mut self, terminal: u32, id: u32) {
        let Some(t) = self.client_index(terminal) else { return };
        self.stamps.minimized += 1;
        self.clients[t].minimized = self.stamps.minimized;
        self.clients[t].swallowed_by = Some(id);
        self.tile_replace(terminal, id);
        self.tabs.rename(terminal, id);
        if self.focus == Some(terminal) {
            self.focus_client(Some(id));
        }
    }

    /// Window `i` is about to go: the terminal whose place it took comes back, where the window was. Returns it if
    /// it should have the keyboard.
    pub fn swallowed_back(&mut self, i: usize) -> Option<u32> {
        let c = &self.clients[i];
        let (id, rect, tags, pin, pin_mon) = (c.id, c.rect(), c.tags, c.pin, c.pin_mon);
        let moved = !c.fullscreen && c.maximized.is_none();
        let t = self.clients.iter().position(|t| t.swallowed_by == Some(id))?;
        let terminal = self.clients[t].id;
        self.tile_replace(id, terminal);
        self.tabs.rename(id, terminal);
        let t = &mut self.clients[t];
        (t.minimized, t.swallowed_by) = (0, None);
        if t.pin.is_some() != pin.is_some() {
            t.maximized = None;
        }
        (t.tags, t.pin_mon) = (tags, pin_mon);
        if moved && t.maximized.is_none() {
            let size = t.rect().size;
            let off = ((rect.size.w - size.w) / 2.0, (rect.size.h - size.h) / 2.0);
            t.canvas = ((rect.loc.x + off.0).round(), (rect.loc.y + off.1).round()).into();
            t.pin = pin.map(|p| (p.x + off.0, p.y + off.1).into());
        }
        (self.focus == Some(id)).then_some(terminal)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_processes_above_this_one() {
        let mut child = std::process::Command::new("sleep").arg("5").spawn().unwrap();
        let me = std::process::id() as i32;
        let above = super::ancestors(child.id() as i32);
        assert_eq!(above[0], me);
        assert_eq!(above[1..], super::ancestors(me));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(super::ancestors(1).is_empty());
    }
}
