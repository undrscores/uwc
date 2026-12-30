//! Where the monitors sit in the global input space (logical px): each at its `position` from the config
//! or an output-management client, the ones without one in a row to the right. The space is only about
//! the pointer (and what clients are told): every monitor is its own camera onto the canvas.
//!
//! Two things keep every monitor reachable whatever the positions say. Monitors never overlap: one that
//! would is pushed right until it does not (so raising a monitor's logical size by lowering its scale
//! moves its neighbour along). And a gap between two monitors is no wall: the pointer steps over it.

use std::time::Duration;

use smithay::{
    output::{Output, Scale},
    reexports::{
        calloop::timer::{TimeoutAction, Timer},
        wayland_server::backend::GlobalId,
    },
    utils::{Logical, Point, Rectangle, Size, Transform},
};

use crate::{
    canvas::{lowest_tag, Viewport, TAGCOUNT},
    state::Uwc,
};

pub struct Monitor {
    pub output: Output,
    /// Logical size in px (this monitor's screen).
    pub size: Size<i32, Logical>,
    /// Where the monitor sits in the global input space (monitors.rs).
    pub origin: Point<f64, Logical>,
    /// This monitor's view of each tag: one canvas, one camera per monitor.
    pub vp: [Viewport; TAGCOUNT],
    /// The view before the overview was opened.
    pub overview: Option<Viewport>,
    /// Saved views per tag: `bookmarks[tag][n]`.
    pub bookmarks: [[Option<Viewport>; 9]; TAGCOUNT],
    /// The eased move in progress: the tag it belongs to, and the view `vp[tag]` is heading for.
    pub target: Option<(usize, Viewport)>,
    /// The views before this one (history.rs).
    pub history: crate::history::History,
    /// Sharp zoom: the zoom this monitor's windows are told, once it has settled.
    pub settled_zoom: f64,
    /// Whether it has a variable refresh rate now, and what the output was last told to do (vrr.rs).
    pub vrr: bool,
    pub vrr_wanted: bool,
    /// Its frames do not wait for its refresh (tearing.rs).
    pub tearing: bool,
    pub direct: crate::direct::Direct,
    pub icc: crate::icc::Mode,
    pub hdr: crate::hdr::Mode,
    /// The output's power mode (zwlr-output-power-management): a blanked monitor draws nothing.
    pub powered: bool,
    /// The zoom seen last turn, and a counter so only the last zoom change of a burst settles.
    pub seen_zoom: f64,
}

impl Monitor {
    /// The view of the tag in use; tags are shared, each monitor has its own camera.
    pub fn viewport(&self, tagset: u32) -> Viewport {
        self.vp[lowest_tag(tagset)]
    }

    /// Jump to where an eased move is heading.
    pub fn settle(&mut self) {
        if let Some((t, v)) = self.target.take() {
            self.vp[t] = v;
        }
    }

    /// For direct, instant changes: a pending eased move is finished first, so they build on the
    /// view IPC reported and nothing is left to pull it back.
    pub fn viewport_mut(&mut self, tagset: u32) -> &mut Viewport {
        self.settle();
        &mut self.vp[lowest_tag(tagset)]
    }

    /// Where the view of `tag` is going: the end of an eased move, else the view itself.
    pub fn view_of(&self, tag: usize) -> Viewport {
        match self.target {
            Some((t, v)) if t == tag => v,
            _ => self.vp[tag],
        }
    }

    pub fn target_viewport(&self, tagset: u32) -> Viewport {
        self.view_of(lowest_tag(tagset))
    }
}

/// Outputs that show nothing.
#[derive(Default)]
pub struct Away {
    /// Monitors that went away, for their views when they come back.
    gone: Vec<Monitor>,
    /// Connected outputs that are turned off: not monitors, but heads a client can turn on again.
    pub off: Vec<Output>,
    /// Those that show what a monitor shows, and its name (mirror.rs).
    pub mirrors: Vec<(Output, String)>,
}

