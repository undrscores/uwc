//! Which windows are in view, what lies over what, and where each is drawn: `place` is the one answer that drawing,
//! hit-testing and dragging go by.

use smithay::{
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Rectangle},
};

use crate::{
    client::{Client, Fx, Shell},
    state::Uwc,
};

/// Where a window is drawn: its geometry's top-left on the screen (logical px), and screen px per
/// window px. Canvas windows follow the viewport; pinned and fullscreen ones are fixed to the screen
/// and never zoomed.
#[derive(Debug, Clone, Copy)]
pub struct Place {
    pub origin: Point<f64, Logical>,
    pub zoom: f64,
    pub on_canvas: bool,
}

/// A window surface under the pointer. `origin` and `location` are in the window's own space (canvas
/// px for canvas windows, screen px for pinned and fullscreen ones) so surface-local coordinates
/// come out right whatever the zoom.
pub struct WindowHit {
    pub idx: usize,
    pub surface: WlSurface,
    pub origin: Point<f64, Logical>,
    pub location: Point<f64, Logical>,
}

/// When windows are drawn, front to back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    /// The ones over a fullscreen window.
    Over,
    Fullscreen,
    Canvas,
}

/// Where a ghost is in the stack: with the windows of a pass, or in a layer of the layer shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plane {
    Pass(Pass),
    Layer(smithay::wayland::shell::wlr_layer::Layer),
}

/// The pass of window `i`, with the topmost fullscreen window of the monitor at `cover`.
fn pass_of(cover: Option<usize>, i: usize, c: &Client) -> Pass {
    match cover {
        _ if c.fullscreen => Pass::Fullscreen,
        _ if c.widget => Pass::Canvas,
        Some(f) if i > f => Pass::Over,
        _ => Pass::Canvas,
    }
}

impl Uwc {
    pub fn visible(&self, c: &Client) -> bool {
        c.mapped && c.minimized == 0 && (c.pin.is_some() || c.tags & self.tagset != 0)
    }

    /// Whether the window is drawn on monitor `m`.
    pub fn visible_on(&self, m: usize, c: &Client) -> bool {
        if !self.visible(c) {
            return false;
        }
        if c.fullscreen {
            return m == c.fs_mon;
        }
        c.pin.is_none() || m == c.pin_mon
    }

    /// The topmost fullscreen window on monitor `m`. It covers the windows below it in the stack; the ones above
    /// it (used after it, or its own dialogs) are drawn over it.
    fn cover_of(&self, m: usize) -> Option<usize> {
        self.clients.iter().rposition(|c| c.fullscreen && self.visible_on(m, c))
    }

    /// A fullscreen window has monitor `m` to itself: no bars, no marks, no other windows.
    pub fn covered(&self, m: usize) -> bool {
        self.cover_of(m).is_some_and(|f| !self.clients[f + 1..].iter().any(|c| self.visible_on(m, c)))
    }

    /// The fullscreen window that covers monitor `m`.
    pub fn fullscreen_on(&self, m: usize) -> Option<&Client> {
        self.cover_of(m).map(|i| &self.clients[i])
    }

    /// A fullscreen window hides window `c` on monitor `m`.
    pub fn is_under_fullscreen(&self, m: usize, c: &Client) -> bool {
        let Some(cover) = self.cover_of(m) else { return false };
        let i = self.clients.iter().position(|o| o.id == c.id);
        i.is_some_and(|i| pass_of(Some(cover), i, c) == Pass::Canvas)
    }

    /// The visible windows of one pass on monitor `m`, topmost first.
    pub fn in_pass(&self, m: usize, pass: Pass) -> impl Iterator<Item = &Client> {
        let cover = self.cover_of(m);
        let its = move |i: usize, c: &Client| pass_of(cover, i, c);
        // The ones kept above come first, widgets last. (Mostly there are none of either.)
        let level = |i: usize| match &self.clients[i] {
            c if c.widget => 0,
            _ if self.is_above(i) => 2,
            _ => 1,
        };
        let kept = self.clients.iter().any(|c| c.above || c.widget);
        let rounds: &[u8] = if kept { &[2, 1, 0] } else { &[1] };
        rounds.iter().flat_map(move |&round| {
            let here = move |(i, c): &(usize, &Client)| {
                its(*i, c) == pass && self.visible_on(m, c) && (!kept || level(*i) == round)
            };
            self.clients.iter().enumerate().rev().filter(here).map(|(_, c)| c)
        })
    }

    /// Kept above the other windows, or a dialog of one that is.
    fn is_above(&self, i: usize) -> bool {
        // (Parents that go round in a circle are a client's joke; no real chain is this long.)
        let mut chain = std::iter::successors(Some(i), |&i| self.parent_of(i)).take(8);
        chain.any(|i| self.clients[i].above)
    }

    pub fn set_above(&mut self, id: u32, on: bool) {
        let Some(i) = self.client_index(id) else { return };
        if self.clients[i].above != on {
            self.clients[i].above = on;
            self.refresh_pointer();
            self.damage();
        }
    }

    /// A window that does not get the keyboard does not come before the fullscreen one either.
    pub fn tuck_under_fullscreen(&mut self, id: u32) {
        let Some(i) = self.client_index(id) else { return };
        let m = self.mon_of(&self.clients[i]);
        if let Some(f) = self.cover_of(m).filter(|f| *f < i) {
            let c = self.clients.remove(i);
            self.clients.insert(f, c);
        }
    }

    /// Where a window is drawn and hit right now (on the cursor monitor): its placement with the
    /// open/move/tag animation on.
    pub fn place(&self, c: &Client) -> Place {
        self.place_on(self.cur, c, &c.fx)
    }

