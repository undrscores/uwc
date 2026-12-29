//! Windows that lie together move together: `drag-move-group` and `move-group` take along every window next to the
//! one you move, the ones next to those, and so on. Next to means that they touch, overlap, or have at most
//! `group-gap` px of canvas between them, so a block laid out by `tile-once` or put together by hand is one thing.

use smithay::utils::{Logical, Point, Rectangle};

use crate::{drag::Drag, state::Uwc};

type Rect = Rectangle<f64, Logical>;

/// The windows that move along in a drag, for the window with the id: where they were when it began.
pub type Along = (u32, Vec<(u32, Point<f64, Logical>)>);

/// Which of `rects` hang together with number `first`, itself included.
pub fn together(rects: &[Rect], first: usize, gap: f64) -> Vec<usize> {
    let mut found = vec![first];
    let mut next = 0;
    while next < found.len() {
        let r = rects[found[next]];
        // A window right at the gap is next to it too.
        let around = Rect::new((r.loc.x - gap - 0.5, r.loc.y - gap - 0.5).into(), {
            (r.size.w + 2.0 * gap + 1.0, r.size.h + 2.0 * gap + 1.0).into()
        });
        for (i, o) in rects.iter().enumerate() {
            if !found.contains(&i) && around.overlaps(*o) {
                found.push(i);
            }
        }
        next += 1;
    }
    found
}

impl Uwc {
    /// The other windows that hang together with window `id`. Pinned, fullscreen, maximized and tiled ones have a
    /// place of their own and do not come along.
    pub fn group_of(&self, id: u32) -> Vec<u32> {
        let free = |i: usize| {
            let c = &self.clients[i];
            let placed = c.pin.is_some() || c.fullscreen || self.tile_region(i).is_some();
            self.visible(c) && !placed && (c.maximized.is_none() || c.id == id)
        };
        let all: Vec<usize> = (0..self.clients.len()).filter(|&i| free(i)).collect();
        let Some(first) = all.iter().position(|&i| self.clients[i].id == id) else { return Vec::new() };
        let rects: Vec<Rect> = all.iter().map(|&i| self.clients[i].rect()).collect();
        let found = together(&rects, first, self.config.group_gap);
        found.into_iter().filter(|&n| n != first).map(|n| self.clients[all[n]].id).collect()
    }

    /// Drag window `i` with everything that hangs together with it.
    pub fn begin_move_group(&mut self, i: usize) {
        let id = self.clients[i].id;
        self.begin_move(i);
        let along = self.group_of(id);
        let at = |id: u32| self.client_index(id).map(|i| (id, self.clients[i].canvas));
        self.drag.along = (id, along.into_iter().filter_map(at).collect());
    }

    /// Whether window `other` moves along with the drag of window `id`.
    pub fn moves_along(&self, id: u32, other: u32) -> bool {
        matches!(self.drag.what, Some(Drag::Move { id: d, .. }) if d == id)
            && self.drag.along.0 == id
            && self.drag.along.1.iter().any(|(o, _)| *o == other)
    }

    /// The dragged window `id` is this far from where it began: the others follow.
    pub fn drag_group_to(&mut self, id: u32, dx: f64, dy: f64) {
        if self.drag.along.0 != id {
            return;
        }
        for (o, at) in std::mem::take(&mut self.drag.along.1) {
            // One that was closed, or left the canvas, stays behind.
            if self.client_index(o).is_some_and(|i| self.clients[i].pin.is_none()) {
                self.move_client(o, at.x + dx, at.y + dy);
                self.drag.along.1.push((o, at));
            }
        }
    }

    /// `move-group`: the focused window and everything that hangs together with it, by keys.
    pub fn move_group(&mut self, dx: f64, dy: f64) {
        let Some(id) = self.focus else { return };
        let along = self.group_of(id);
        self.release_from_tiling(id);
        for id in along.into_iter().chain([id]) {
            if let Some(at) = self.client_index(id).map(|i| self.clients[i].canvas) {
                self.move_client_eased(id, at.x + dx, at.y + dy);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_hang_together_through_each_other() {
        let r = |x: f64, y: f64, w: f64, h: f64| Rect::new((x, y).into(), (w, h).into());
        let rects = [
            r(0.0, 0.0, 100.0, 100.0),
            r(112.0, 0.0, 100.0, 100.0),   // 12 to the right of it
            r(224.0, 90.0, 100.0, 100.0),  // next to that one only
            r(300.0, 170.0, 100.0, 100.0), // under a corner of that
            r(0.0, 126.0, 100.0, 100.0),   // 26 below the first
            r(5000.0, 0.0, 100.0, 100.0),
        ];
        let sorted = |first, gap| {
            let mut v = together(&rects, first, gap);
            v.sort();
            v
        };
        assert_eq!(sorted(0, 12.0), [0, 1, 2, 3]);
        assert_eq!(sorted(3, 12.0), [0, 1, 2, 3], "the same group from every one of them");
        assert_eq!(sorted(4, 12.0), [4]);
        assert_eq!(sorted(0, 26.0), [0, 1, 2, 3, 4]);
        assert_eq!(sorted(2, 0.0), [2, 3], "only the ones that touch");
        assert_eq!(sorted(5, 100.0), [5]);
    }
}
