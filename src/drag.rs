//! Dragging with the pointer: what is being dragged, and the view that goes along at the edge of the screen
//! (`edge-pan-size`). The drag itself is started and moved in input.rs.

use smithay::utils::{Logical, Point, Size};

use crate::state::Uwc;

#[derive(Default)]
pub struct Dragging {
    pub what: Option<Drag>,
    /// Pointer position at the previous step of a pan drag.
    pub last: Point<f64, Logical>,
    /// It was asked for by a client (xdg move/resize request): its press already reached the client, so the
    /// release must too, or the client's implicit grab never ends.
    pub from_client: bool,
    /// The windows that move along with the one being dragged.
    pub along: crate::group::Along,
    /// `drag_motion` is running (see `pointer_motion_to`).
    pub in_motion: bool,
    /// Alignment lines drawn while a window is dragged (snap.rs).
    pub guides: crate::snap::Guides,
}

/// Screen px the pointer moves before it is dragging: less is a shaky click.
pub const DRAG_THRESHOLD: f64 = 8.0;

/// What a pointer drag with Mod held is doing.
#[derive(Debug, Clone, Copy)]
pub enum Drag {
    /// `start` is the pointer's screen position when the drag began, `orig` the window's position
    /// then (canvas px, or screen px for a pinned window).
    Move {
        id: u32,
        start: Point<f64, Logical>,
        orig: Point<f64, Logical>,
    },
    Resize {
        id: u32,
        start: Point<f64, Logical>,
        orig: Size<i32, Logical>,
        edges: crate::resize::Edges,
    },
    Pan,
    /// Resizing a tile moves its region's main split, or changes its own share of a row: `ratio0` is what that was
    /// when the drag began.
    TileResize {
        id: u32,
        region: crate::tiling::Region,
        start: Point<f64, Logical>,
        ratio0: f64,
        /// Screen px per canvas px of the window being dragged.
        zoom: f64,
    },
}

impl Uwc {
    /// While a canvas window is dragged with the pointer against a screen edge: the view's velocity.
    pub fn edge_pan_velocity(&self) -> Option<(f64, f64)> {
        let Some(Drag::Move { id, start, .. }) = self.drag.what else { return None };
        let i = self.client_index(id)?;
        let c = &self.clients[i];
        // Taking hold of a window by its title bar at the edge is not pushing against it yet.
        let moved = self.cursor - start;
        if c.pin.is_some() || c.fullscreen || c.maximized.is_some() || moved.x.hypot(moved.y) < DRAG_THRESHOLD {
            return None;
        }
        let v = crate::canvas::edge_pan_velocity(
            {
                let p = self.cursor - self.origin_of(self.cur);
                (p.x, p.y)
            },
            self.screen_size(),
            self.config.edge_pan_size,
            self.config.edge_pan_speed,
        );
        // An edge with another monitor beyond it is for crossing, not for pushing against.
        let o = self.outer_edges();
        let v = (
            if (v.0 < 0.0 && !o.left) || (v.0 > 0.0 && !o.right) { 0.0 } else { v.0 },
            if (v.1 < 0.0 && !o.top) || (v.1 > 0.0 && !o.bottom) { 0.0 } else { v.1 },
        );
        (v != (0.0, 0.0)).then_some(v)
    }

    /// Dragging a window against a screen edge carries the view along: the view pans towards the
    /// edge and the window stays under the pointer.
    pub fn step_edge_pan(&mut self, dt: f64) -> bool {
        let Some((vx, vy)) = self.edge_pan_velocity() else { return false };
        let z = self.viewport().zoom;
        let (dx, dy) = (vx * dt / z, vy * dt / z);
        self.with_viewport(|v, _| v.pan_canvas(dx, dy));
        if let Some(Drag::Move { orig, .. }) = &mut self.drag.what {
            orig.x += dx;
            orig.y += dy;
        }
        // Re-apply the drag at the unchanged pointer position: the window follows the view.
        self.pointer_motion_to(self.cursor, 0);
        true
    }
}
