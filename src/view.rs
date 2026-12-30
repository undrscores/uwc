//! The view: panning, zooming, going to a window, the overview and bookmarks, and the animations that a frame steps.

use std::time::Instant;

use smithay::utils::{Logical, Rectangle};

use crate::{
    canvas::{lowest_tag, Viewport},
    client::{Client, Fx},
    state::Uwc,
};

impl Uwc {
    /// Apply `f` to the viewport in use, then re-send the pointer position so what is under
    /// it is right after the canvas moved.
    /// `f` gets the work area (the screen minus bars) for centring.
    pub fn with_viewport(&mut self, f: impl FnOnce(&mut Viewport, crate::canvas::Area)) {
        self.with_viewport_on(self.cur, f);
    }

    /// `with_viewport`, on monitor `m`.
    pub fn with_viewport_on(&mut self, m: usize, f: impl FnOnce(&mut Viewport, crate::canvas::Area)) {
        // Without zoom the only way to look at the overview is as an overview: panning in it does not end it.
        let overview = self.monitors.get(m).and_then(|m| m.overview).filter(|_| !self.config.zoom);
        self.jump_view(m, f);
        if let Some(mon) = self.monitors.get_mut(m) {
            mon.overview = overview;
        }
    }

    fn jump_view(&mut self, m: usize, f: impl FnOnce(&mut Viewport, crate::canvas::Area)) {
        self.coast.fling = None;
        let area = self.work_area_of(m);
        let tagset = self.tagset;
        if let Some(mon) = self.monitors.get_mut(m) {
            mon.overview = None;
            f(mon.viewport_mut(tagset), area);
        }
        self.refresh_pointer();
        self.damage();
    }

    /// Like `with_viewport`, but the view eases to the result over `view-ms` (builds on where an
    /// earlier eased move is heading, so repeated key pans add up).
    pub fn with_viewport_eased(&mut self, f: impl FnOnce(&mut Viewport, crate::canvas::Area)) {
        self.with_viewport_eased_on(self.cur, f);
    }

    /// `with_viewport_eased`, on monitor `m`. With the option `zoom` off, whatever `f` asks ends at zoom 1.
    pub fn with_viewport_eased_on(&mut self, m: usize, f: impl FnOnce(&mut Viewport, crate::canvas::Area)) {
        let zoom = self.config.zoom;
        self.ease_view(m, |v, area| {
            f(v, area);
            if !zoom {
                v.zoom_to(1.0, area);
            }
        });
    }

    /// The same at any zoom, also with `zoom` off: for the overview.
    pub fn ease_view(&mut self, m: usize, f: impl FnOnce(&mut Viewport, crate::canvas::Area)) {
        self.coast.fling = None;
        if self.config.view_ms <= 0.0 {
            return self.jump_view(m, f);
        }
        let area = self.work_area_of(m);
        let idle = !self.anim_running();
        let tagset = self.tagset;
        let Some(m) = self.monitors.get_mut(m) else { return };
        m.overview = None;
        let tag = lowest_tag(tagset);
        let mut v = m.target_viewport(tagset);
        f(&mut v, area);
        m.target = (v != m.vp[tag]).then_some((tag, v));
        if idle {
            self.begin_anim();
        }
        self.damage();
    }

    pub fn pan_canvas(&mut self, dx: f64, dy: f64) {
        self.with_viewport_eased(|v, _| v.pan_canvas(dx, dy));
    }

    pub fn zoom_by(&mut self, factor: f64) {
        // The viewport's screen space is the monitor's own.
        let p = self.cursor - self.origin_of(self.cur);
        if self.config.zoom {
            self.with_viewport_eased(|v, _| v.zoom_at(factor, (p.x, p.y)));
        } else {
            self.leave_overview(factor, (p.x, p.y));
        }
    }

