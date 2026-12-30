//! Canvas geometry: a viewport (camera) onto an infinite 2D plane.
//!
//! Windows live at canvas coordinates. `Viewport.x/y` is the canvas point shown at the
//! top-left corner of the screen and `zoom` is screen px per canvas px, exactly as in uwm.

pub const ZOOM_MIN: f64 = 0.05;
pub const ZOOM_MAX: f64 = 8.0;

/// The canvas is not quite infinite: this far from its middle it ends, for views and windows (a hundred million px,
/// 50000 screens). Positions are told to programs and laid out in whole px, which have to fit in 32 bits.
pub const EDGE: f64 = 1e8;

/// The point of the canvas nearest to `p`.
pub fn on_canvas(p: (f64, f64)) -> (f64, f64) {
    (p.0.clamp(-EDGE, EDGE), p.1.clamp(-EDGE, EDGE))
}

/// A screen rectangle `(x, y, width, height)` in logical px.
pub type Area = (f64, f64, f64, f64);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

impl Default for Viewport {
    fn default() -> Self {
        Viewport { x: 0.0, y: 0.0, zoom: 1.0 }
    }
}

impl Viewport {
    /// Show canvas point `p` at the top-left of the screen. (Sums with numbers near the end of what there is can come out
    /// as no number at all: the view stays where it is then, as it could never leave such a place.)
    pub fn go_to(&mut self, p: (f64, f64)) {
        if !p.0.is_nan() && !p.1.is_nan() {
            (self.x, self.y) = on_canvas(p);
        }
    }

    pub fn canvas_to_screen(&self, p: (f64, f64)) -> (f64, f64) {
        ((p.0 - self.x) * self.zoom, (p.1 - self.y) * self.zoom)
    }

    pub fn screen_to_canvas(&self, p: (f64, f64)) -> (f64, f64) {
        (p.0 / self.zoom + self.x, p.1 / self.zoom + self.y)
    }

    /// Move the view by a screen-space delta (dragging the canvas under the pointer).
    pub fn pan_screen(&mut self, dx: f64, dy: f64) {
        self.pan_canvas(-dx / self.zoom, -dy / self.zoom);
    }

    /// Move the view by a canvas-space delta.
    pub fn pan_canvas(&mut self, dx: f64, dy: f64) {
        self.go_to((self.x + dx, self.y + dy));
    }

    /// Multiply the zoom by `factor`, keeping the canvas point under screen point `at` fixed.
    pub fn zoom_at(&mut self, factor: f64, at: (f64, f64)) {
        self.set_zoom_at((self.zoom * factor).clamp(ZOOM_MIN, ZOOM_MAX), at);
    }

    pub fn set_zoom_at(&mut self, zoom: f64, at: (f64, f64)) {
        let zoom = if zoom.is_nan() { self.zoom } else { zoom.clamp(ZOOM_MIN, ZOOM_MAX) };
        let c = self.screen_to_canvas(at);
        self.zoom = zoom;
        self.go_to((c.0 - at.0 / zoom, c.1 - at.1 / zoom));
    }

    /// Centre canvas point `c` in `area`, a screen rectangle `(x, y, w, h)` in logical px (the work
    /// area: the screen minus what bars reserve).
    pub fn center_on(&mut self, c: (f64, f64), area: Area) {
        self.go_to((c.0 - (area.0 + area.2 / 2.0) / self.zoom, c.1 - (area.1 + area.3 / 2.0) / self.zoom));
    }

    /// Zoom and pan so the canvas rectangle `(x, y, w, h)` fits `area` with `margin` screen px around it.
    pub fn fit(&mut self, rect: (f64, f64, f64, f64), area: Area, margin: f64) {
        let (x, y, w, h) = rect;
        let zx = (area.2 - 2.0 * margin) / w.max(1.0);
        let zy = (area.3 - 2.0 * margin) / h.max(1.0);
        self.zoom = zx.min(zy).clamp(ZOOM_MIN, ZOOM_MAX);
        self.center_on((x + w / 2.0, y + h / 2.0), area);
    }

    /// This zoom, with the middle of `area` staying where it is.
    pub fn zoom_to(&mut self, zoom: f64, area: Area) {
        self.set_zoom_at(zoom, (area.0 + area.2 / 2.0, area.1 + area.3 / 2.0));
    }
}

/// Number of tags (workspaces); each has its own canvas and viewport.
pub const TAGCOUNT: usize = 9;
pub const ALLTAGS: u32 = (1 << TAGCOUNT) - 1;

