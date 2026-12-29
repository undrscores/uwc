//! Which windows get to draw. A canvas holds many windows that no screen shows: scrolled out of view, on another
//! tag, under a fullscreen window, behind the lock screen, on a monitor that is off. Telling those at every refresh
//! that a frame was drawn makes them draw the next one for nobody, which costs GPU time and battery.
//!
//! So a window's frames follow one monitor, the fastest that shows some of it (`paced_by`), and one that no monitor
//! shows is told once a second (`slow_frames`): enough for a program that waits for its frame to carry on. It is
//! told at once when it comes into view, because that draws a frame. A window somebody captures (a shared window in
//! a video call, a live preview) keeps drawing wherever it is.
//!
//! The same answer decides whose wish to keep the screen on counts (idle.rs).

use std::time::Duration;

use smithay::{
    desktop::{layer_map_for_output, utils::send_frames_surface_tree, PopupManager},
    output::Output,
    reexports::{
        calloop::timer::{TimeoutAction, Timer},
        wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::{Logical, Rectangle},
};

use crate::{
    client::{Client, Shell},
    stack::Pass,
    state::Uwc,
};

/// How often a window that no monitor shows may draw.
const SLOW: Duration = Duration::from_secs(1);

impl Uwc {
    /// Some of the window (or a menu of it) is in view on monitor `m`, and nothing hides it all.
    pub fn seen_on(&self, m: usize, c: &Client) -> bool {
        let Some(mon) = self.monitors.get(m) else { return false };
        if !mon.powered || self.is_locked() || !self.visible_on(m, c) {
            return false;
        }
        // Under a fullscreen window there is only its background.
        if self.in_pass(m, Pass::Fullscreen).next().is_some() && self.in_pass(m, Pass::Canvas).any(|o| o.id == c.id) {
            return false;
        }
        let at = self.place_on(m, c, &c.fx);
        let of = c.extent().to_f64();
        let shown: Rectangle<f64, Logical> = Rectangle::new(
            (at.origin.x + of.loc.x * at.zoom, at.origin.y + of.loc.y * at.zoom).into(),
            (of.size.w * at.zoom, of.size.h * at.zoom).into(),
        );
        shown.overlaps(Rectangle::from_size(mon.size.to_f64()))
    }

    /// Some monitor shows the window.
    pub fn seen(&self, c: &Client) -> bool {
        (0..self.monitors.len()).any(|m| self.seen_on(m, c))
    }

    /// The monitor whose frames the window draws for.
    pub fn paced_by(&self, c: &Client) -> Option<usize> {
        let refresh = |m: &usize| self.monitors[*m].output.current_mode().map_or(0, |mode| mode.refresh);
        let shown = (0..self.monitors.len()).filter(|m| self.seen_on(*m, c)).max_by_key(refresh);
        shown.or_else(|| {
            let watched = self.captures.export.watches(c.id)
                || self.captures.ext.watches(c.id)
                || self.switcher.as_ref().is_some_and(|s| s.ids.contains(&c.id));
            Some(self.mon_of(c)).filter(|m| watched && self.monitors.get(*m).is_some_and(|m| m.powered))
        })
    }

    /// The surface belongs to something on a screen: a window in view, a bar, the lock screen.
    pub fn surface_seen(&self, surface: &WlSurface) -> bool {
        let mut root = surface.clone();
        loop {
            if let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
                root = parent;
            } else if let Some(p) = self.popups.find_popup(&root) {
                match smithay::desktop::find_popup_root_surface(&p) {
                    Ok(r) if r != root => root = r,
                    _ => return false,
                }
            } else {
                break;
            }
        }
        if let Some(i) = self.client_by_surface(&root) {
            return self.seen(&self.clients[i]);
        }
        for m in &self.monitors {
            let map = layer_map_for_output(&m.output);
            if map.layers().any(|l| *l.wl_surface() == root) {
                return m.powered && !self.is_locked();
            }
        }
        // A lock screen, or a surface that is no window at all, which some small programs make just for this.
        true
    }

    /// `output` drew a frame: tell everything on it, so it can produce the next one.
    pub fn send_frame_callbacks(&mut self, output: &Output) {
        let Some(m) = self.mon_by_output(output) else { return };
        // What was drawn may have moved: see `turn_changed`.
        self.touched = true;
        for i in 0..self.clients.len() {
            let by = self.paced_by(&self.clients[i]);
            if by == Some(m) {
                self.window_frame(&self.clients[i], output);
                self.clients[i].waiting = false;
            } else if by.is_none() && std::mem::take(&mut self.clients[i].waiting) {
                // It asked for a frame and then went out of view: it may not commit again before it gets that.
                self.pace_slowly();
            }
        }
        let map = layer_map_for_output(output);
        let layers: Vec<WlSurface> = map.layers().map(|l| l.wl_surface().clone()).collect();
        drop(map);
        for s in &layers {
            self.surface_frame(s, output);
            for (popup, _) in PopupManager::popups_for_surface(s) {
                self.surface_frame(popup.wl_surface(), output);
            }
        }
        if let Some(lock) = self.lock_surface_on(m) {
            self.surface_frame(lock.wl_surface(), output);
        }
        if let smithay::input::pointer::CursorImageStatus::Surface(s) = &self.pointer_look.status {
            self.surface_frame(s, output);
        }
        if let Some(icon) = &self.dnd.icon {
            self.surface_frame(&icon.surface, output);
        }
        for s in self.x11.menus.iter().filter_map(|w| w.surface.wl_surface()) {
            self.surface_frame(&s, output);
        }
        for p in &self.ime_popups {
            self.surface_frame(p.wl_surface(), output);
        }
    }

    fn window_frame(&self, c: &Client, output: &Output) {
        let Some(surface) = c.surface() else { return };
        self.surface_frame(&surface, output);
        for (popup, _) in PopupManager::popups_for_surface(&surface) {
            self.surface_frame(popup.wl_surface(), output);
        }
    }

    fn surface_frame(&self, surface: &WlSurface, output: &Output) {
        let time = self.start_time.elapsed();
        send_frames_surface_tree(surface, output, time, Some(Duration::ZERO), |_, _| Some(output.clone()));
    }

    /// `root` committed: when it is a window no monitor draws for, let it go on in a second.
    pub fn pace_unseen(&mut self, root: &WlSurface) {
        let Some(i) = self.client_by_surface(root) else { return };
        self.clients[i].waiting = true;
        if !self.pacing.slow_armed && self.paced_by(&self.clients[i]).is_none() {
            self.pace_slowly();
        }
    }

    /// Windows that no monitor draws for may be waiting: they get a turn in a second.
    pub fn pace_slowly(&mut self) {
        if !self.pacing.slow_armed {
            self.pacing.slow_armed = true;
            let _ = self.loop_handle.insert_source(Timer::from_duration(SLOW), |_, _, state| {
                state.pacing.slow_armed = false;
                state.slow_frames();
                TimeoutAction::Drop
            });
        }
    }

    /// The windows that no monitor draws for get their turn.
    fn slow_frames(&mut self) {
        let Some(output) = self.monitors.get(self.cur).map(|m| m.output.clone()) else { return };
        let unseen: Vec<WlSurface> = self
            .clients
            .iter()
            .filter(|c| self.paced_by(c).is_none())
            .filter_map(|c| {
                self.window_frame(c, &output);
                c.surface()
            })
            .collect();
        self.never_shown(&unseen, &output);
    }
}

impl Client {
    /// Everything it draws, menus and its own shadow too, from the top left of the window itself.
    fn extent(&self) -> Rectangle<i32, Logical> {
        let whole = Rectangle::from_size(self.size());
        match &self.shell {
            Shell::Wayland(w) => {
                let mut b = w.bbox_with_popups();
                b.loc -= self.geo_loc();
                whole.merge(b)
            }
            Shell::X11(_) => whole,
        }
    }
}
