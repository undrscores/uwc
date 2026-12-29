//! Variable refresh rate (adaptive sync): the monitor waits for uwc's frames instead of the other way round. Set
//! per monitor: always, or only while a fullscreen window (a game, a film) is on it.

use crate::{config::Vrr, state::Uwc};

impl Uwc {
    /// The setting of an output.
    pub fn vrr_of(&self, output: &str) -> Vrr {
        self.config.monitors.iter().find(|c| c.name == output).map(|c| c.vrr).unwrap_or_default()
    }

    /// Called once per turn of the event loop, before drawing.
    pub fn vrr_update(&mut self) {
        for m in 0..self.monitors.len() {
            let name = self.monitors[m].output.name();
            let want = match self.vrr_of(&name) {
                Vrr::Off => false,
                Vrr::On => true,
                Vrr::Fullscreen => {
                    !self.is_locked() && self.clients.iter().any(|c| c.fullscreen && self.visible_on(m, c))
                }
            };
            // What did not work before is not tried again until something else is wanted.
            if self.monitors[m].vrr_wanted == want {
                continue;
            }
            // None: not now (a frame is on its way, another session has the screen).
            let Some(done) = self.backend.set_vrr(&name, want) else { continue };
            if !done {
                tracing::warn!("{name}: variable refresh rate could not be turned {}", if want { "on" } else { "off" });
            }
            let mon = &mut self.monitors[m];
            mon.vrr_wanted = want;
            if done {
                mon.vrr = want;
            }
            self.damage();
        }
    }
}