/// The furthest a monitor may be placed from the origin.
pub const FAR: i32 = 100_000;

type Rect = Rectangle<i32, Logical>;
type Pos = Point<f64, Logical>;

/// What there is to place: the position a monitor should have, if any, and its size.
pub type Wanted = (Option<(i32, i32)>, Size<i32, Logical>);

/// Where each monitor goes.
pub fn place(mons: &[Wanted]) -> Vec<Rect> {
    let mut out: Vec<Option<Rect>> = vec![None; mons.len()];
    for (i, (at, size)) in mons.iter().enumerate() {
        let Some(at) = at else { continue };
        let mut r = Rect::new((*at).into(), *size);
        while let Some(o) = out.iter().flatten().find(|o| o.overlaps(r)) {
            r.loc.x = o.loc.x + o.size.w;
        }
        out[i] = Some(r);
    }
    for (i, (_, size)) in mons.iter().enumerate() {
        if out[i].is_none() {
            // Level with the monitor it goes next to (the first of several that end there), so the pointer
            // can cross.
            let last = out.iter().flatten().rev().max_by_key(|o| o.loc.x + o.size.w);
            let at = last.map(|o| (o.loc.x + o.size.w, o.loc.y)).unwrap_or((0, 0));
            out[i] = Some(Rect::new(at.into(), *size));
        }
    }
    out.into_iter().flatten().collect()
}

fn in_columns(r: &Rect, x: f64) -> bool {
    x >= r.loc.x as f64 && x < (r.loc.x + r.size.w) as f64
}

fn in_rows(r: &Rect, y: f64) -> bool {
    y >= r.loc.y as f64 && y < (r.loc.y + r.size.h) as f64
}

pub fn contains(r: &Rect, p: Pos) -> bool {
    in_columns(r, p.x) && in_rows(r, p.y)
}

/// The spot in `r` (up to its last whole px) closest to `p`.
fn closest(r: &Rect, p: Pos) -> Pos {
    let (x, y) = (r.loc.x as f64, r.loc.y as f64);
    let (w, h) = (r.size.w.max(1) as f64, r.size.h.max(1) as f64);
    (p.x.clamp(x, x + w - 1.0), p.y.clamp(y, y + h - 1.0)).into()
}

fn distance(a: Pos, b: Pos) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

/// The monitor `p` is on, else the closest one.
pub fn at(mons: &[Rect], p: Pos) -> Option<usize> {
    mons.iter().position(|r| contains(r, p)).or_else(|| {
        let d = |i: &usize| distance(closest(&mons[*i], p), p);
        (0..mons.len()).min_by(|a, b| d(a).total_cmp(&d(b)))
    })
}

/// Which edges of monitor `m` are the end of the screen at `p`: no other monitor lies beyond them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outer {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

pub fn outer(mons: &[Rect], m: usize, p: Pos) -> Outer {
    let r = mons[m];
    let none = |beyond: &dyn Fn(&Rect) -> bool| !mons.iter().enumerate().any(|(i, b)| i != m && beyond(b));
    Outer {
        left: none(&|b| in_rows(b, p.y) && b.loc.x + b.size.w <= r.loc.x),
        right: none(&|b| in_rows(b, p.y) && b.loc.x >= r.loc.x + r.size.w),
        top: none(&|b| in_columns(b, p.x) && b.loc.y + b.size.h <= r.loc.y),
        bottom: none(&|b| in_columns(b, p.x) && b.loc.y >= r.loc.y + r.size.h),
    }
}

