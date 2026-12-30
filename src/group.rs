//! Windows that lie together move together: `drag-move-group` and `move-group` take along every window next to the
//! one you move, the ones next to those, and so on. Next to means that they touch, overlap, or have at most
//! `group-gap` px of canvas between them, so a block laid out by `tile-once` or put together by hand is one thing.
//! `drag-resize-group` and `resize-group` make the whole block larger or smaller, `fit-group` (view.rs) goes to it.

use smithay::utils::{Logical, Point, Rectangle, Size};

use crate::{drag::Drag, resize::Edges, state::Uwc};

type Rect = Rectangle<f64, Logical>;

/// The windows that move along in a drag, for the window with the id: where they were when it began.
pub type Along = (u32, Vec<(u32, Point<f64, Logical>)>);

/// Windows with where they are, for resizing them as one.
pub type Group = Vec<(u32, Rect)>;

/// No window of a group gets narrower or lower than this (canvas px).
const SMALLEST: f64 = 60.0;

/// Where the edges `at` go along one axis when a block of windows from `spans[..].0` to `.1` gets `by` longer: what
/// windows cover is stretched, the gaps stay as wide as they are. The near end stays in place.
fn stretch(spans: &[(f64, f64)], by: f64) -> impl Fn(f64) -> f64 {
    // The stretches with a window in them, in order, those that overlap taken together.
    let mut sorted = spans.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut covered: Vec<(f64, f64)> = Vec::new();
    for (a, b) in sorted {
        match covered.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => covered.push((a, b)),
        }
    }
    let all: f64 = covered.iter().map(|(a, b)| b - a).sum();
    // The narrowest window says how far this can go.
    let narrowest = spans.iter().map(|(a, b)| b - a).fold(f64::INFINITY, f64::min);
    let k = ((all + by) / all).max((SMALLEST / narrowest).min(1.0));
    move |at: f64| {
        let start = covered.first().map_or(at, |c| c.0);
        let inside: f64 = covered.iter().map(|(a, b)| (at.min(*b) - a).max(0.0)).sum();
        start + inside * k + (at - start - inside)
    }
}

/// The windows of a block that gets `by` larger, dragged by `edges`: the opposite ones stay.
fn resized(rects: &[Rect], edges: Edges, by: (f64, f64)) -> Vec<Rect> {
    let xs: Vec<_> = rects.iter().map(|r| (r.loc.x, r.loc.x + r.size.w)).collect();
    let ys: Vec<_> = rects.iter().map(|r| (r.loc.y, r.loc.y + r.size.h)).collect();
    let (fx, fy) = (stretch(&xs, by.0), stretch(&ys, by.1));
    let far = |s: &[(f64, f64)]| s.iter().map(|s| s.1).fold(f64::NEG_INFINITY, f64::max);
    // The end that was dragged moved; when that is the near one, everything goes back by as much.
    let shift = |drags_near: bool, far: f64, f: &dyn Fn(f64) -> f64| if drags_near { far - f(far) } else { 0.0 };
    let (sx, sy) = (shift(edges.left, far(&xs), &fx), shift(edges.top, far(&ys), &fy));
    let one = |r: &Rect| {
        let (l, t) = (fx(r.loc.x), fy(r.loc.y));
        let (w, h) = (fx(r.loc.x + r.size.w) - l, fy(r.loc.y + r.size.h) - t);
        Rect::new((l + sx, t + sy).into(), (w, h).into())
    };
    rects.iter().map(one).collect()
}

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

/// Resizing.
impl Uwc {
    /// Window `id` and what hangs together with it, all loose from what laid them out.
    fn loose_group(&mut self, id: u32) -> Group {
        let ids: Vec<u32> = self.group_of(id).into_iter().chain([id]).collect();
        self.release_from_tiling(id);
        ids.iter().filter_map(|&id| self.client_index(id).map(|i| (id, self.clients[i].rect()))).collect()
    }

