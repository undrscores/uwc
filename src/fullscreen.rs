//! Fullscreen: a window that covers its monitor, and gets its place and size back afterwards.

use smithay::{reexports::wayland_server::Resource, utils::Rectangle};

use crate::{client::Shell, state::Uwc};

impl Uwc {
    /// Make a window cover the monitor (unscaled, undecorated, above bars), or put it back at its
    /// earlier size. The canvas position is kept throughout.
    pub fn set_fullscreen(&mut self, id: u32, on: bool) {
        let Some(i) = self.client_index(id) else { return };
        if self.clients[i].windowed {
            if !on {
                return self.set_windowed_fullscreen(id, false);
            }
            self.clients[i].windowed = false;
        }
        self.cover_monitor(id, on, on);
    }

    /// Over the whole monitor or not; the program is told that it is fullscreen if `told`.
    pub fn cover_monitor(&mut self, id: u32, on: bool, told: bool) {
        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
        let Some(i) = self.client_index(id) else { return };
        let fs_mon = self.mon_of(&self.clients[i]);
        let screen = self.monitors.get(fs_mon).map(|m| m.size).unwrap_or((1280, 720).into());
        let c = &mut self.clients[i];
        if c.fullscreen != on {
            c.fullscreen = on;
            if on {
                c.fs_mon = fs_mon;
                // A repeated request must not overwrite the saved size with the fullscreen one.
                c.prev_size = Some(c.size()).filter(|s| s.w > 0 && s.h > 0);
            }
        }
        let prev = c.prev_size;
        if let Some(s) = c.x11().cloned() {
            let at = self.x11_screen_pos(&self.clients[i]);
            // An X11 window is told its state, and its X geometry: the monitor, or its old size.
            let _ = s.set_fullscreen(told);
            let size = if on { screen } else { prev.unwrap_or(screen) };
            let _ = s.configure(Rectangle::new(at, size));
            if on && self.visible(&self.clients[i]) {
                self.focus_client(Some(id));
            }
            self.retile_all();
            self.refresh_pointer();
            self.damage();
            return;
        }
        let Some(t) = (match &self.clients[i].shell {
            Shell::Wayland(w) => w.toplevel().cloned(),
            Shell::X11(_) => None,
        }) else {
            return;
        };
        let output = self.monitors.get(fs_mon).and_then(|m| {
            let client = self.display_handle.get_client(t.wl_surface().id()).ok()?;
            m.output.client_outputs(&client).next()
        });
        t.with_pending_state(|s| {
            if told {
                s.states.set(State::Fullscreen);
            } else {
                s.states.unset(State::Fullscreen);
            }
            s.size = if on { Some(screen) } else { prev };
            s.fullscreen_output = output.filter(|_| on);
        });
        // Before the first configure the state simply goes out with it.
        if t.is_initial_configure_sent() {
            t.send_pending_configure();
        }
        if on && self.visible(&self.clients[i]) {
            self.focus_client(Some(id));
        }
        self.retile_all();
        self.refresh_pointer();
        self.damage();
    }
}