/// Where a pointer heading for `to` ends up. Coming from monitor `from` it stays on it unless there is
/// another one in that direction, across a gap or not; put down from nowhere (an absolute device), it goes to
/// the closest spot on any.
pub fn confine(mons: &[Rect], from: Option<usize>, to: Pos) -> Pos {
    if let Some(m) = mons.iter().position(|r| contains(r, to)) {
        // Stop at the last whole px of the screen, but pass smoothly from one monitor to the next.
        let (o, stop) = (outer(mons, m, to), closest(&mons[m], to));
        return (if o.right { stop.x } else { to.x }, if o.bottom { stop.y } else { to.y }).into();
    }
    if let Some(a) = from.and_then(|i| mons.get(i)) {
        let (left, top) = (a.loc.x as f64, a.loc.y as f64);
        let (right, bottom) = (left + a.size.w as f64, top + a.size.h as f64);
        let ahead = |b: &&Rect| {
            let (bl, bt) = (b.loc.x as f64, b.loc.y as f64);
            let (br, bb) = (bl + b.size.w as f64, bt + b.size.h as f64);
            (in_rows(b, to.y) && ((to.x >= right && bl >= right) || (to.x < left && br <= left)))
                || (in_columns(b, to.x) && ((to.y >= bottom && bt >= bottom) || (to.y < top && bb <= top)))
        };
        let next = mons
            .iter()
            .filter(ahead)
            .min_by(|b, c| distance(closest(b, to), to).total_cmp(&distance(closest(c, to), to)));
        return closest(next.unwrap_or(a), to);
    }
    match at(mons, to) {
        Some(m) => closest(&mons[m], to),
        None => to,
    }
}

/// The logical size of an output as it is set up now.
pub fn logical_size(output: &Output) -> Size<i32, Logical> {
    let mode = output.current_mode().map(|m| m.size).unwrap_or((1280, 720).into());
    let scale = output.current_scale().fractional_scale();
    output.current_transform().transform_size(mode).to_f64().to_logical(scale).to_i32_round()
}

/// Where on the screen a device points that belongs to monitor `rect`, turned by `turn`: `at` is where it points on
/// a panel of the size it is given, and the panel is turned along with the picture.
fn on_panel(rect: Rect, turn: Transform, at: impl FnOnce(Size<i32, Logical>) -> Pos) -> Pos {
    let panel = turn.invert().transform_size(rect.size);
    rect.loc.to_f64() + turn.transform_point_in(at(panel), &panel.to_f64())
}

/// The panel that is part of the machine, by the name of its connector.
fn built_in(name: &str) -> bool {
    ["eDP", "LVDS", "DSI"].iter().any(|kind| name.starts_with(kind))
}

impl Uwc {
    /// An output is gone. A program may be binding its global at this very moment, and one that is not there any more
    /// ends the program (Xwayland, with every X11 program in it): the global is withdrawn now and removed later.
    pub fn retire_global(&self, global: GlobalId) {
        self.display_handle.disable_global::<Uwc>(global.clone());
        let later = Timer::from_duration(Duration::from_secs(10));
        let removed = self.loop_handle.insert_source(later, move |_, _, state| {
            state.display_handle.remove_global::<Uwc>(global.clone());
            TimeoutAction::Drop
        });
        if let Err(e) = removed {
            tracing::warn!("output global: {e}");
        }
    }

    pub fn monitor_rects(&self) -> Vec<Rect> {
        self.monitors.iter().map(|m| Rect::new(m.origin.to_i32_round(), m.size)).collect()
    }

    /// Where an absolute device (a touchscreen, a pen, the pointer of a virtual machine) points; `at` is its place in
    /// an area of the size it is given. One device covers one monitor: the one `output` in its settings names, for a
    /// touchscreen else the built-in one, or the only one there is. Other devices go over all monitors.
    pub fn absolute(&self, device: &str, touch: bool, at: impl FnOnce(Size<i32, Logical>) -> Pos) -> Pos {
        let find = |f: &dyn Fn(&str) -> bool| self.monitors.iter().find(|m| f(&m.output.name()));
        let named = self.config.pointers.output_of(device).and_then(|name| find(&|n| n == name));
        let touched = || find(&built_in).or(self.monitors.first()).filter(|_| touch || self.monitors.len() == 1);
        match named.or_else(touched) {
            Some(m) => on_panel(Rect::new(m.origin.to_i32_round(), m.size), m.output.current_transform(), at),
            None => {
                let all = self.global_rect();
                all.loc + at(all.size.to_i32_round())
            }
        }
    }

