//! Several windows in one frame, with a strip of tabs above it: `tab-into "left"` puts the focused window into the
//! frame on that side, `tab-out` takes it out again, `tab-next` and `tab-previous` go through them. On the strip a
//! click shows a tab, the wheel goes through them, the middle button closes one; a tab dragged along the strip changes
//! places, and off it the window comes out, to be dropped anywhere or on another strip. Moving, resizing, tiling,
//! maximizing, pinning, minimizing or sending the window that shows does it to the frame.
//!
//! The window that shows *is* the frame: it is a window as any other. The ones behind it are not `visible`, so nothing
//! draws, hits, tiles or counts them; `tabs_sync` keeps them where the frame is and as large, so that each can take
//! its place at once. Whoever wants the keyboard for one behind (Alt+Tab, a taskbar, an activation) brings it to the
//! front: `set_focus` sees to that.
//!
//! The strip lies above the border, as wide as that, and scales with the window. Layouts and maximizing leave room
//! for it. The session keeps who was with whom (session.rs).

use std::cell::RefCell;

use serde::{Deserialize, Serialize};
use smithay::{
    backend::renderer::{
        element::{
            memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
            solid::SolidColorRenderElement,
            Id, Kind,
        },
        gles::GlesRenderer,
    },
    utils::{Logical, Physical, Point, Rectangle, Size},
};

use crate::{
    client::{Client, Fx},
    deco::Paint,
    drag::{Drag, DRAG_THRESHOLD},
    focus::neighbour,
    render::UwcElement,
    stack::Pass,
    state::Uwc,
    text::{self, Style},
};

type P = Point<f64, Logical>;

/// Windows that share a frame.
#[derive(Debug, Clone, PartialEq)]
struct Stack {
    /// What it goes by in the session file and over IPC.
    number: u32,
    /// From left to right. Only one: the others have not come back since the last session.
    ids: Vec<u32>,
    shown: u32,
    /// What the ones behind were last told.
    size: Size<i32, Logical>,
}

#[derive(Default)]
pub struct Tabs {
    all: Vec<Stack>,
}

/// Where a window was among its tabs, in the session file.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SavedTab {
    pub stack: u32,
    pub at: usize,
    pub shown: bool,
}

/// What draws one tab.
pub struct Cell {
    id: Id,
    title: RefCell<Option<(Key, MemoryRenderBuffer, i32, i32)>>,
}

#[derive(PartialEq)]
struct Key {
    text: String,
    px: i32,
    color: [f32; 4],
}

impl Default for Cell {
    fn default() -> Self {
        Cell { id: Id::new(), title: RefCell::default() }
    }
}

impl Tabs {
    fn of(&self, id: u32) -> Option<&Stack> {
        self.all.iter().find(|s| s.ids.contains(&id))
    }

    fn of_mut(&mut self, id: u32) -> Option<&mut Stack> {
        self.all.iter_mut().find(|s| s.ids.contains(&id))
    }

    /// It shares a frame, and another one shows there.
    pub fn is_behind(&self, id: u32) -> bool {
        self.of(id).is_some_and(|s| s.shown != id)
    }

    /// The windows in the frame of `id`, from left to right; none if it has that to itself.
    pub fn with(&self, id: u32) -> &[u32] {
        self.of(id).map(|s| s.ids.as_slice()).filter(|ids| ids.len() > 1).unwrap_or_default()
    }

    /// Window `new` takes the place of `old`.
    pub fn rename(&mut self, old: u32, new: u32) {
        if let Some(s) = self.of_mut(old) {
            s.ids.iter_mut().filter(|x| **x == old).for_each(|x| *x = new);
            if s.shown == old {
                s.shown = new;
            }
        }
    }

    pub fn saved(&self, id: u32) -> Option<SavedTab> {
        let s = self.of(id)?;
        Some(SavedTab { stack: s.number, at: s.ids.iter().position(|x| *x == id)?, shown: s.shown == id })
    }

    /// Take it out. The one that comes to the front for it, if it showed.
    fn remove(&mut self, id: u32) -> Option<u32> {
        let n = self.all.iter().position(|s| s.ids.contains(&id))?;
        let s = &mut self.all[n];
        let at = s.ids.iter().position(|x| *x == id)?;
        s.ids.remove(at);
        let next = s.ids.get(at).or(s.ids.last()).copied().filter(|_| s.shown == id);
        s.shown = next.unwrap_or(s.shown);
        if s.ids.len() < 2 {
            self.all.remove(n);
        }
        next
    }
}

