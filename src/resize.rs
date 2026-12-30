//! Resizing a window by dragging it, from any corner or edge.
//!
//! The client decides when it draws at a new size, and which (a terminal rounds down to whole cells). So
//! when the left or top side is dragged, the window is not moved with the pointer: the opposite corner is
//! remembered (`Anchor`) and every commit puts the window back against it, whatever size it came with.

use smithay::{
    input::pointer::CursorIcon,
    reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::{ResizeEdge, State},
    utils::{Logical, Point, Size},
    xwayland::xwm,
};

use crate::{client::Shell, drag::Drag, state::Uwc};

/// The sides of a window that follow the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edges {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

impl Edges {
    const fn new(left: bool, right: bool, top: bool, bottom: bool) -> Edges {
        Edges { left, right, top, bottom }
    }

    /// The corner nearest to a point in the window, given as fractions of its size.
    pub fn nearest(x: f64, y: f64) -> Edges {
        Edges::new(x < 0.5, x >= 0.5, y < 0.5, y >= 0.5)
    }

    pub fn of_xdg(e: ResizeEdge) -> Option<Edges> {
        Some(match e {
            ResizeEdge::Top => Edges::new(false, false, true, false),
            ResizeEdge::Bottom => Edges::new(false, false, false, true),
            ResizeEdge::Left => Edges::new(true, false, false, false),
            ResizeEdge::TopLeft => Edges::new(true, false, true, false),
            ResizeEdge::BottomLeft => Edges::new(true, false, false, true),
            ResizeEdge::Right => Edges::new(false, true, false, false),
            ResizeEdge::TopRight => Edges::new(false, true, true, false),
            ResizeEdge::BottomRight => Edges::new(false, true, false, true),
            _ => return None,
        })
    }

    pub fn of_x11(e: xwm::ResizeEdge) -> Edges {
        use xwm::ResizeEdge as E;
        match e {
            E::Top => Edges::new(false, false, true, false),
            E::Bottom => Edges::new(false, false, false, true),
            E::Left => Edges::new(true, false, false, false),
            E::TopLeft => Edges::new(true, false, true, false),
            E::BottomLeft => Edges::new(true, false, false, true),
            E::Right => Edges::new(false, true, false, false),
            E::TopRight => Edges::new(false, true, true, false),
            E::BottomRight => Edges::new(false, true, false, true),
        }
    }

    /// The size after the pointer moved by `(dx, dy)`.
    pub fn apply(self, orig: Size<i32, Logical>, dx: f64, dy: f64) -> (i32, i32) {
        let along = |neg: bool, pos: bool, d: f64| match (neg, pos) {
            (true, _) => -d.round() as i32,
            (_, true) => d.round() as i32,
            _ => 0,
        };
        (orig.w + along(self.left, self.right, dx), orig.h + along(self.top, self.bottom, dy))
    }

    fn cursor(self) -> CursorIcon {
        match (self.left, self.right, self.top, self.bottom) {
            (true, _, true, _) => CursorIcon::NwResize,
            (_, true, true, _) => CursorIcon::NeResize,
            (true, _, _, true) => CursorIcon::SwResize,
            (_, true, _, true) => CursorIcon::SeResize,
            (true, ..) => CursorIcon::WResize,
            (_, true, ..) => CursorIcon::EResize,
            (_, _, true, _) => CursorIcon::NResize,
            _ => CursorIcon::SResize,
        }
    }
}

/// Where the sides that do not move are, in the space of the window's position (canvas px, or screen px when
/// pinned).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    right: Option<f64>,
    bottom: Option<f64>,
    /// Or: where its centre is.
    centre: Option<Point<f64, Logical>>,
    /// The drag is over: the client still has to draw at the last size it was told.
    last: bool,
}

impl Anchor {
    /// The next size the client draws at goes around `p`.
    pub fn centre(p: Point<f64, Logical>) -> Anchor {
        Anchor { right: None, bottom: None, centre: Some(p), last: true }
    }
}

impl Uwc {
    /// Start resizing window `i` with the pointer or finger, by `edges` (None: the corner nearest to the pointer).
    /// Fullscreen windows are not resized.
    pub fn begin_resize(&mut self, i: usize, edges: Option<Edges>) {
        let c = &self.clients[i];
        if c.fullscreen {
            return;
        }
        let (id, orig, scale) = (c.id, c.size(), c.scale);
        self.forget_maximized(id);
        let pl = self.place_at_rest(&self.clients[i]);
        let start = self.drag_at();
        // A tile moves the split of its layout; anything else changes its own size.
        if let Some((region, ratio0)) = self.tile_begin_resize(id) {
            self.drag.what = Some(Drag::TileResize { id, region, start, ratio0, zoom: pl.zoom });
        } else {
            let on_screen = |size: i32| (size as f64 * pl.zoom).max(1.0);
            let p = start - self.origin_of(self.cur) - pl.origin;
            let edges = edges.unwrap_or_else(|| Edges::nearest(p.x / on_screen(orig.w), p.y / on_screen(orig.h)));
            let c = &mut self.clients[i];
            let at = c.pin.unwrap_or(c.canvas);
            let anchor = Anchor {
                right: edges.left.then_some(at.x + orig.w as f64 * scale),
                bottom: edges.top.then_some(at.y + orig.h as f64 * scale),
                centre: None,
                last: false,
            };
            c.anchor = (edges.left || edges.top).then_some(anchor);
            self.set_resizing(i, true);
            self.drag.what = Some(Drag::Resize { id, start, orig, edges });
        }
        self.drag.last = start;
        self.damage();
    }