    /// Resize window `i` with everything that hangs together with it, by the corner of it all that is nearest to the
    /// pointer.
    pub fn begin_resize_group(&mut self, i: usize) {
        let c = &self.clients[i];
        if c.fullscreen {
            return;
        }
        if c.pin.is_some() {
            return self.begin_resize(i, None);
        }
        let group = self.loose_group(c.id);
        let Some(all) = group.iter().map(|g| g.1).reduce(Rect::merge) else { return };
        let at = self.drag_on_canvas() - all.loc;
        let edges = Edges::nearest(at.x / all.size.w.max(1.0), at.y / all.size.h.max(1.0));
        let start = self.drag_at();
        let zoom = self.viewport_of(self.mon_at(start)).zoom;
        self.drag.group = group;
        self.drag.what = Some(Drag::ResizeGroup { start, edges, zoom });
        self.drag.last = start;
        self.damage();
    }

    /// The pointer moved by `(dx, dy)` canvas px since the drag began.
    pub fn drag_resize_group(&mut self, edges: Edges, dx: f64, dy: f64) {
        let by = |neg: bool, d: f64| if neg { -d } else { d };
        let group = std::mem::take(&mut self.drag.group);
        self.group_to(&group, edges, (by(edges.left, dx), by(edges.top, dy)), false);
        self.drag.group = group;
    }

    /// The windows of `group` go where they are when all of it is `by` larger.
    fn group_to(&mut self, group: &Group, edges: Edges, by: (f64, f64), eased: bool) {
        let rects: Vec<Rect> = group.iter().map(|g| g.1).collect();
        for ((id, _), r) in group.iter().zip(resized(&rects, edges, by)) {
            // One that was closed, pinned or made fullscreen meanwhile is left alone.
            let Some(c) = self.client_index(*id).map(|i| &self.clients[i]) else { continue };
            if c.pin.is_some() || c.fullscreen {
                continue;
            }
            let size: Size<f64, Logical> = r.size.downscale(c.scale);
            if eased {
                self.move_client_eased(*id, r.loc.x, r.loc.y);
            } else {
                self.move_client(*id, r.loc.x, r.loc.y);
            }
            self.resize_client(*id, size.w.round() as i32, size.h.round() as i32);
        }
    }

    /// `resize-group`: the focused window and everything that hangs together with it, by keys.
    pub fn resize_group(&mut self, dx: f64, dy: f64) {
        let Some(i) = self.focus.and_then(|id| self.client_index(id)) else { return };
        if self.clients[i].pin.is_some() || self.clients[i].fullscreen {
            return;
        }
        let group = self.loose_group(self.clients[i].id);
        self.group_to(&group, Edges::nearest(1.0, 1.0), (dx, dy), true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_is_resized_with_its_gaps_as_they_are() {
        let r = |x: f64, y: f64, w: f64, h: f64| Rect::new((x, y).into(), (w, h).into());
        // One tall window, and two of half its height next to it, with 10 between them all.
        let block = [r(100.0, 0.0, 200.0, 210.0), r(310.0, 0.0, 100.0, 100.0), r(310.0, 110.0, 100.0, 100.0)];
        let corner = Edges::nearest(1.0, 1.0);
        let larger = resized(&block, corner, (150.0, 0.0));
        // 300 px of windows become 450.
        assert_eq!(larger, [r(100.0, 0.0, 300.0, 210.0), r(410.0, 0.0, 150.0, 100.0), r(410.0, 110.0, 150.0, 100.0)]);
        // By the other corner the far side stays: it ends at 410 as before.
        let larger = resized(&block, Edges::nearest(0.0, 0.0), (150.0, 0.0));
        assert_eq!(larger[0], r(-50.0, 0.0, 300.0, 210.0));
        assert_eq!(larger[2].loc.x + larger[2].size.w, 410.0);
        // Where one window lies along the gap of others it is stretched with them, so that they stay level.
        let taller = resized(&block, corner, (0.0, 210.0));
        assert_eq!((taller[0].size.h, taller[2].loc.y + taller[2].size.h), (420.0, 420.0));
        // Not smaller than a window can be.
        let least = resized(&block, corner, (-5000.0, 0.0));
        assert_eq!((least[1].size.w, least[0].size.w), (60.0, 120.0));
        assert_eq!(resized(&block, corner, (0.0, 0.0)), block);
        // A single window is a block too, and one that is tiny already does not grow for that.
        assert_eq!(resized(&[r(0.0, 0.0, 40.0, 40.0)], corner, (-20.0, 0.0))[0], r(0.0, 0.0, 40.0, 40.0));
    }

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