/// `n` tabs next to each other in `strip`, with a line between them.
fn cells(strip: Rectangle<i32, Physical>, n: usize) -> Vec<Rectangle<i32, Physical>> {
    let edge = |i: usize| strip.loc.x + (strip.size.w as i64 * i as i64 / n as i64) as i32;
    let one = |i: usize| {
        let (a, b) = (edge(i), edge(i + 1) - i32::from(i + 1 < n));
        Rectangle::new((a, strip.loc.y).into(), ((b - a).max(0), strip.size.h).into())
    };
    (0..n).map(one).collect()
}

/// Black or white, whichever can be read on `c`.
fn readable(c: [f32; 4]) -> [f32; 4] {
    let light = 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2] > 0.5;
    if light {
        [0.0, 0.0, 0.0, 1.0]
    } else {
        [1.0; 4]
    }
}

/// The size its program was asked for last, whether it has that already or not. (What it draws may be a bit less, as terminals do: going by that, a frame
/// would get smaller with every tab that shows.)
fn frame_size(c: &Client) -> Size<i32, Logical> {
    if c.fullscreen {
        return c.prev_size.unwrap_or(c.size());
    }
    let asked = c.toplevel().and_then(|t| t.with_pending_state(|s| s.size)).filter(|s| s.w > 0 && s.h > 0);
    asked.unwrap_or(c.size())
}

impl Uwc {
    // ---- the strip ---------------------------------------------------------------------------

    /// How high the strip above a window is, in the window's px: 0 without one.
    pub fn tab_strip(&self, c: &Client) -> f64 {
        if c.fullscreen || self.tabs.with(c.id).is_empty() {
            return 0.0;
        }
        self.deco_for(c).tab_height
    }

    /// Where that is on monitor `m`, in its screen px, and the windows of its tabs.
    fn strip_on(&self, m: usize, c: &Client) -> Option<(Rectangle<f64, Logical>, &[u32])> {
        let high = self.tab_strip(c);
        if high <= 0.0 {
            return None;
        }
        let (pl, border) = (self.place_on(m, c, &c.fx), self.deco_for(c).border_width as f64);
        let z = pl.zoom;
        let at = (pl.origin.x - border * z, pl.origin.y - (border + high) * z);
        let size = ((c.size().w as f64 + 2.0 * border) * z, high * z);
        Some((Rectangle::new(at.into(), size.into()), self.tabs.with(c.id)))
    }

    /// The window whose tab, on the strip of window `c`, is at screen point `p`.
    pub fn tab_at(&self, m: usize, c: &Client, p: P) -> Option<u32> {
        let (strip, ids) = self.strip_on(m, c)?;
        if !strip.contains(p) {
            return None;
        }
        let at = (p.x - strip.loc.x) / strip.size.w * ids.len() as f64;
        ids.get(at as usize).copied()
    }

    /// The frame whose strip is at `p` (global px), looking through window `but`.
    fn strip_under(&self, p: P, but: u32) -> Option<u32> {
        let m = self.mon_at(p);
        let p = p - self.origin_of(m);
        for c in [Pass::Over, Pass::Canvas].into_iter().flat_map(|pass| self.in_pass(m, pass)).filter(|c| c.id != but) {
            if self.tab_at(m, c, p).is_some() {
                return Some(c.id);
            }
            let pl = self.place_on(m, c, &c.fx);
            let size = (c.size().w as f64 * pl.zoom, c.size().h as f64 * pl.zoom);
            if Rectangle::new(pl.origin, size.into()).contains(p) {
                return None;
            }
        }
        None
    }

    /// The strip above window `c` on monitor `m`, topmost first. Its border has `paint`.
    pub fn strip_elements(
        &self,
        renderer: &mut GlesRenderer,
        c: &Client,
        m: usize,
        paint: &Paint,
        scale: f64,
    ) -> Vec<UwcElement> {
        let Some((strip, ids)) = self.strip_on(m, c) else { return Vec::new() };
        let strip = strip.to_physical(scale).to_i32_round::<i32>();
        let frame = match paint {
            Paint::Solid(c) => *c,
            Paint::Gradient(g, _) => g.colors[0],
        };
        let mut out = Vec::new();
        for (&id, cell) in ids.iter().zip(cells(strip, ids.len())) {
            let Some(tab) = self.client_index(id).map(|i| &self.clients[i]) else { continue };
            let deco = self.deco_for(tab);
            let mut color = match id == c.id {
                true => frame,
                false if tab.urgent => deco.urgent_color,
                false => deco.tab_color,
            };
            if id != c.id {
                color[3] *= c.fx.alpha as f32;
            }
            // A picture that must not show this window does not tell what is in it either.
            if !(self.captures.drawing && deco.hide_from_capture) {
                out.extend(tab.tab_cell.title(
                    renderer,
                    &tab.title(),
                    &tab.app_id(),
                    cell,
                    readable(color),
                    c.fx.alpha,
                ));
            }
            let id = tab.tab_cell.id.clone();
            let e = SolidColorRenderElement::new(id, cell, self.deco_commit, color, Kind::Unspecified);
            out.push(e.into());
        }
        out
    }