/// The viewport in use for a tag set is the one of its lowest tag, as in uwm.
pub fn lowest_tag(tagset: u32) -> usize {
    (tagset & ALLTAGS).trailing_zeros().min(TAGCOUNT as u32 - 1) as usize
}

/// How fast the view should move (screen px/s, the direction the view goes) while a window is
/// dragged with the pointer at `p` in a screen of `bounds` (w, h): zero until the pointer is within
/// `size` px of an edge, then up to `speed` at the edge itself.
pub fn edge_pan_velocity(p: (f64, f64), bounds: (f64, f64), size: f64, speed: f64) -> (f64, f64) {
    if size <= 0.0 || speed <= 0.0 {
        return (0.0, 0.0);
    }
    let axis = |v: f64, len: f64| {
        let (near, far) = (v, len - 1.0 - v);
        if near < size {
            -speed * ((size - near.max(0.0)) / size).min(1.0)
        } else if far < size {
            speed * ((size - far.max(0.0)) / size).min(1.0)
        } else {
            0.0
        }
    };
    (axis(p.0, bounds.0), axis(p.1, bounds.1))
}

/// One step of `dt` seconds of something that is `x` away from where it is going, at speed `v`, and takes about `ms`
/// to get there: (distance, speed) after it. With `bounce` 0 it closes in on it by the same fraction per time; above
/// that it is a weight on a spring, less damped the higher. Exact, so how often it is called does not matter.
pub fn spring(x: f64, v: f64, dt: f64, ms: f64, bounce: f64) -> (f64, f64) {
    let tau = (ms / 1000.0 / 4.0).max(1e-4);
    if bounce <= 0.0 {
        return (x * (-dt / tau).exp(), 0.0);
    }
    let zeta = 1.0 - 0.8 * bounce.min(1.0);
    let w = 1.2 / tau;
    let (decay, wd) = (zeta * w, w * (1.0 - zeta * zeta).sqrt());
    let b = (v + decay * x) / wd;
    let (sin, cos) = (wd * dt).sin_cos();
    let e = (-decay * dt).exp();
    (e * (x * cos + b * sin), e * ((b * wd - decay * x) * cos - (x * wd + decay * b) * sin))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: (f64, f64), b: (f64, f64)) -> bool {
        (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9
    }

    #[test]
    fn the_canvas_ends_somewhere() {
        let mut v = Viewport::default();
        v.pan_canvas(1e300, -5.0);
        assert_eq!((v.x, v.y), (EDGE, -5.0));
        (0..100).for_each(|_| v.pan_screen(1e9, 1e9));
        assert_eq!((v.x, v.y), (-EDGE, -EDGE));
        v.center_on((1e12, 0.0), (0.0, 0.0, 100.0, 100.0));
        assert_eq!((v.x, v.y), (EDGE, -50.0));
    }

    #[test]
    fn a_spring_swings_past_and_settles_however_often_it_is_stepped() {
        let run = |dt: f64, bounce: f64| {
            let (mut x, mut v, mut far) = (100.0, 0.0, 0.0f64);
            let mut at = Vec::new();
            for n in 1..=(2.0 / dt) as usize {
                (x, v) = spring(x, v, dt, 200.0, bounce);
                far = far.min(x);
                if n as f64 * dt <= 0.128 + 1e-9 {
                    at = vec![x, v];
                }
            }
            (at, far, x)
        };
        let (coarse, far, end) = run(0.016, 0.5);
        let (fine, ..) = run(0.004, 0.5);
        assert!((coarse[0] - fine[0]).abs() < 1e-6 && (coarse[1] - fine[1]).abs() < 1e-3, "{coarse:?} {fine:?}");
        assert!(far < -3.0 && far > -30.0, "past it by {far}");
        assert!(end.abs() < 0.01, "ends at {end}");
        assert!(run(0.016, 1.0).1 < far - 10.0, "more bounce goes further");
        assert_eq!(run(0.016, 0.0).1, 0.0, "none stops there");
    }

    /// Whatever is asked of a view, it stays a view: finite, on the canvas, with a zoom that is allowed, and whole px
    /// that fit in 32 bits wherever a window is.
    #[test]
    fn a_view_stays_a_view() {
        let far = [0.0, -0.0, 1.0, -7.5, 1e-300, 1e8, -1e8, 1e17, -1e300, f64::MAX, f64::MIN];
        let mut seed = 7u64;
        let mut pick = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            far[(seed >> 33) as usize % far.len()]
        };
        let mut v = Viewport::default();
        for step in 0..20_000 {
            let (a, b, c, d) = (pick(), pick(), pick(), pick());
            let area = (0.0, 30.0, 1920.0, 1050.0);
            match step % 7 {
                0 => v.pan_screen(a, b),
                1 => v.pan_canvas(a, b),
                2 => v.zoom_at(a, (b, c)),
                3 => v.set_zoom_at(a, (b, c)),
                4 => v.fit((a, b, c, d), area, 40.0),
                5 => v.center_on((a, b), area),
                _ => v.zoom_to(a, area),
            }
            assert!((ZOOM_MIN..=ZOOM_MAX).contains(&v.zoom), "{v:?} after {step}: {a} {b} {c} {d}");
            assert!(v.x.abs() <= EDGE && v.y.abs() <= EDGE, "{v:?} after {step}: {a} {b} {c} {d}");
            let s = v.canvas_to_screen(on_canvas((a, b)));
            assert!(s.0.abs() <= f64::from(i32::MAX) && s.1.abs() <= f64::from(i32::MAX), "{s:?}");
        }
    }

    #[test]
    fn roundtrip() {
        let v = Viewport { x: 120.0, y: -40.0, zoom: 0.5 };
        let p = (333.0, 77.0);
        assert!(close(v.screen_to_canvas(v.canvas_to_screen(p)), p));
    }

    #[test]
    fn pan_moves_canvas_with_pointer() {
        let mut v = Viewport { x: 0.0, y: 0.0, zoom: 2.0 };
        let before = v.canvas_to_screen((100.0, 100.0));
        v.pan_screen(30.0, -10.0);
        let after = v.canvas_to_screen((100.0, 100.0));
        assert!(close((after.0 - before.0, after.1 - before.1), (30.0, -10.0)));
    }

    #[test]
    fn zoom_keeps_point_fixed() {
        let mut v = Viewport { x: 50.0, y: 10.0, zoom: 1.0 };
        let at = (400.0, 300.0);
        let c = v.screen_to_canvas(at);
        v.zoom_at(1.25, at);
        v.zoom_at(1.25, at);
        assert!(close(v.screen_to_canvas(at), c));
        assert!((v.zoom - 1.5625).abs() < 1e-9);
    }

    #[test]
    fn zoom_is_clamped() {
        let mut v = Viewport::default();
        v.zoom_at(1e9, (0.0, 0.0));
        assert_eq!(v.zoom, ZOOM_MAX);
        v.zoom_at(1e-9, (0.0, 0.0));
        assert_eq!(v.zoom, ZOOM_MIN);
    }

    #[test]
    fn fit_contains_rect() {
        let mut v = Viewport::default();
        v.fit((1000.0, 1000.0, 400.0, 200.0), (0.0, 0.0, 800.0, 600.0), 20.0);
        let (sx, sy) = v.canvas_to_screen((1000.0, 1000.0));
        let (ex, ey) = v.canvas_to_screen((1400.0, 1200.0));
        assert!(sx >= 19.9 && sy >= 0.0 && ex <= 780.1 && ey <= 600.0);
    }

    #[test]
    fn center_respects_the_work_area() {
        // A 30 px bar on top: the work area is 0,30 800x570, its centre is at screen (400, 315).
        let mut v = Viewport { x: 0.0, y: 0.0, zoom: 2.0 };
        v.center_on((500.0, 500.0), (0.0, 30.0, 800.0, 570.0));
        let s = v.canvas_to_screen((500.0, 500.0));
        assert!(close(s, (400.0, 315.0)), "{s:?}");
    }

    #[test]
    fn lowest_tag_picks_first_set_bit() {
        assert_eq!(lowest_tag(0b100), 2);
        assert_eq!(lowest_tag(0b110), 1);
        assert_eq!(lowest_tag(0), TAGCOUNT - 1);
    }

    #[test]
    fn edge_pan_speeds_up_towards_the_edge() {
        let b = (1000.0, 600.0);
        assert_eq!(edge_pan_velocity((500.0, 300.0), b, 20.0, 800.0), (0.0, 0.0));
        assert_eq!(edge_pan_velocity((0.0, 300.0), b, 20.0, 800.0), (-800.0, 0.0));
        assert_eq!(edge_pan_velocity((999.0, 599.0), b, 20.0, 800.0), (800.0, 800.0));
        // Halfway into the zone: half speed.
        assert_eq!(edge_pan_velocity((10.0, 300.0), b, 20.0, 800.0), (-400.0, 0.0));
        assert_eq!(edge_pan_velocity((0.0, 0.0), b, 0.0, 800.0), (0.0, 0.0), "size 0 turns it off");
    }
}