    /// Where it rests, for maths on the window's real position (anchoring a scale, drag factors).
    pub fn place_at_rest(&self, c: &Client) -> Place {
        self.place_on(self.cur, c, &Fx::REST)
    }

    /// Where a window is drawn on monitor `m` (each monitor is another camera onto the canvas).
    pub fn place_on(&self, m: usize, c: &Client, fx: &Fx) -> Place {
        if c.fullscreen {
            return Place { origin: self.fullscreen_at(c), zoom: 1.0, on_canvas: false };
        }
        // Pinned windows ignore the view's zoom but keep their own scale.
        let (mut origin, mut zoom, on_canvas, view_zoom) = match c.pin {
            Some(p) if m == c.pin_mon => (p, c.scale, false, 1.0),
            _ => {
                let vp = self.viewport_of(m);
                (vp.canvas_to_screen((c.canvas.x, c.canvas.y)).into(), vp.zoom * c.scale, true, vp.zoom)
            }
        };
        // The animation on top: the glide offset, then the grow about the window's centre.
        origin = (origin.x + fx.off.0 * view_zoom, origin.y + fx.off.1 * view_zoom).into();
        if fx.scale != 1.0 {
            let s = c.size();
            let k = (1.0 - fx.scale) / 2.0;
            origin = (origin.x + s.w as f64 * zoom * k, origin.y + s.h as f64 * zoom * k).into();
            zoom *= fx.scale;
        }
        Place { origin, zoom, on_canvas }
    }

    /// Where a fullscreen window starts on its monitor: one that is smaller goes in the middle (fixed-size
    /// dialogs and games). An X11 window has the size it was given, whatever its program draws there.
    pub fn fullscreen_at(&self, c: &Client) -> Point<f64, Logical> {
        let (Some(m), Shell::Wayland(_)) = (self.monitors.get(c.fs_mon), &c.shell) else { return (0.0, 0.0).into() };
        let (room, size) = (m.size, c.size());
        (((room.w - size.w) / 2).max(0) as f64, ((room.h - size.h) / 2).max(0) as f64).into()
    }

    /// Topmost window surface under screen point `p`, among the windows of one pass.
    pub fn window_under(&self, m: usize, p: Point<f64, Logical>, pass: Pass) -> Option<WindowHit> {
        for c in self.in_pass(m, pass).filter(|c| self.carried() != Some(c.id)) {
            let idx = self.client_index(c.id)?;
            let pl = self.place_on(m, c, &c.fx);
            // The point relative to the window geometry, in window px.
            let local: Point<f64, Logical> = ((p.x - pl.origin.x) / pl.zoom, (p.y - pl.origin.y) / pl.zoom).into();
            match &c.shell {
                Shell::Wayland(w) => {
                    let g = w.geometry().loc.to_f64();
                    if let Some((surface, loc)) = w.surface_under(local + g, smithay::desktop::WindowSurfaceType::ALL) {
                        let space = if pl.on_canvas { c.canvas } else { pl.origin };
                        return Some(WindowHit {
                            idx,
                            surface,
                            origin: space - g + loc.to_f64(),
                            location: space + local,
                        });
                    }
                }
                // An X11 window has no subsurfaces: the whole geometry is the hit rect.
                Shell::X11(s) => {
                    if Rectangle::from_size(s.geometry().size.to_f64()).contains(local) {
                        if let Some(surface) = s.wl_surface() {
                            let space = if pl.on_canvas { c.canvas } else { pl.origin };
                            return Some(WindowHit { idx, surface, origin: space, location: space + local });
                        }
                    }
                }
            }
        }
        None
    }

    /// Scale a window on the canvas by `factor` (its own scale, 0.1 to 4), keeping screen point
    /// `anchor` over the same spot of the window (default: its centre).
    pub fn scale_window(&mut self, id: u32, factor: f64, anchor: Option<Point<f64, Logical>>) {
        self.set_window_scale(id, self.client_index(id).map(|i| self.clients[i].scale * factor).unwrap_or(1.0), anchor);
    }

    pub fn set_window_scale(&mut self, id: u32, scale: f64, anchor: Option<Point<f64, Logical>>) {
        let Some(i) = self.client_index(id) else { return };
        if self.clients[i].fullscreen || !scale.is_finite() {
            return;
        }
        let new = scale.clamp(0.1, 4.0);
        self.forget_maximized(id);
        self.clients[i].anchor = None;
        let old = self.clients[i].scale;
        let pl = self.place_at_rest(&self.clients[i]);
        let size = self.clients[i].size();
        let anchor = anchor.unwrap_or_else(|| {
            (pl.origin.x + size.w as f64 * pl.zoom / 2.0, pl.origin.y + size.h as f64 * pl.zoom / 2.0).into()
        });
        // Screen origin so the anchor stays put: origin' = anchor - (anchor - origin) * new / old.
        let r = new / old;
        let origin: Point<f64, Logical> =
            (anchor.x - (anchor.x - pl.origin.x) * r, anchor.y - (anchor.y - pl.origin.y) * r).into();
        let (m, pinned) = (self.mon_of(&self.clients[i]), self.clients[i].pin.is_some());
        let canvas = self.viewport_of(m).screen_to_canvas((origin.x, origin.y));
        let c = &mut self.clients[i];
        c.scale = new;
        if pinned {
            c.pin = Some(origin);
        } else {
            c.canvas = canvas.into();
        }
        self.refresh_pointer();
        self.damage();
    }
}