    // ---- who shows ---------------------------------------------------------------------------

    /// Bring window `id` to the front of its frame. The keyboard goes along if the frame has it.
    pub fn tab_show(&mut self, id: u32) {
        let Some(old) = self.tabs.of(id).map(|s| s.shown).filter(|old| *old != id) else { return };
        // What is being dragged stays where it is now; a tab goes on being dragged.
        if !matches!(self.drag.what, Some(Drag::Tab { .. } | Drag::Pan) | None) {
            self.end_drag();
        }
        let Some(o) = self.client_index(old) else { return };
        let fullscreen = self.clients[o].fullscreen;
        let size = frame_size(&self.clients[o]);
        if fullscreen {
            self.set_fullscreen(old, false);
        }
        if self.clients[o].minimized != 0 {
            self.clients[o].minimized = 0;
            if self.clients[o].pin.is_none() {
                self.clients[o].tags = self.tagset;
            }
        }
        self.tab_follow(id, old, size);
        if let Some(s) = self.tabs.of_mut(id) {
            (s.shown, s.size) = (id, size);
        }
        self.tile_replace(old, id);
        // Right above it: nothing else changes places.
        if let Some(i) = self.client_index(id) {
            let mut c = self.clients.remove(i);
            let o = self.client_index(old).unwrap_or(self.clients.len() - 1);
            c.fx = std::mem::replace(&mut self.clients[o].fx, Fx::REST);
            self.clients.insert(o + 1, c);
        }
        if self.focus == Some(old) {
            self.focus_client(Some(id));
        }
        self.tabs_changed();
    }

    /// Window `id` is where window `frame` is, in every respect, and is asked to be as large.
    fn tab_follow(&mut self, id: u32, frame: u32, size: Size<i32, Logical>) {
        let (Some(i), Some(f)) = (self.client_index(id), self.client_index(frame)) else { return };
        let f = &self.clients[f];
        let (canvas, tags, pin, pin_mon) = (f.canvas, f.tags, f.pin, f.pin_mon);
        let (scale, floating, above, maximized) = (f.scale, f.floating, f.above, f.maximized.clone());
        let c = &mut self.clients[i];
        (c.canvas, c.tags, c.pin, c.pin_mon) = (canvas, tags, pin, pin_mon);
        (c.scale, c.floating, c.above, c.anchor) = (scale, floating, above, None);
        let was = std::mem::replace(&mut c.maximized, maximized);
        let on = c.maximized.is_some();
        if on != was.is_some() {
            self.tell_maximized(i, on, Some(size), pin.unwrap_or(canvas));
        } else {
            self.resize_client(id, size.w, size.h);
        }
    }

    /// The ones behind go where their frame went. (Not in every step of a drag: that would have every program behind
    /// draw all of it again.)
    pub fn tabs_sync(&mut self) {
        if self.tabs.all.is_empty() || self.drag.what.is_some() {
            return;
        }
        for n in 0..self.tabs.all.len() {
            let Stack { ids, shown, size, .. } = self.tabs.all[n].clone();
            let Some(f) = self.client_index(shown).map(|i| &self.clients[i]).filter(|f| !f.fullscreen) else {
                continue;
            };
            let now = frame_size(f);
            let place = |c: &Client| (c.canvas, c.tags, c.pin, c.pin_mon, c.scale, c.floating, c.above);
            let maximized = |c: &Client| c.maximized.clone();
            let (at, max) = (place(f), maximized(f));
            for &id in ids.iter().filter(|id| **id != shown) {
                let Some(i) = self.client_index(id) else { continue };
                if now != size || place(&self.clients[i]) != at || maximized(&self.clients[i]) != max {
                    self.tab_follow(id, shown, now);
                }
            }
            self.tabs.all[n].size = now;
        }
    }

