//! zwp-pointer-constraints-v1 and zwp-relative-pointer-manager-v1 (games, 3D apps, remote-viewer
//! panning): a confined pointer cannot leave the window (or the region it names), a locked one
//! keeps the cursor still. How far the mouse itself moved is told in any case, as relative pointer
//! events: a game that only confines the pointer looks around with those too. A
//! constraint activates when the pointer is on the surface it was made on, and deactivates when
//! it leaves (smithay does that on pointer focus loss; a oneshot constraint is then destroyed,
//! a persistent one re-activates on the next entry). While a lock is active uwc's own cursor is
//! not drawn.

use smithay::{
    input::pointer::{PointerHandle, RelativeMotionEvent},
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Rectangle, Size},
    wayland::{
        compositor::RectangleKind,
        pointer_constraints::{PointerConstraint, PointerConstraintsHandler},
    },
};

use crate::{client::Fx, layer::Under, state::Uwc};

/// The nearest point in `r`: its right and bottom edges are outside of it already, where the pointer would be on
/// something else.
fn clamped(r: Rectangle<f64, Logical>, p: Point<f64, Logical>) -> Point<f64, Logical> {
    let last = |at: f64, size: f64| at + (size - 1.0).max(0.0);
    (p.x.clamp(r.loc.x, last(r.loc.x, r.size.w)), p.y.clamp(r.loc.y, last(r.loc.y, r.size.h))).into()
}

/// The constraint on the surface under the pointer, while it is active.
enum Active {
    Locked,
    /// To these parts of the surface; empty: all of it.
    Confined(Vec<Rectangle<f64, Logical>>),
}

impl Uwc {
    /// The active constraint on the surface under the pointer, if any.
    fn active_constraint(&self) -> Option<Active> {
        let surface = match self.under(self.cursor)? {
            Under::Window { surface, .. } | Under::Layer { surface, .. } => surface,
            Under::Tab { .. } => return None,
        };
        let ptr = self.pointer();
        smithay::wayland::pointer_constraints::with_pointer_constraint(&surface, &ptr, |c| {
            c.filter(|c| c.is_active()).map(|c| match &*c {
                PointerConstraint::Locked(_) => Active::Locked,
                PointerConstraint::Confined(_) => {
                    let rects = c.region().into_iter().flat_map(|r| &r.rects);
                    let added = rects.filter(|(kind, _)| matches!(kind, RectangleKind::Add));
                    Active::Confined(added.map(|(_, r)| r.to_f64()).collect())
                }
            })
        })
    }

    /// Whether a locked pointer holds the cursor still (it is not drawn then).
    pub fn pointer_locked(&self) -> bool {
        matches!(self.active_constraint(), Some(Active::Locked))
    }

    /// Tell the program that has the pointer how far the mouse moved (`raw`: without acceleration), wherever that
    /// takes the pointer. The `frame` that ends every event has to follow: Xwayland waits for it.
    pub fn relative_motion(&mut self, delta: Point<f64, Logical>, raw: Point<f64, Logical>, time: u32) {
        // Not while uwc uses the mouse itself.
        if self.is_locked() || self.drag.what.is_some() {
            return;
        }
        let ev = RelativeMotionEvent { delta, delta_unaccel: raw, utime: u64::from(time) * 1000 };
        // (It goes to whoever has the pointer, whatever is said here.)
        self.pointer().relative_motion(self, None, &ev);
    }

    /// Motion to `pos` (global px) with the constraint applied: a locked pointer stays where it is (`None`), a
    /// confined one is clamped into the window's place, intersected with the region it named.
    pub fn apply_pointer_constraint(&self, pos: Point<f64, Logical>) -> Option<Point<f64, Logical>> {
        match self.active_constraint() {
            None => Some(pos),
            Some(Active::Locked) => None,
            Some(Active::Confined(region)) => {
                let Some(idx) = self.under(self.cursor).and_then(|u| u.window()) else { return Some(pos) };
                let (window, zoom) = self.window_on_screen(idx);
                let mut allowed: Vec<Rectangle<f64, Logical>> = if region.is_empty() {
                    vec![window]
                } else {
                    region
                        .iter()
                        .map(|r| {
                            Rectangle::new(window.loc + r.loc.to_f64().upscale(zoom), r.size.to_f64().upscale(zoom))
                        })
                        .filter_map(|r| r.intersection(window))
                        .collect()
                };
                if allowed.is_empty() {
                    allowed.push(window);
                }
                // The region rect the pointer is in, else the nearest one.
                let key = |r: &Rectangle<f64, Logical>| {
                    if r.contains((pos.x, pos.y)) {
                        0.0
                    } else {
                        let c = (r.loc.x + r.size.w / 2.0, r.loc.y + r.size.h / 2.0);
                        (c.0 - pos.x).abs() + (c.1 - pos.y).abs()
                    }
                };
                let best = allowed.iter().min_by(|a, b| key(a).total_cmp(&key(b))).copied().unwrap_or(window);
                Some(clamped(best, pos))
            }
        }
    }

    /// Where a window is (global px), and its zoom.
    fn window_on_screen(&self, idx: usize) -> (Rectangle<f64, Logical>, f64) {
        let c = &self.clients[idx];
        let m = self.mon_of(c);
        let pl = self.place_on(m, c, &Fx::REST);
        let size = Size::from((c.size().w as f64 * pl.zoom, c.size().h as f64 * pl.zoom));
        (Rectangle::new(self.origin_of(m) + pl.origin, size), pl.zoom)
    }

    /// Activate the surface's constraint if it is not active yet.
    fn activate_constraint(&mut self, surface: &WlSurface) {
        let ptr = self.pointer();
        smithay::wayland::pointer_constraints::with_pointer_constraint(surface, &ptr, |c| {
            if let Some(c) = c {
                if !c.is_active() {
                    c.activate();
                }
            }
        });
    }

    /// The constraints of the surface the pointer just entered (a persistent constraint
    /// re-activates here).
    pub fn pointer_constraint_entered(&mut self, surface: &WlSurface) {
        self.activate_constraint(surface);
    }
}

impl PointerConstraintsHandler for Uwc {
    fn new_constraint(&mut self, surface: &WlSurface, _pointer: &PointerHandle<Self>) {
        // Active right away when the pointer is already on the surface.
        let over = match self.under(self.cursor) {
            Some(Under::Window { surface: s, .. } | Under::Layer { surface: s, .. }) => s == *surface,
            Some(Under::Tab { .. }) | None => false,
        };
        if over {
            self.activate_constraint(surface);
        }
        self.damage();
    }

    fn cursor_position_hint(
        &mut self,
        surface: &WlSurface,
        _pointer: &PointerHandle<Self>,
        location: Point<f64, Logical>,
    ) {
        // Where the client wants the cursor while it holds the pointer locked.
        if let Some(p) = self.hold_surface(surface).and_then(|h| self.held_on_screen(&h, location)) {
            // Not outside its window, where it would not be locked any more: Xwayland says where X's own pointer is,
            // which a game moves without looking where it ends up.
            let under = self.under(self.cursor).and_then(|u| u.window());
            let p = under.map_or(p, |idx| clamped(self.window_on_screen(idx).0, p));
            self.cursor = crate::monitors::confine(&self.monitor_rects(), None, p);
            self.redraw = true;
        }
    }
}