    /// The box around all monitors.
    pub fn global_rect(&self) -> Rectangle<f64, Logical> {
        self.monitor_rects().into_iter().reduce(Rectangle::merge).unwrap_or_default().to_f64()
    }

    /// The monitor a global point is on (the closest one, for points on none).
    pub fn mon_at(&self, p: Pos) -> usize {
        at(&self.monitor_rects(), p).unwrap_or(0)
    }

    /// Which edges of the pointer's monitor are the end of the screen where the pointer is.
    pub fn outer_edges(&self) -> Outer {
        let mons = self.monitor_rects();
        match self.cur < mons.len() {
            true => outer(&mons, self.cur, self.cursor),
            false => Outer { left: true, right: true, top: true, bottom: true },
        }
    }

    /// Place the monitors and tell clients where their outputs are. The pointer stays on its monitor, at the
    /// same spot of it. Call after anything that changes the monitors, their sizes or `position`s.
    pub fn layout(&mut self) {
        let wanted: Vec<Wanted> = self
            .monitors
            .iter()
            .map(|m| {
                let name = m.output.name();
                (self.config.monitors.iter().find(|c| c.name == name).and_then(|c| c.position), m.size)
            })
            .collect();
        let local = self.cursor - self.origin_of(self.cur);
        for (m, r) in self.monitors.iter_mut().zip(place(&wanted)) {
            m.origin = r.loc.to_f64();
            if m.output.current_location() != r.loc {
                m.output.change_current_state(None, None, None, Some(r.loc));
            }
        }
        if let Some(r) = self.monitor_rects().get(self.cur) {
            self.cursor = closest(r, local + r.loc.to_f64());
        }
    }

    /// Use `output` as a monitor. One that replaces an output of the same name (a mode or scale change) takes
    /// over its views, layer surfaces and pinned windows; one that was here before gets its views back; a new
    /// one becomes another camera onto the canvas.
    pub fn add_monitor(&mut self, output: Output) {
        let (name, size) = (output.name(), logical_size(&output));
        if let Some(i) = self.monitors.iter().position(|m| m.output.name() == name) {
            let old = std::mem::replace(&mut self.monitors[i].output, output.clone());
            self.monitors[i].size = size;
            self.monitors[i].vrr = false;
            self.monitors[i].vrr_wanted = false;
            self.monitors[i].hdr = Default::default();
            Self::move_layers(&old, &output);
        } else {
            let gone = self.away.gone.iter().position(|m| m.output.name() == name);
            let mut m = match gone {
                Some(i) => self.away.gone.swap_remove(i),
                None => Monitor {
                    output: output.clone(),
                    size,
                    origin: (0.0, 0.0).into(),
                    vp: Default::default(),
                    overview: None,
                    bookmarks: [[None; 9]; TAGCOUNT],
                    target: None,
                    history: Default::default(),
                    settled_zoom: 1.0,
                    seen_zoom: 1.0,
                    powered: true,
                    vrr: false,
                    vrr_wanted: false,
                    tearing: false,
                    direct: Default::default(),
                    icc: Default::default(),
                    hdr: Default::default(),
                },
            };
            m.output = output;
            m.size = size;
            m.powered = true;
            m.vrr = false;
            m.vrr_wanted = false;
            m.hdr = Default::default();
            self.monitors.push(m);
            if self.monitors.len() == 1 {
                self.cur = 0;
                self.cursor = self.monitors[0].origin + Point::from((size.w as f64 / 2.0, size.h as f64 / 2.0));
            }
        }
        self.monitors_changed();
    }

