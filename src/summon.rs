//! Bringing windows to where you are, instead of going to them: `toggle-app` (one key that starts a program, brings
//! its window here, and hides it again: a drop-down terminal, a music player, notes) and `summon ID` over IPC.

use std::time::{Duration, Instant};

use smithay::utils::{Logical, Rectangle};

use crate::state::Uwc;

/// A program that was just started is given this long to open its window before the key starts another.
const STARTING: Duration = Duration::from_secs(4);

impl Uwc {
    /// Bring window `id` here: onto the tags and the monitor in use, into view (in the middle, unless it is in view
    /// already), with the keyboard.
    pub fn summon(&mut self, id: u32) {
        let Some(i) = self.client_index(id).filter(|&i| self.clients[i].mapped) else { return };
        let m = self.cur;
        let was_here = self.visible(&self.clients[i]);
        (self.clients[i].minimized, self.clients[i].swallowed_by) = (0, None);
        if self.clients[i].pin.is_some() {
            // It keeps its spot on the screen, now of this monitor.
            self.clients[i].pin_mon = m;
        } else {
            if !was_here {
                self.clients[i].tags = self.tagset();
            }
            let (ax, ay, aw, ah) = self.work_area_of(m);
            let v = self.target_viewport_of(m);
            let corner = v.screen_to_canvas((ax, ay));
            let shown = Rectangle::<f64, Logical>::new(corner.into(), (aw / v.zoom, ah / v.zoom).into());
            let r = self.clients[i].rect();
            if !self.clients[i].fullscreen && !shown.contains_rect(r) {
                self.forget_maximized(id);
                let size = self.client_index(id).map(|i| self.clients[i].rect().size).unwrap_or(r.size);
                let x = shown.loc.x + (shown.size.w - size.w) / 2.0;
                // A window higher than the screen shows its top.
                let y = shown.loc.y + ((shown.size.h - size.h) / 2.0).max(0.0);
                if was_here {
                    self.move_client_eased(id, x, y);
                } else {
                    self.move_client(id, x, y);
                }
            }
        }
        self.retile_all();
        self.focus_client(Some(id));
        if self.config.warp_cursor {
            self.warp_cursor_into(id);
        }
        self.refresh_pointer();
        self.damage();
    }

    /// `toggle-app "APP-ID" COMMAND...`: the window whose app-id fits is hidden if it has the keyboard, else brought
    /// here; without one the program is started.
    pub fn toggle_app(&mut self, app_id: &str, command: &[String]) {
        let fits = self.clients.iter().filter(|c| c.mapped && crate::rules::glob(app_id, &c.app_id()));
        // Of several the one in use, then the one used last.
        let found = fits.max_by_key(|c| (self.focus == Some(c.id), c.used)).map(|c| c.id);
        match (found, command) {
            (Some(id), _) if self.focus == Some(id) => self.set_minimized(id, true),
            (Some(id), _) => self.summon(id),
            (None, [program, args @ ..]) => {
                let starting = |(a, at): &(String, Instant)| a == app_id && at.elapsed() < STARTING;
                if !self.app_started.as_ref().is_some_and(starting) {
                    self.app_started = Some((app_id.to_string(), Instant::now()));
                    self.spawn(program, args);
                }
            }
            (None, []) => {}
        }
        if found.is_some() {
            self.app_started = None;
        }
    }

    /// Put window `id` on one tag; it loses the keyboard if that is out of view.
    pub fn send_window(&mut self, id: u32, tag: usize) {
        let Some(i) = self.client_index(id) else { return };
        self.clients[i].tags = 1 << tag;
        if self.focus == Some(id) && !self.visible(&self.clients[i]) {
            let top = self.clients.iter().rev().find(|c| self.visible(c)).map(|c| c.id);
            self.focus_client(top);
        }
        self.retile_all();
        self.refresh_pointer();
        self.damage();
    }
}
