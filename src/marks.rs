//! Marks at the edges of the screen for windows that are outside it (`offscreen-marks`): a bar in the window's
//! border color (or `offscreen-mark-color`) where it would come in, as long as the window is wide (or high) there, fading with the distance.

use std::collections::HashMap;

use smithay::{
    backend::renderer::{
        element::{solid::SolidColorRenderElement, Id, Kind},
        utils::CommitCounter,
    },
    utils::{Logical, Point, Rectangle, Size},
};

use crate::{render::UwcElement, state::Uwc};

type Rect = Rectangle<f64, Logical>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    All,
    Urgent,
    Off,
}

/// A bar's id and look for the damage tracking, per monitor and window.
#[derive(Default)]
pub struct Marks(HashMap<(usize, u32), (Id, CommitCounter, [f32; 4])>);

/// No bar is shorter than this (screen px).
const SHORTEST: f64 = 24.0;
/// How many screens away a window's bar is at its faintest.
const FAR: f64 = 3.0;
const FAINTEST: f64 = 0.25;

/// The bar on the edge of `screen` for a window at `r`, `size` px thick, and how far away the window is (in
/// screens). None when any of it is on the screen.
pub fn mark(r: Rect, screen: Rect, size: f64) -> Option<(Rect, f64)> {
    if r.overlaps(screen) {
        return None;
    }
    // How far it is past an edge, per axis: negative on the left or top, 0 where it is level with the screen.
    let past = |at: f64, len: f64, from: f64, room: f64| {
        if at + len <= from {
            at + len - from
        } else if at >= from + room {
            at - from - room
        } else {
            0.0
        }
    };
    let (s, z) = (screen.loc, screen.size);
    let (dx, dy) = (past(r.loc.x, r.size.w, s.x, z.w), past(r.loc.y, r.size.h, s.y, z.h));
    // The part of an edge that is level with the window, at least `SHORTEST` long and on the screen.
    let span = |at: f64, len: f64, from: f64, room: f64| {
        let shortest = SHORTEST.min(room);
        let a = at.max(from).min(from + room - shortest);
        let b = (at + len).min(from + room).max(a + shortest);
        (a, b - a)
    };
    let (rx, w) = span(r.loc.x, r.size.w, s.x, z.w);
    let (ry, h) = span(r.loc.y, r.size.h, s.y, z.h);
    // Off to one side it is on that edge; off a corner, on the edge it is further past.
    let bar = if dx.abs() / z.w >= dy.abs() / z.h {
        let x = if dx < 0.0 { s.x } else { s.x + z.w - size };
        Rect::new((x, ry).into(), (size, h).into())
    } else {
        let y = if dy < 0.0 { s.y } else { s.y + z.h - size };
        Rect::new((rx, y).into(), (w, size).into())
    };
    Some((bar, (dx / z.w).hypot(dy / z.h)))
}

impl Uwc {
    pub fn mark_elements(&mut self, m: usize, scale: f64) -> Vec<UwcElement> {
        let mut known = std::mem::take(&mut self.marks.0);
        let mut out = Vec::new();
        let mut used = Vec::new();
        let which = self.config.offscreen_marks;
        if which != Which::Off && !self.covered(m) {
            let (ax, ay, aw, ah) = self.work_area_of(m);
            let screen = Rect::new((ax, ay).into(), (aw, ah).into());
            let mut marks: Vec<(u32, bool, Rect, [f32; 4])> = Vec::new();
            for c in
                self.clients.iter().filter(|c| c.pin.is_none() && !c.widget && !c.fullscreen && self.visible_on(m, c))
            {
                if which == Which::Urgent && !c.urgent {
                    continue;
                }
                let pl = self.place_on(m, c, &c.fx);
                let r = Rect::new(pl.origin, c.size().to_f64().upscale(pl.zoom));
                let Some((bar, far)) = mark(r, screen, self.config.offscreen_mark_size) else { continue };
                let o = self.deco_for(c);
                let mut color = if c.urgent {
                    o.urgent_color
                } else if let Some(own) = self.config.offscreen_mark_color {
                    own
                } else if self.focus == Some(c.id) {
                    o.focus_color
                } else {
                    o.border_color
                };
                if !c.urgent {
                    color[3] *= (1.0 - (1.0 - FAINTEST) * (far / FAR).min(1.0)) as f32;
                }
                marks.push((c.id, c.urgent, bar, color));
            }
            // Front to back: the ones that want attention, then as the windows are stacked.
            marks.reverse();
            marks.sort_by_key(|(_, urgent, ..)| !urgent);
            for (id, _, bar, color) in marks {
                // Whole steps, so that a view that moves does not make a new color every frame.
                let color = [color[0], color[1], color[2], (color[3] * 32.0).round() / 32.0];
                let slot = known.entry((m, id)).or_insert_with(|| (Id::new(), CommitCounter::default(), color));
                if slot.2 != color {
                    slot.1.increment();
                    slot.2 = color;
                }
                used.push((m, id));
                let at = Point::from((bar.loc.x * scale, bar.loc.y * scale)).to_i32_round();
                let size = Size::from((bar.size.w * scale, bar.size.h * scale)).to_i32_round();
                let geo = Rectangle::new(at, size);
                // Solid colors are premultiplied.
                let [r, g, b, a] = color;
                let e = SolidColorRenderElement::new(
                    slot.0.clone(),
                    geo,
                    slot.1,
                    [r * a, g * a, b * a, a],
                    Kind::Unspecified,
                );
                out.push(UwcElement::from(e));
            }
        }
        known.retain(|k, _| k.0 != m || used.contains(k));
        self.marks.0 = known;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_is_where_the_window_would_come_in() {
        let r = |x: f64, y: f64, w: f64, h: f64| Rect::new((x, y).into(), (w, h).into());
        // A screen with a bar of 30 px at the top.
        let screen = r(0.0, 30.0, 1000.0, 600.0);
        let bar = |win: Rect| mark(win, screen, 4.0).map(|(b, _)| (b.loc.x, b.loc.y, b.size.w, b.size.h));
        assert_eq!(bar(r(990.0, 100.0, 300.0, 200.0)), None, "a corner of it shows");
        assert_eq!(bar(r(1500.0, 100.0, 300.0, 200.0)), Some((996.0, 100.0, 4.0, 200.0)));
        assert_eq!(bar(r(-500.0, 0.0, 300.0, 200.0)), Some((0.0, 30.0, 4.0, 170.0)), "only as far as it is level");
        assert_eq!(bar(r(100.0, -900.0, 300.0, 200.0)), Some((100.0, 30.0, 300.0, 4.0)), "under the bar");
        assert_eq!(bar(r(100.0, 2000.0, 5000.0, 200.0)), Some((100.0, 626.0, 900.0, 4.0)));
        // Past a corner: in the corner, on the edge it is further past, never shorter than you can see.
        assert_eq!(bar(r(3000.0, 700.0, 300.0, 200.0)), Some((996.0, 606.0, 4.0, 24.0)));
        assert_eq!(bar(r(1100.0, -2000.0, 300.0, 200.0)), Some((976.0, 30.0, 24.0, 4.0)));
        // The distance is in screens.
        assert_eq!(mark(r(2000.0, 100.0, 300.0, 200.0), screen, 4.0).unwrap().1, 1.0);
        assert_eq!(mark(r(0.0, -1370.0, 300.0, 200.0), screen, 4.0).unwrap().1, 2.0);
    }
}
