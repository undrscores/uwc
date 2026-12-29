//! Windowed fullscreen: a program believes it is fullscreen (a video without the browser around it, slides without
//! their editor), while its window keeps its place and size on the canvas. Turned on by hand
//! (`toggle-windowed-fullscreen`), or by a rule (`windowed-fullscreen true`) for whenever the program asks.

use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;

use crate::{client::Shell, state::Uwc};

impl Uwc {
    /// The program itself asks to be fullscreen: over the monitor, or in its window where a rule says so.
    pub fn fullscreen_asked(&mut self, i: usize) {
        let id = self.clients[i].id;
        if self.deco_for(&self.clients[i]).windowed_fullscreen {
            self.set_windowed_fullscreen(id, true);
        } else {
            self.set_fullscreen(id, true);
        }
    }

    pub fn set_windowed_fullscreen(&mut self, id: u32, on: bool) {
        let Some(i) = self.client_index(id) else { return };
        if self.clients[i].windowed == on {
            return;
        }
        self.clients[i].windowed = on;
        if self.clients[i].fullscreen {
            // Into its window at the size that has. The program must not think for a moment that fullscreen is over:
            // a browser would stop showing just the video.
            return self.cover_monitor(id, false, true);
        }
        let c = &self.clients[i];
        let size = c.size();
        match &c.shell {
            Shell::Wayland(w) => {
                let Some(t) = w.toplevel() else { return };
                t.with_pending_state(|s| {
                    if on {
                        s.states.set(State::Fullscreen);
                    } else {
                        s.states.unset(State::Fullscreen);
                    }
                    // Left to itself it might take the size of the monitor.
                    if s.size.is_none() && size.w > 0 && size.h > 0 {
                        s.size = Some(size);
                    }
                });
                if t.is_initial_configure_sent() {
                    t.send_pending_configure();
                }
            }
            Shell::X11(s) => {
                let _ = s.set_fullscreen(on);
            }
        }
        self.damage();
    }
}