    /// Who is with whom changed, or who shows.
    fn tabs_changed(&mut self) {
        self.deco_commit.increment();
        self.retile_all();
        self.refresh_pointer();
        self.damage();
    }

    /// A strip came or went: a maximized frame leaves room for it, or takes that back.
    fn strip_changed(&mut self, id: u32) {
        if let Some(i) = self.client_index(id) {
            self.refill(i);
        }
        self.tabs_changed();
    }

    // ---- in and out --------------------------------------------------------------------------

    /// Window `id` goes into the frame of window `other`, and shows there.
    pub fn tab_into(&mut self, id: u32, other: u32) -> Result<(), String> {
        let (Some(i), Some(o)) = (self.client_index(id), self.client_index(other)) else {
            return Err("no such window".into());
        };
        if id == other || self.tabs.of(id).is_some_and(|s| s.ids.contains(&other)) {
            return Err("they are together already".into());
        }
        for i in [i, o] {
            let c = &self.clients[i];
            if !c.mapped || c.widget {
                return Err("only windows that are open can share a frame".into());
            }
            if self.parent_of(i).is_some() {
                return Err("a dialog belongs over its window".into());
            }
        }
        // (A dialog of the other one, or a terminal that waits for the program in its place, is not for here either.)
        if self.clients[i].swallowed_by.is_some() || self.clients[o].swallowed_by.is_some() {
            return Err("a program has the terminal's place until it closes".into());
        }
        self.tab_leave(id);
        let shown = self.tabs.of(other).map_or(other, |s| s.shown);
        for id in [id, shown] {
            if self.client_index(id).is_some_and(|i| self.clients[i].fullscreen) {
                self.set_fullscreen(id, false);
            }
        }
        if let Some(i) = self.client_index(id) {
            self.clients[i].minimized = 0;
        }
        self.tab_add(id, shown, None);
        self.tab_show(id);
        self.strip_changed(id);
        self.focus_client(Some(id));
        Ok(())
    }

    /// Into the stack of window `shown`, behind it: right after it, or where `saved` says.
    fn tab_add(&mut self, id: u32, shown: u32, saved: Option<SavedTab>) {
        let Some(f) = self.client_index(shown) else { return };
        let size = frame_size(&self.clients[f]);
        if self.tabs.of(shown).is_none() {
            let number = saved.map_or_else(|| self.free_number(), |s| s.stack);
            self.tabs.all.push(Stack { number, ids: vec![shown], shown, size });
        }
        let behind = |x: &u32| {
            let at = self.client_index(*x).and_then(|i| self.clients[i].open.tab).map(|t| t.at);
            saved.is_some_and(|s| at.is_some_and(|at| at > s.at))
        };
        let Some(s) = self.tabs.of(shown) else { return };
        let at = match saved {
            None => s.ids.iter().position(|x| *x == shown).map_or(0, |at| at + 1),
            Some(_) => s.ids.iter().position(behind).unwrap_or(s.ids.len()),
        };
        if let Some(s) = self.tabs.of_mut(shown) {
            s.ids.insert(at, id);
        }
    }

    /// A number no stack has, those of the last session that are still to come included.
    fn free_number(&self) -> u32 {
        let waiting = self.session.pool.iter().filter_map(|w| w.tab.map(|t| t.stack));
        self.tabs.all.iter().map(|s| s.number).chain(waiting).max().unwrap_or(0).saturating_add(1)
    }

    /// Window `id` opened, and was in a stack in the last session: with the ones of it that are here.
    pub fn tab_restore(&mut self, id: u32, saved: SavedTab) {
        let Some(shown) = self.tabs.all.iter().find(|s| s.number == saved.stack).map(|s| s.shown) else {
            // The first one: a stack of its own for now.
            let size = self.client_index(id).map(|i| frame_size(&self.clients[i])).unwrap_or_default();
            self.tabs.all.push(Stack { number: saved.stack, ids: vec![id], shown: id, size });
            return;
        };
        if saved.shown {
            // Its own slot in a layout is the frame's.
            self.tiling.tags.iter_mut().for_each(|t| t.state.order.retain(|x| *x != shown));
        }
        self.tab_add(id, shown, Some(saved));
        self.tab_show(id);
        self.strip_changed(id);
        // The frame may have gone elsewhere since.
        if self.focus == Some(id) && self.client_index(id).is_some_and(|i| !self.visible(&self.clients[i])) {
            let top = self.topmost(None);
            self.focus_client(top);
        }
    }

