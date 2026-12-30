//! Sharp zoom. Each window is told the scale it is shown at (output scale x zoom) through
//! wp_fractional_scale_v1 (and the integer wl_surface.preferred_buffer_scale), so a window you zoom
//! into re-renders with more pixels instead of being stretched. Smithay draws a viewported buffer at
//! its logical size, so the extra resolution simply comes out sharp under the zoom's rescale.
//!
//! Clients are not asked on every step of a zoom: the zoom has to stay put for `zoom-settle-ms`
//! first. `zoom-render-scale-min`/`-max` bound the zoom factor clients render for (rendering at 8x
//! for zoom 8 would cost a lot of memory for little gain).

use std::time::Duration;

use smithay::{
    delegate_fractional_scale, delegate_viewporter,
    desktop::{utils::with_surfaces_surface_tree, PopupManager},
    reexports::{
        calloop::timer::{TimeoutAction, Timer},
        wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::Transform,
    wayland::{
        compositor::send_surface_state,
        fractional_scale::{with_fractional_scale, FractionalScaleHandler},
    },
};

use crate::{client::Client, state::Uwc};

/// How long a picture may be, in px: what video cards take (16384), less some room for a program's own shadow.
const LONGEST: f64 = 16000.0;

/// Tell every surface of a tree its preferred scale.
fn apply(surface: &WlSurface, scale: f64) {
    with_surfaces_surface_tree(surface, |s, data| {
        with_fractional_scale(data, |fs| fs.set_preferred_scale(scale));
        send_surface_state(s, data, scale.ceil().max(1.0) as i32, Transform::Normal);
    });
    for (popup, _) in PopupManager::popups_for_surface(surface) {
        with_surfaces_surface_tree(popup.wl_surface(), |s, data| {
            with_fractional_scale(data, |fs| fs.set_preferred_scale(scale));
            send_surface_state(s, data, scale.ceil().max(1.0) as i32, Transform::Normal);
        });
    }
}

impl Uwc {
    pub fn output_scale(&self) -> f64 {
        self.output_scale_of(self.cur)
    }

    pub fn output_scale_of(&self, m: usize) -> f64 {
        self.monitors.get(m).map(|x| x.output.current_scale().fractional_scale()).unwrap_or(1.0)
    }

    /// The scale a window should render at: its monitor's output scale x its settled zoom there
    /// (bounded), in the protocol's 1/120 steps. If several monitors show it, the highest: it is sharp on all of them.
    pub fn render_scale(&self, c: &Client) -> f64 {
        let o = &self.config;
        let on = |m: usize| {
            let zoom = if c.fullscreen {
                1.0
            } else if c.pin.is_some() {
                c.scale
            } else {
                self.monitors.get(m).map(|x| x.settled_zoom).unwrap_or(1.0) * c.scale
            };
            self.output_scale_of(m) * zoom.clamp(o.zoom_render_scale_min, o.zoom_render_scale_max)
        };
        let all = (0..self.monitors.len()).filter(|m| !c.fullscreen && c.pin.is_none() && self.has_centre(*m, c));
        let s = all.map(on).reduce(f64::max).unwrap_or_else(|| on(self.steady_mon_of(c)));
        // Not a picture that is too large for the video card. (In whole steps: some programs know no others, and round up.)
        let long = c.size().w.max(c.size().h).max(1) as f64;
        let s = if s * long > LONGEST { s.min((LONGEST / long).floor().max(1.0)) } else { s };
        (s * 120.0).round().max(1.0) / 120.0
    }

    /// Where a zoom on monitor `m` comes to rest: 1 if it is within `zoom-snap` of it, else the nearest zoom that
    /// windows render for exactly (output scale x zoom in the protocol's 1/120 steps). There a window's buffer and
    /// the box it is drawn in are both its size x that scale, rounded the same way: pixel for pixel. Between two
    /// steps it would be stretched by a pixel or so, and text goes soft.
    pub fn rest_zoom(&self, m: usize, zoom: f64) -> f64 {
        if (zoom - 1.0).abs() <= self.config.zoom_snap {
            return 1.0;
        }
        let steps = self.output_scale_of(m) * 120.0;
        let z = (zoom * steps).round() / steps;
        if z > 0.0 {
            z
        } else {
            zoom
        }
    }

    /// Ease monitor `m`'s view to the zoom it comes to rest at, about the pointer if it is there (else the middle),
    /// unless it is there already, moving, or fingers are still pinching it. True if it now moves.
    pub fn snap_zoom(&mut self, m: usize) -> bool {
        let Some(mon) = self.monitors.get(m) else { return false };
        let pinching = m == self.cur && matches!(self.gesture, Some(crate::config::Gesture::Zoom { .. }));
        let zoom = self.target_viewport_of(m).zoom;
        let rest = self.rest_zoom(m, zoom);
        let flung = self.coast.fling.is_some_and(|f| f.mon == m);
        if rest == zoom || mon.target.is_some() || flung || pinching {
            return false;
        }
        let (o, size) = (self.origin_of(m), mon.size);
        let p = self.cursor - o;
        let inside = p.x >= 0.0 && p.y >= 0.0 && p.x < size.w as f64 && p.y < size.h as f64;
        let at = if inside { (p.x, p.y) } else { (size.w as f64 / 2.0, size.h as f64 / 2.0) };
        let overview = self.monitors[m].overview;
        self.with_viewport_eased_on(m, |v, _| v.set_zoom_at(rest, at));
        // (A step does not take the view out of the overview.)
        self.monitors[m].overview = overview;
        true
    }

    /// Once per event-loop turn: notice zoom changes (and let them settle), then tell windows whose
    /// render scale changed.
    pub fn sync_scales(&mut self) {
        // Each monitor settles its own zoom (only the last change of a burst counts).
        for m in 0..self.monitors.len() {
            let zoom = self.viewport_of(m).zoom;
            if zoom != self.monitors[m].seen_zoom {
                self.monitors[m].seen_zoom = zoom;
                let output = self.monitors[m].output.clone();
                let wait = Duration::from_millis(self.config.zoom_settle_ms as u64);
                let _ = self.loop_handle.insert_source(Timer::from_duration(wait), move |_, _, state| {
                    // (Another zoom since then has a timer of its own.)
                    let Some(m) = state.monitors.iter().position(|x| x.output == output && x.seen_zoom == zoom) else {
                        return TimeoutAction::Drop;
                    };
                    // Off a render step, it goes there first (and settles again once it is).
                    if !state.snap_zoom(m) {
                        state.monitors[m].settled_zoom = zoom;
                        state.touched = true;
                    }
                    TimeoutAction::Drop
                });
            }
        }
        for i in 0..self.clients.len() {
            if !self.clients[i].mapped && self.clients[i].sent_scale.is_none() {
                // Before the first commit the output scale is right; set it once so the first
                // buffer already has it.
                let s = self.output_scale_of(self.steady_mon_of(&self.clients[i]));
                if let Some(surface) = self.clients[i].surface() {
                    apply(&surface, s);
                }
                self.clients[i].sent_scale = Some(s);
                continue;
            }
            let s = self.render_scale(&self.clients[i]);
            if self.clients[i].sent_scale != Some(s) {
                if let Some(surface) = self.clients[i].surface() {
                    apply(&surface, s);
                }
                self.clients[i].sent_scale = Some(s);
            }
        }
        // Layer surfaces are never zoomed: their output's scale.
        for m in &self.monitors {
            let s = self.output_scale_of(self.mon_by_output(&m.output).unwrap_or(0));
            for l in smithay::desktop::layer_map_for_output(&m.output).layers() {
                apply(l.wl_surface(), s);
            }
        }
    }
}

impl FractionalScaleHandler for Uwc {
    // A client asked for fractional scale on a surface: make sure it hears the current value.
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        let mut root = surface;
        while let Some(p) = smithay::wayland::compositor::get_parent(&root) {
            root = p;
        }
        if let Some(i) = self.client_by_surface(&root) {
            self.clients[i].sent_scale = None;
        }
    }
}

delegate_fractional_scale!(Uwc);
delegate_viewporter!(Uwc);