    /// Zooming with the option `zoom` off: in is the way out of the overview, to what is at `at`; else nothing.
    pub fn leave_overview(&mut self, factor: f64, at: (f64, f64)) {
        if factor > 1.0 && self.target_viewport_of(self.cur).zoom < 1.0 {
            self.with_viewport_eased(|v, _| v.set_zoom_at(1.0, at));
        }
    }

    /// The action `toggle-zoom`: until the config is read again, like IPC `set`.
    pub fn toggle_zoom(&mut self) {
        self.config.zoom = !self.config.zoom;
        self.zoom_option();
        self.notice_for_a_moment(if self.config.zoom { "Zoom is on" } else { "Zoom is off" }.into());
        self.ipc.dirty = true;
    }

    /// The option `zoom` may have changed, or views were loaded: with it off, all of them are at zoom 1.
    pub fn zoom_option(&mut self) {
        if self.config.zoom {
            return;
        }
        let seen = lowest_tag(self.tagset);
        for m in 0..self.monitors.len() {
            let area = self.work_area_of(m);
            let mon = &mut self.monitors[m];
            for (_, v) in mon.vp.iter_mut().enumerate().filter(|(tag, v)| *tag != seen && v.zoom != 1.0) {
                v.zoom_to(1.0, area);
            }
            if mon.overview.is_none() && mon.view_of(seen).zoom != 1.0 {
                self.with_viewport_eased_on(m, |_, _| {});
            }
        }
    }

    /// Pan (not zoom) so the window is fully on screen if it is not; used by keyboard focus changes.
    pub fn reveal(&mut self, id: u32) {
        let Some(i) = self.client_index(id) else { return };
        let m = self.mon_of(&self.clients[i]);
        // Pinned and fullscreen windows are on screen wherever the view is.
        if !self.place_on(m, &self.clients[i], &Fx::REST).on_canvas {
            return;
        }
        if self.row_of(id).is_some() {
            return self.row_reveal(id);
        }
        let r = self.clients[i].rect();
        let (ax, ay, aw, ah) = self.work_area_of(m);
        let vp = self.target_viewport_of(m);
        let (sx, sy) = vp.canvas_to_screen((r.loc.x, r.loc.y));
        let (ex, ey) = vp.canvas_to_screen((r.loc.x + r.size.w, r.loc.y + r.size.h));
        if sx >= ax && sy >= ay && ex <= ax + aw && ey <= ay + ah {
            return;
        }
        let c = (r.loc.x + r.size.w / 2.0, r.loc.y + r.size.h / 2.0);
        self.with_viewport_eased_on(m, |v, s| v.center_on(c, s));
    }

    pub fn toggle_overview(&mut self) {
        // Only canvas windows: pinned and fullscreen ones are on screen anyway. The overview fits
        // what this monitor's view can see of them.
        let cur = self.cur;
        let rects: Vec<Rectangle<f64, Logical>> = self
            .clients
            .iter()
            .filter(|c| self.visible_on(cur, c) && self.place_on(cur, c, &Fx::REST).on_canvas)
            .map(Client::rect)
            .collect();
        let screen = self.work_area();
        let tagset = self.tagset;
        let Some(m) = self.monitors.get_mut(cur) else { return };
        if let Some(prev) = m.overview.take() {
            self.ease_view(cur, |v, _| *v = prev);
            self.zoom_option();
        } else if let Some(first) = rects.first() {
            let all = rects.iter().fold(*first, |a, r| a.merge(*r));
            let before = m.target_viewport(tagset);
            let margin = self.config.fit_margin;
            self.ease_view(cur, |v, _| {
                v.fit((all.loc.x, all.loc.y, all.size.w, all.size.h), screen, margin);
                // Few or small windows are not blown up to fill the screen: this is for seeing more, not less.
                v.zoom_to(v.zoom.min(1.0), screen);
            });
            self.monitors[cur].overview = Some(before);
        }
    }