    /// Drop the monitor named `name` (its output went away). Its views are kept in case it comes back; its layer
    /// surfaces are closed (their clients make new ones where they want them); windows pinned or fullscreen on
    /// it fall back to the first monitor, and the pointer goes to the closest one left. There may be none.
    pub fn remove_monitor(&mut self, name: &str) {
        let Some(i) = self.monitors.iter().position(|m| m.output.name() == name) else { return };
        let mut gone = self.monitors.remove(i);
        gone.settle();
        gone.overview = None;
        self.close_layers(&gone.output);
        self.gamma_forget(name);
        self.output_power_forget(name);
        self.away.gone.push(gone);
        // A coasting pan or a drag may be about the monitor that went.
        self.coast.fling = None;
        let shift = |m: &mut usize| {
            if *m == i {
                *m = 0;
            } else if *m > i {
                *m -= 1;
            }
        };
        for c in &mut self.clients {
            shift(&mut c.pin_mon);
            shift(&mut c.fs_mon);
        }
        for g in &mut self.ghosts.fading {
            shift(&mut g.pin_mon);
            shift(&mut g.fs_mon);
        }
        if self.cur == i {
            self.cur = self.mon_at(self.cursor);
            self.cursor = confine(&self.monitor_rects(), None, self.cursor);
        } else {
            shift(&mut self.cur);
        }
        self.monitors_changed();
    }

    /// After monitors came, went, or changed size or place.
    pub fn monitors_changed(&mut self) {
        self.layout();
        for m in &self.monitors {
            smithay::desktop::layer_map_for_output(&m.output).arrange();
        }
        crate::output_management::refresh(self);
        self.refit();
        self.lock_monitors_changed();
        self.refresh_pointer();
        self.damage();
    }

