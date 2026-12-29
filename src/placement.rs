//! Where a new window opens (`new-window-placement`): in the free spot nearest to the middle of the view, on the
//! screen when there is one that is big enough, else just outside it (the view then goes there). There is always
//! room on the canvas, so windows need not open on top of each other.

use smithay::utils::{Logical, Point, Rectangle, Size};

use crate::state::Uwc;

type Rect = Rectangle<f64, Logical>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// The nearest spot no other window is in.
    Free,
    /// The middle of the view, each one `new-window-offset` further.
    Center,
}

/// More obstacles than this (the nearest ones count) would only make opening a window slow.
const MAX_OBSTACLES: usize = 64;

/// The top-left corner for a window of `size` that is `gap` away from every obstacle and as near to the middle of
/// `view` as can be, spots that are wholly in the view first.
pub fn free_spot(size: Size<f64, Logical>, obstacles: &[Rect], view: Rect, gap: f64) -> Point<f64, Logical> {
    let middle = |r: &Rect| (r.loc.x + r.size.w / 2.0, r.loc.y + r.size.h / 2.0);
    let (mx, my) = middle(&view);
    let distance = |r: &Rect| (middle(r).0 - mx).hypot(middle(r).1 - my);
    let mut near: Vec<Rect> = obstacles.to_vec();
    near.sort_by(|a, b| distance(a).total_cmp(&distance(b)));
    near.truncate(MAX_OBSTACLES);
    // The best spot is in the middle, against an edge of the view, or against another window.
    let lines = |mid: f64, start: f64, end: f64, len: f64, edges: &dyn Fn(&Rect) -> (f64, f64)| -> Vec<f64> {
        let mut v = vec![mid - len / 2.0, start + gap, end - gap - len];
        v.extend(near.iter().map(edges).flat_map(|(a, b)| [a - gap - len, b + gap]));
        v
    };
    let (x0, y0) = (view.loc.x, view.loc.y);
    let xs = lines(mx, x0, x0 + view.size.w, size.w, &|r| (r.loc.x, r.loc.x + r.size.w));
    let ys = lines(my, y0, y0 + view.size.h, size.h, &|r| (r.loc.y, r.loc.y + r.size.h));
    let slack = 0.01; // rounding
    let free = |p: Rect| {
        !near.iter().any(|r| {
            p.loc.x < r.loc.x + r.size.w + gap - slack
                && r.loc.x < p.loc.x + p.size.w + gap - slack
                && p.loc.y < r.loc.y + r.size.h + gap - slack
                && r.loc.y < p.loc.y + p.size.h + gap - slack
        })
    };
    let spots = xs.iter().flat_map(|x| ys.iter().map(move |y| Rect::new((*x, *y).into(), size)));
    let cost = |r: &Rect| if view.contains_rect(*r) { distance(r) } else { 1e12 + distance(r) };
    // Cheapest first, so that few of the many combinations are checked against every window.
    let mut spots: Vec<(f64, Rect)> = spots.map(|r| (cost(&r), r)).collect();
    spots.sort_by(|a, b| a.0.total_cmp(&b.0));
    let best = spots.into_iter().find(|(_, r)| free(*r));
    best.map_or((mx - size.w / 2.0, my - size.h / 2.0).into(), |(_, r)| r.loc)
}

impl Uwc {
    /// Where window `i` opens when nothing else says: its corner on the canvas, and whether that is in view.
    pub fn new_window_spot(&self, i: usize) -> (Point<f64, Logical>, bool) {
        let c = &self.clients[i];
        let size = c.rect().size;
        let vp = self.target_viewport_of(self.cur);
        let (ax, ay, aw, ah) = self.work_area();
        let corner: Point<f64, Logical> = vp.screen_to_canvas((ax, ay)).into();
        let view = Rect::new(corner, (aw / vp.zoom, ah / vp.zoom).into());
        if self.config.new_window_placement == Placement::Center {
            let n = self.clients.iter().filter(|o| o.mapped && !o.widget && o.id != c.id).count() as i32;
            let off = ((n % 8) * self.config.new_window_offset) as f64;
            let mid = view.loc + Point::from(((view.size.w - size.w) / 2.0, (view.size.h - size.h) / 2.0));
            return (mid + Point::from((off, off)), true);
        }
        // What is on the same tags, and what is pinned to this screen where it is over the canvas now.
        let mut taken: Vec<Rect> = Vec::new();
        for o in
            self.clients.iter().filter(|o| o.id != c.id && o.mapped && !o.widget && o.minimized == 0 && !o.fullscreen)
        {
            if let Some(p) = o.pin {
                if o.pin_mon == self.cur {
                    let r = o.rect().size;
                    let at: Point<f64, Logical> = vp.screen_to_canvas((p.x, p.y)).into();
                    taken.push(Rect::new(at, (r.w / vp.zoom, r.h / vp.zoom).into()));
                }
            } else if o.tags & c.tags != 0 {
                taken.push(o.rect());
            }
        }
        let gap = self.config.new_window_gap + 2.0 * self.config.deco.border_width as f64;
        let at = free_spot(size, &taken, view, gap);
        (at, view.contains_rect(Rect::new(at, size)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn a_new_window_goes_to_the_nearest_free_spot() {
        let view = r(0.0, 0.0, 1000.0, 600.0);
        let spot = |w: f64, h: f64, taken: &[Rect]| {
            let p = free_spot((w, h).into(), taken, view, 10.0);
            (p.x, p.y)
        };
        assert_eq!(spot(300.0, 200.0, &[]), (350.0, 200.0), "the middle");
        // Above and below are nearer than beside, but only when they are on the screen.
        let first = r(350.0, 200.0, 300.0, 200.0);
        assert_eq!(spot(300.0, 180.0, &[first]), (350.0, 10.0));
        assert_eq!(spot(300.0, 200.0, &[first]), (40.0, 200.0), "beside it: above is off the screen");
        // Windows far away do not matter.
        assert_eq!(spot(300.0, 200.0, &[r(5000.0, 0.0, 300.0, 200.0)]), (350.0, 200.0));
        // Too big for what is left of the screen: right outside, touching nothing.
        assert_eq!(spot(900.0, 200.0, &[first]), (50.0, -10.0));
        // Between two windows, when it fits exactly.
        let sides = [r(0.0, 0.0, 340.0, 600.0), r(660.0, 0.0, 340.0, 600.0)];
        assert_eq!(spot(300.0, 200.0, &sides), (350.0, 200.0));
        // Bigger than the screen.
        assert_eq!(spot(2000.0, 200.0, &[]), (-500.0, 200.0));
    }

    #[test]
    fn a_crowd_leaves_no_overlap() {
        let view = r(0.0, 0.0, 1000.0, 600.0);
        let mut all: Vec<Rect> = Vec::new();
        for n in 0..60 {
            let size = (200.0 + (n * 37 % 150) as f64, 120.0 + (n * 53 % 170) as f64);
            let new = Rect::new(free_spot(size.into(), &all, view, 10.0), size.into());
            assert!(all.iter().all(|o| !o.overlaps(new)), "window {n}");
            all.push(new);
        }
    }
}