    /// The view goes to the window (`group`: and everything that hangs together with it), as large as the screen has
    /// room for with `fit-margin` around it, but not larger than `fit-zoom-max`.
    pub fn fit_window(&mut self, id: u32, group: bool) {
        let Some(i) = self.client_index(id) else { return };
        let m = self.mon_of(&self.clients[i]);
        // Pinned and fullscreen windows are on screen as they are.
        if !self.place_on(m, &self.clients[i], &Fx::REST).on_canvas {
            return;
        }
        let along = if group { self.group_of(id) } else { Vec::new() };
        let rects = along.iter().filter_map(|&id| self.client_index(id)).map(|i| self.clients[i].rect());
        let r = rects.fold(self.clients[i].rect(), Rectangle::merge);
        let (margin, most) = (self.config.fit_margin, self.config.fit_zoom_max);
        self.with_viewport_eased_on(m, |v, area| {
            v.fit((r.loc.x, r.loc.y, r.size.w, r.size.h), area, margin);
            v.zoom_to(v.zoom.min(most), area);
        });
    }

    /// Remember the view of the tag in use as bookmark `n` (0-based).
    pub fn bookmark_save(&mut self, n: usize) {
        let t = lowest_tag(self.tagset);
        if let Some(m) = self.monitors.get_mut(self.cur) {
            m.bookmarks[t][n] = Some(m.target_viewport(self.tagset));
            self.ipc.dirty = true;
        }
    }

    /// Jump to bookmark `n` of the tag in use; false if it was never saved.
    pub fn bookmark_goto(&mut self, n: usize) -> bool {
        let t = lowest_tag(self.tagset);
        let Some(v) = self.monitors.get(self.cur).and_then(|m| m.bookmarks[t][n]) else {
            return false;
        };
        self.with_viewport_eased(|vp, _| *vp = v);
        true
    }

    /// Something is easing (a view, a window, or a closing window fading out).
    pub fn anim_running(&self) -> bool {
        self.coast.fling.is_some()
            || self.edge_pan_velocity().is_some()
            || self.monitors.iter().any(|m| m.target.is_some())
            || self.clients.iter().any(|c| !c.fx.at_rest())
            || !self.ghosts.fading.is_empty()
            || self.layers_fading()
            || self.picture_fading()
    }

    /// Call before starting an animation when none was running: time counts from now, not from the
    /// last frame, which may have been long ago.
    pub fn begin_anim(&mut self) {
        self.anim_stepped = Instant::now();
    }