    /// Set an output's scale and transform where there is no real output to set up again (nested, headless).
    pub fn set_output_state(&mut self, output: &Output, scale: Option<f64>, transform: Option<Transform>) {
        output.change_current_state(None, transform, scale.map(Scale::Fractional), None);
        if let Some(m) = self.monitors.iter_mut().find(|m| m.output == *output) {
            m.size = logical_size(output);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect::new((x, y).into(), (w, h).into())
    }

    fn m(at: Option<(i32, i32)>, w: i32, h: i32) -> Wanted {
        (at, (w, h).into())
    }

    fn go(mons: &[Rect], from: usize, to: (f64, f64)) -> (f64, f64) {
        let p = confine(mons, Some(from), to.into());
        (p.x, p.y)
    }

    #[test]
    fn a_touch_turns_along_with_the_panel() {
        // A panel of 1000x600 at 100, 50, touched 200 px from its left and 150 from its top.
        let touch = |turn: Transform| {
            let size = turn.transform_size(Size::from((1000, 600)));
            let p = on_panel(Rect::new((100, 50).into(), size), turn, |panel| {
                assert_eq!((panel.w, panel.h), (1000, 600));
                (200.0, 150.0).into()
            });
            (p.x - 100.0, p.y - 50.0)
        };
        assert_eq!(touch(Transform::Normal), (200.0, 150.0));
        assert_eq!(touch(Transform::_180), (800.0, 450.0));
        // The picture is turned a quarter to the left on it: its left edge is at the bottom of the panel.
        assert_eq!(touch(Transform::_90), (450.0, 200.0));
        assert_eq!(touch(Transform::_270), (150.0, 800.0));
        assert!(built_in("eDP-1") && !built_in("DP-1") && !built_in("HDMI-A-1"));
    }

    #[test]
    fn monitors_without_a_position_go_in_a_row() {
        let row = place(&[m(None, 1000, 600), m(None, 800, 500), m(None, 640, 480)]);
        assert_eq!(row, [r(0, 0, 1000, 600), r(1000, 0, 800, 500), r(1800, 0, 640, 480)]);
        // Next to the placed ones, level with the one they touch, whatever the order.
        let mixed = place(&[m(None, 800, 600), m(Some((-500, -200)), 500, 400)]);
        assert_eq!(mixed, [r(0, -200, 800, 600), r(-500, -200, 500, 400)]);
        assert!(place(&[]).is_empty());
    }

    #[test]
    fn positions_are_kept_and_overlaps_pushed_right() {
        let stacked = place(&[m(Some((0, 600)), 1000, 600), m(Some((0, 0)), 1000, 600)]);
        assert_eq!(stacked, [r(0, 600, 1000, 600), r(0, 0, 1000, 600)]);
        // The first grew into the second, which grew into the third.
        let pushed = place(&[m(Some((0, 0)), 2000, 600), m(Some((1000, 0)), 1000, 600), m(Some((2000, 0)), 500, 500)]);
        assert_eq!(pushed, [r(0, 0, 2000, 600), r(2000, 0, 1000, 600), r(3000, 0, 500, 500)]);
        for (i, a) in pushed.iter().enumerate() {
            assert!(pushed.iter().skip(i + 1).all(|b| !a.overlaps(*b)));
        }
    }

    #[test]
    fn the_pointer_stays_on_the_screens() {
        let mons = [r(0, 0, 1000, 600), r(1000, 300, 800, 600)];
        assert_eq!(go(&mons, 0, (999.5, 400.0)), (999.5, 400.0), "smooth across the seam");
        assert_eq!(go(&mons, 0, (1000.0, 400.0)), (1000.0, 400.0));
        assert_eq!(go(&mons, 0, (1010.0, 100.0)), (999.0, 100.0), "nothing to the right up there");
        assert_eq!(go(&mons, 0, (999.5, 100.0)), (999.0, 100.0));
        assert_eq!(go(&mons, 1, (1200.0, 290.0)), (1200.0, 300.0), "nothing above");
        assert_eq!(go(&mons, 1, (5000.0, 5000.0)), (1799.0, 899.0));
        assert_eq!(go(&mons, 0, (-5.0, -5.0)), (0.0, 0.0));
        assert_eq!(go(&mons, 0, (5000.0, 400.0)), (1799.0, 400.0), "a fling goes through to the far edge");
        assert_eq!(go(&[], 0, (5.0, 5.0)), (5.0, 5.0), "no monitors, no panic");
    }

    #[test]
    fn a_gap_is_no_wall() {
        let mons = [r(0, 0, 1000, 600), r(1500, 0, 1000, 600), r(0, 900, 1000, 600)];
        assert_eq!(go(&mons, 0, (1001.0, 50.0)), (1500.0, 50.0));
        assert_eq!(go(&mons, 1, (1499.0, 50.0)), (999.0, 50.0));
        assert_eq!(go(&mons, 0, (300.0, 600.0)), (300.0, 900.0));
        assert_eq!(go(&mons, 1, (1600.0, 700.0)), (1600.0, 599.0));
        // An absolute device lands on the closest monitor.
        assert_eq!(confine(&mons, None, (1400.0, 50.0).into()), (1500.0, 50.0).into());
        assert_eq!(at(&mons, (1100.0, 50.0).into()), Some(0));
    }

    #[test]
    fn only_the_end_of_the_screen_is_an_outer_edge() {
        let mons = [r(0, 0, 1000, 600), r(1000, 300, 800, 600)];
        let o = |m, x, y| {
            let o = outer(&mons, m, (x, y).into());
            (o.left, o.right, o.top, o.bottom)
        };
        assert_eq!(o(0, 999.0, 100.0), (true, true, true, true));
        assert_eq!(o(0, 999.0, 400.0), (true, false, true, true));
        assert_eq!(o(1, 1000.0, 400.0), (false, true, true, true));
        assert_eq!(o(1, 1000.0, 800.0), (true, true, true, true));
    }
}