    /// The pointer moved by `(dx, dy)` (window px) since the drag began.
    pub fn drag_resize(&mut self, id: u32, orig: Size<i32, Logical>, edges: Edges, dx: f64, dy: f64) {
        let (w, h) = edges.apply(orig, dx, dy);
        let Some(i) = self.client_index(id) else { return };
        // An X11 window is told its position with its size, so it has to be right at once.
        if self.clients[i].x11().is_some() {
            self.apply_anchor(i, (w.max(50), h.max(30)).into());
        }
        self.resize_client(id, w, h);
    }

    /// The button was let go.
    pub fn end_resize(&mut self, id: u32) {
        let Some(i) = self.client_index(id) else { return };
        self.set_resizing(i, false);
        if let Some(a) = &mut self.clients[i].anchor {
            a.last = true;
        }
        self.anchor_done(i);
    }

    /// Tell the client a resize is going on (it may draw faster, or show its size).
    fn set_resizing(&mut self, i: usize, on: bool) {
        let Shell::Wayland(w) = &self.clients[i].shell else { return };
        let Some(t) = w.toplevel() else { return };
        t.with_pending_state(|s| if on { s.states.set(State::Resizing) } else { s.states.unset(State::Resizing) });
        t.send_pending_configure();
    }

    /// A commit, perhaps with a new size: keep the sides in place that the resize does not move.
    pub fn resize_commit(&mut self, i: usize) {
        if self.clients[i].anchor.is_none() {
            return;
        }
        self.apply_anchor(i, self.clients[i].size());
        self.anchor_done(i);
    }

    fn apply_anchor(&mut self, i: usize, size: Size<i32, Logical>) {
        let c = &mut self.clients[i];
        let Some(a) = c.anchor else { return };
        let scale = c.scale;
        let put = |p: &mut Point<f64, Logical>| {
            if let Some(r) = a.right {
                p.x = r - size.w as f64 * scale;
            }
            if let Some(b) = a.bottom {
                p.y = b - size.h as f64 * scale;
            }
            if let Some(c) = a.centre {
                *p = (c.x - size.w as f64 * scale / 2.0, c.y - size.h as f64 * scale / 2.0).into();
            }
        };
        match &mut c.pin {
            Some(p) => put(p),
            None => put(&mut c.canvas),
        }
        self.damage();
    }

    /// Forget the anchor once the client has drawn at the last size of a finished resize.
    fn anchor_done(&mut self, i: usize) {
        let c = &mut self.clients[i];
        if c.anchor.is_none_or(|a| !a.last) {
            return;
        }
        let waiting = match &c.shell {
            Shell::Wayland(w) => w.toplevel().is_some_and(|t| {
                let asked = t.with_pending_state(|s| s.size);
                t.current_state().size != asked
            }),
            Shell::X11(_) => false,
        };
        if !waiting {
            c.anchor = None;
        }
    }

    /// The pointer's look during a drag of uwc's own, over whatever it is on.
    pub fn drag_cursor(&self) -> Option<CursorIcon> {
        Some(match self.drag.what? {
            Drag::Move { .. } | Drag::Pan => CursorIcon::Grabbing,
            Drag::Resize { edges, .. } | Drag::ResizeGroup { edges, .. } => edges.cursor(),
            Drag::TileResize { .. } => CursorIcon::EwResize,
            Drag::Tab { .. } => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_corner_follows_the_pointer() {
        let e = Edges::nearest(0.9, 0.1);
        assert_eq!(e, Edges::new(false, true, true, false));
        assert_eq!(e.cursor(), CursorIcon::NeResize);
        // Right by 30, up by 10: wider and taller.
        assert_eq!(e.apply((300, 200).into(), 30.0, -10.0), (330, 210));
        let left = Edges::of_xdg(ResizeEdge::Left).unwrap();
        assert_eq!(left.apply((300, 200).into(), 30.0, -10.0), (270, 200), "an edge leaves the other direction alone");
        assert_eq!(Edges::of_xdg(ResizeEdge::None), None);
    }
}