    /// Everything that eases, stepped once per drawn frame. True while something is still moving.
    pub fn step_animations(&mut self) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.anim_stepped).as_secs_f64().min(0.05);
        self.anim_stepped = now;
        let view = self.step_view(dt) | self.step_fling(dt) | self.step_edge_pan(dt);
        let fx = self.step_fx(dt);
        let ghosts = self.step_ghosts(dt);
        let layers = self.step_layers(dt);
        let picture = self.step_picture(dt);
        view || fx || ghosts || layers || picture
    }

    /// One step of an eased move, called when a frame is drawn: the view closes in on its target
    /// (the centre of the screen and the log of the zoom move by the same fraction, so the time
    /// does not matter and a new target mid-move just bends the path). True while still moving.
    fn step_view(&mut self, dt: f64) -> bool {
        let tau = (self.config.view_ms / 1000.0 / 4.0).max(1e-4);
        let mut moving_any = false;
        for mi in 0..self.monitors.len() {
            moving_any |= self.step_view_of(mi, dt, tau);
        }
        moving_any
    }

    fn step_view_of(&mut self, mi: usize, dt: f64, tau: f64) -> bool {
        let Some(m) = self.monitors.get_mut(mi) else { return false };
        let Some((tag, goal)) = m.target else { return false };
        let cur = m.vp[tag];
        let dz = (goal.zoom / cur.zoom).ln();
        // The pivot: the screen point both views show the same canvas point at (a scroll zoom's
        // pointer), found per axis from p/z0 + x0 = p/z1 + x1. Scaling about it reaches the goal
        // exactly and keeps that point still. Without a zoom change the screen centre will do.
        let centre = (m.size.w as f64 / 2.0, m.size.h as f64 / 2.0);
        let d = 1.0 / cur.zoom - 1.0 / goal.zoom;
        let (w, h) = if dz.abs() > 1e-3 { ((goal.x - cur.x) / d, (goal.y - cur.y) / d) } else { centre };
        let (c, g) = (cur.screen_to_canvas((w, h)), goal.screen_to_canvas((w, h)));
        let near = {
            let (cc, gc) = (cur.screen_to_canvas(centre), goal.screen_to_canvas(centre));
            (gc.0 - cc.0).abs() * cur.zoom < 0.25 && (gc.1 - cc.1).abs() * cur.zoom < 0.25 && dz.abs() < 1e-3
        };
        let moving = if near || self.config.view_ms <= 0.0 {
            m.vp[tag] = goal;
            m.target = None;
            false
        } else {
            let k = 1.0 - (-dt / tau).exp();
            let zoom = cur.zoom * (dz * k).exp();
            let c = (c.0 + (g.0 - c.0) * k, c.1 + (g.1 - c.1) * k);
            m.vp[tag] = Viewport { x: c.0 - w / zoom, y: c.1 - h / zoom, zoom };
            true
        };
        self.refresh_pointer();
        self.redraw = true;
        if !moving {
            self.ipc.dirty = true;
        }
        moving
    }

    /// Windows' open, move and tag fades close in on rest, each by the same fraction per time, or (`bounce`) as if
    /// on a spring.
    fn step_fx(&mut self, dt: f64) -> bool {
        let bounce = self.config.bounce;
        let mut moving = false;
        let mut finished = false;
        for c in self.clients.iter_mut().filter(|c| !c.fx.at_rest()) {
            let f = &mut c.fx;
            let k = |ms: f64| 1.0 - (-dt / (ms / 1000.0 / 4.0).max(1e-4)).exp();
            f.alpha += (1.0 - f.alpha) * k(f.fade_ms);
            let ease = |x: f64, v: f64, ms: f64| crate::canvas::spring(x, v, dt, ms, bounce);
            let grown = ease(f.scale - 1.0, f.scale_v, f.fade_ms);
            (f.scale, f.scale_v) = (1.0 + grown.0, grown.1);
            let (x, y) = (ease(f.off.0, f.off_v.0, f.move_ms), ease(f.off.1, f.off_v.1, f.move_ms));
            (f.off, f.off_v) = ((x.0, y.0), (x.1, y.1));
            f.focus_fade += (1.0 - f.focus_fade) * k(f.focus_ms);
            if (1.0 - f.alpha) < 0.01 {
                f.alpha = 1.0;
            }
            // There, and not about to swing on past it.
            let still = |v: f64, ms: f64, by: f64| (v * ms / 4000.0).abs() < by;
            if (1.0 - f.scale).abs() < 0.002 && still(f.scale_v, f.fade_ms, 0.002) {
                (f.scale, f.scale_v) = (1.0, 0.0);
            }
            let slow = still(f.off_v.0, f.move_ms, 0.25) && still(f.off_v.1, f.move_ms, 0.25);
            if f.off.0.abs() < 0.25 && f.off.1.abs() < 0.25 && slow {
                (f.off, f.off_v) = ((0.0, 0.0), (0.0, 0.0));
            }
            if (1.0 - f.focus_fade) < 0.01 {
                f.focus_fade = 1.0;
            }
            if f.at_rest() {
                *f = Fx::REST;
                finished = true;
            } else {
                moving = true;
            }
        }
        if moving || finished {
            // Fades change how the shader elements look without changing their geometry.
            self.deco_commit.increment();
            self.refresh_pointer();
            self.redraw = true;
        }
        if finished && !moving {
            self.ipc.dirty = true;
        }
        moving
    }
}