    /// Take window `id` out of its stack; another one takes the frame if it had that.
    fn tab_leave(&mut self, id: u32) {
        let Some(s) = self.tabs.of(id) else { return };
        let at = s.ids.iter().position(|x| *x == id).unwrap_or(0);
        let next = s.ids.get(at + 1).or_else(|| s.ids.get(at.checked_sub(1)?)).copied();
        if let Some(next) = next.filter(|_| s.shown == id) {
            self.tab_show(next);
        }
        let rest = self.tabs.with(id).iter().copied().find(|x| *x != id);
        self.tabs.remove(id);
        if let Some(rest) = rest {
            self.strip_changed(rest);
        }
    }

    /// `tab-out`: window `id` gets a place of its own again, near the frame it was in, or at `at` (canvas px; screen px
    /// when pinned).
    pub fn tab_out(&mut self, id: u32, at: Option<P>) -> Result<(), String> {
        if self.tabs.with(id).is_empty() {
            return Err("it has its frame to itself".into());
        }
        self.tab_show(id);
        if self.client_index(id).is_some_and(|i| self.clients[i].fullscreen) {
            self.set_fullscreen(id, false);
        }
        self.tab_leave(id);
        let Some(i) = self.client_index(id) else { return Ok(()) };
        if let Some(back) = self.clients[i].maximized.take() {
            let size = back.size.unwrap_or(self.clients[i].size());
            self.tell_maximized(i, false, Some(size), back.at);
        }
        let spot = match (at, self.clients[i].pin) {
            (Some(at), _) => at,
            (None, Some(p)) => p + P::from((40.0, 40.0)),
            (None, None) => self.new_window_spot(i).0,
        };
        let c = &mut self.clients[i];
        match &mut c.pin {
            Some(p) => *p = spot,
            None => c.canvas = spot,
        }
        self.focus_client(Some(id));
        if at.is_none() {
            self.retile_all();
            self.reveal(id);
        }
        self.tabs_changed();
        Ok(())
    }

    /// Window `id` is about to go: the next one takes its place, and the keyboard if it had that. That one then.
    pub fn tab_closing(&mut self, id: u32) -> Option<u32> {
        let had = self.focus == Some(id);
        self.tab_leave(id);
        self.focus.filter(|f| had && *f != id)
    }

    // ---- keys and the pointer ----------------------------------------------------------------

    /// `tab-into`: into the frame of the window on that side.
    pub fn tab_into_direction(&mut self, dir: crate::config::Dir) {
        let Some(i) = self.focus.and_then(|id| self.client_index(id)) else { return };
        let c = &self.clients[i];
        let others = (0..self.clients.len()).filter(|&o| {
            let c = &self.clients[o];
            o != i && self.visible(c) && !c.widget && !c.fullscreen && self.parent_of(o).is_none()
        });
        let others = others.map(|o| (self.clients[o].id, self.clients[o].rect()));
        let id = c.id;
        if let Some(other) = neighbour(c.rect(), dir, others) {
            if let Err(e) = self.tab_into(id, other) {
                self.notice_for_a_moment(e);
            }
        }
    }

    /// `tab-next` (`by` 1) and `tab-previous` (-1) in the frame of window `id`, around the ends.
    pub fn tab_step(&mut self, id: u32, by: i32) {
        let ids = self.tabs.with(id);
        let Some(at) = ids.iter().position(|x| !self.tabs.is_behind(*x)) else { return };
        let next = ids[(at as i32 + by).rem_euclid(ids.len() as i32) as usize];
        self.tab_show(next);
    }

    /// A button goes down on the tab of window `id`.
    pub fn tab_press(&mut self, id: u32, button: u32) {
        match button {
            0x110 => {
                self.focus_client(Some(id));
                self.drag.what = Some(Drag::Tab { id, start: self.cursor });
            }
            0x112 => {
                self.close_client(id);
                self.buttons.consumed = true;
            }
            _ => self.buttons.consumed = true,
        }
    }

    /// The tab of window `id` is dragged to `pos`: along the strip it changes places, off it the window comes out and
    /// is what is dragged.
    pub fn tab_drag(&mut self, id: u32, start: P, pos: P) {
        let m = self.mon_at(start);
        let p = pos - self.origin_of(m);
        let Some(i) = self.client_index(id) else { return };
        let Some((strip, ids)) = self.strip_on(m, &self.clients[i]) else { return };
        let off = |a: f64, b: f64, x: f64| (a - x).max(x - b).max(0.0);
        let far = off(strip.loc.y, strip.loc.y + strip.size.h, p.y);
        let side = off(strip.loc.x, strip.loc.x + strip.size.w, p.x);
        if far.max(side) <= 2.0 * DRAG_THRESHOLD {
            let to =
                ((p.x - strip.loc.x) / strip.size.w * ids.len() as f64).clamp(0.0, ids.len() as f64 - 1.0) as usize;
            if (pos.x - start.x).abs() >= DRAG_THRESHOLD && ids[to] != id {
                if let Some(s) = self.tabs.of_mut(id) {
                    s.ids.retain(|x| *x != id);
                    s.ids.insert(to, id);
                }
                self.deco_commit.increment();
                self.damage();
            }
            return;
        }
        // Under the pointer, held at the middle of its top.
        let m = self.mon_at(pos);
        let c = &self.clients[i];
        let size = c.maximized.as_ref().and_then(|b| b.size).unwrap_or(frame_size(c));
        let half = size.w as f64 * c.scale / 2.0;
        let p = pos - self.origin_of(m);
        let p = if c.pin.is_some() { p } else { self.viewport_of(m).screen_to_canvas((p.x, p.y)).into() };
        let at = P::from((p.x - half, p.y - 10.0));
        self.drag.what = None;
        let _ = self.tab_out(id, Some(at));
        self.cur = m;
        if let Some(i) = self.client_index(id) {
            self.clients[i].pin_mon = m;
            self.begin_move(i);
        }
    }

    /// The mouse let go of window `id`, which it was moving. On a strip: it goes in there.
    pub fn tab_drop(&mut self, id: u32) -> bool {
        let Some(other) = self.strip_under(self.drag_at(), id) else { return false };
        self.tab_into(id, other).is_ok()
    }
}

impl Cell {
    fn title(
        &self,
        renderer: &mut GlesRenderer,
        title: &str,
        app_id: &str,
        cell: Rectangle<i32, Physical>,
        color: [f32; 4],
        alpha: f64,
    ) -> Option<UwcElement> {
        // A letter is 7 high, with some room above and below it.
        let px = cell.size.h / 11;
        let columns = cell.size.w / (6 * px.max(1)) - 1;
        if px < 1 || columns < 2 {
            return None;
        }
        // (Zoomed in a lot nobody needs all of a long title, and no video card a picture that wide.)
        let text = crate::titles::name(title, app_id, columns.min(120) as usize);
        let key = Key { text, px, color };
        if key.text.is_empty() {
            return None;
        }
        let mut last = self.title.borrow_mut();
        if last.as_ref().is_none_or(|l| l.0 != key) {
            let style = Style { px, pad: 0, leading: 0, frame: 0, bg: [0.0; 4], border: [0.0; 4] };
            let (buffer, w, h) = text::buffer(&[vec![(key.text.clone(), color)]], &style);
            *last = Some((key, buffer, w, h));
        }
        let (_, buffer, w, h) = last.as_ref()?;
        let at = cell.loc + Point::from(((cell.size.w - w) / 2, (cell.size.h - h) / 2));
        let e = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            at.to_f64(),
            buffer,
            Some(alpha as f32),
            None,
            None,
            Kind::Unspecified,
        );
        e.ok().map(UwcElement::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_fill_the_strip() {
        let strip = Rectangle::new((10, 5).into(), (100, 20).into());
        let all: Vec<_> = cells(strip, 3).iter().map(|c| (c.loc.x, c.size.w)).collect();
        assert_eq!(all, [(10, 32), (43, 32), (76, 34)], "a line between them, none at the end");
        assert_eq!(cells(strip, 1), [strip]);
        assert_eq!((readable([0.9, 0.9, 0.8, 1.0])[0], readable([0.0, 0.3, 0.5, 1.0])[0]), (0.0, 1.0));
    }

    #[test]
    fn the_next_one_shows_when_one_goes() {
        let stack = Stack { number: 4, ids: vec![1, 2, 3], shown: 2, size: Size::default() };
        let mut t = Tabs { all: vec![stack] };
        assert_eq!((t.is_behind(1), t.is_behind(2), t.is_behind(9), t.with(3)), (true, false, false, &[1, 2, 3][..]));
        assert_eq!(t.saved(3), Some(SavedTab { stack: 4, at: 2, shown: false }));
        t.rename(2, 7);
        assert_eq!((t.remove(1), t.with(7)), (None, &[7, 3][..]), "it did not show");
        assert_eq!((t.remove(7), t.with(3)), (Some(3), &[][..]), "alone it is a window as any other");
        assert!(t.all.is_empty());
    }
}
