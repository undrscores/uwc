//! Tiling on a canvas where everything floats. A *region* can have a layout, and its ordinary
//! windows are then kept in the slots `layout.rs` works out for it:
//!
//! - a tag (`tile "master-stack"`): the region is the *tile area*, a rect of canvas px taken from
//!   the view when the layout was turned on (so panning never moves or resizes anything; run `tile`
//!   again to re-anchor to where you are);
//!
//! Windows are re-placed when one maps, closes, is minimized, pinned, floated or sent to another
//! tag, and when the layout or its options change. `tile-once`
//! arranges the windows one time and leaves it at that.
//!
//! Tiled: mapped, not pinned, not fullscreen or maximized, not minimized, not a dialog (it has a parent), not a
//! fixed-size window (its minimum and maximum size are the same), not floating. A window is
//! floating when a rule says `open { float }`, `toggle-float` (or IPC `float ID`) says so, or it was
//! moved or resized over IPC. The keys that move a tile swap it with its neighbour on that side, and those that resize
//! it move the main split. With the mouse a tile is *lifted*: let go over another
//! tile of its region and the two swap places; inside its own region and it goes back; anywhere else
//! it floats. Resizing a tile with the mouse moves the main
//! split (the ratio) with the pointer's horizontal travel.
//!
//! The row layout is an endless strip: each window has its own share of the width, a new one opens right of the one
//! used last, and the view moves along with the keyboard focus. There the keys that move a window step it along the
//! row, and the ones that resize it change its share.
//!
//! Windows keep an order per region (the order they opened in, until swapped), so focusing and
//! raising never shuffles a layout. A window that will not get as small as its slot (a minimum size
//! it announces, or one it shows by drawing bigger than it was told) gets the room it needs and the
//! others share the rest.
//!
//! The session keeps each tag's layout, split, tile area and window order, and which windows were floated:
//! a restart brings the layout back and windows return to their places in it as their apps open.

use std::collections::BTreeMap;

use smithay::utils::{Logical, Point, Rectangle, Size};

use crate::{
    canvas::{lowest_tag, Area, Viewport, TAGCOUNT},
    client::Shell,
    config::Dir,
    drag::Drag,
    focus::neighbour,
    layout::{self, Layout},
    state::Uwc,
};

/// Something that has a layout: a tag's tile area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Region {
    Tag(usize),
}

/// What a region is doing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TileState {
    /// None = nothing is tiled here.
    pub layout: Option<Layout>,
    /// Set by `tile-ratio` / `tile-masters` / resizing a tile; None follows the options.
    pub ratio: Option<f64>,
    pub masters: Option<usize>,
    /// The windows in layout order, first = master. Windows not listed go after, in the order they
    /// opened. After a restart it also has stand-ins for windows that are not back yet (session.rs).
    pub order: Vec<u32>,
    /// The row layout: the share of the width of the windows that do not have the usual one (`tile-row-width`).
    pub widths: BTreeMap<u32, f64>,
}

impl TileState {
    /// Window `new` takes the place of `old`.
    pub fn rename(&mut self, old: u32, new: u32) {
        if self.order.contains(&old) {
            self.order.retain(|&x| x != new);
            self.order.iter_mut().filter(|x| **x == old).for_each(|x| *x = new);
        }
        if let Some(w) = self.widths.remove(&old) {
            self.widths.insert(new, w);
        }
    }
}

/// A tag's tiling: the state and the canvas rect it works in.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct TagTiling {
    pub state: TileState,
    /// Canvas px.
    pub area: Rectangle<i32, Logical>,
    /// What `area` is the room of, to follow a bar that comes or goes; None = not known (session restore).
    fit: Option<Fit>,
    /// The layout the config has for this tag had its turn.
    pub begun: bool,
}

/// A monitor, its view, and what its bars left free of it.
#[derive(Debug, Clone, PartialEq)]
struct Fit {
    output: String,
    view: Viewport,
    room: Area,
}

impl Fit {
    /// The canvas rect that is.
    fn area(&self) -> Rectangle<i32, Logical> {
        let (ax, ay, aw, ah) = self.room;
        let (x, y) = self.view.screen_to_canvas((ax, ay));
        let z = self.view.zoom.max(1e-6);
        Rectangle::new(
            (x.round() as i32, y.round() as i32).into(),
            (((aw / z).round() as i32).max(1), ((ah / z).round() as i32).max(1)).into(),
        )
    }
}

pub struct Tiling {
    pub tags: [TagTiling; TAGCOUNT],
}

impl Default for Tiling {
    fn default() -> Self {
        Tiling { tags: std::array::from_fn(|_| TagTiling::default()) }
    }
}

/// Whether windows glide to their slots (`move-ms`) or jump there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glide {
    Ease,
    /// Dragging and resizing: the windows must keep up with the pointer.
    Instant,
    /// A window that just opened goes straight to its slot; the others glide.
    InstantFor(u32),
}

pub const MIN_RATIO: f64 = 0.1;
pub const MAX_RATIO: f64 = 0.9;
pub const MAX_MASTERS: usize = 16;

/// A window's smallest and largest size as it announced them (0 = none), in its own px.
pub type Limits = ((i32, i32), (i32, i32));

fn contains(r: Rectangle<f64, Logical>, p: Point<f64, Logical>) -> bool {
    p.x >= r.loc.x && p.x < r.loc.x + r.size.w && p.y >= r.loc.y && p.y < r.loc.y + r.size.h
}

impl Uwc {
    // ---- who is where ------------------------------------------------------------------------

    pub fn tile_state(&self, r: Region) -> Option<&TileState> {
        match r {
            Region::Tag(t) => self.tiling.tags.get(t).map(|t| &t.state),
        }
    }

    fn tile_state_mut(&mut self, r: Region) -> Option<&mut TileState> {
        match r {
            Region::Tag(t) => self.tiling.tags.get_mut(t).map(|t| &mut t.state),
        }
    }

    /// The canvas rect a region lays out in.
    pub fn tile_area(&self, r: Region) -> Option<Rectangle<i32, Logical>> {
        match r {
            Region::Tag(t) => self.tiling.tags.get(t).map(|t| t.area),
        }
    }

    /// The options a region's layout is worked out with.
    pub fn tile_opts(&self, r: Region) -> layout::Opts {
        let st = self.tile_state(r);
        layout::Opts {
            outer: self.config.tile_gap,
            inner: self.config.tile_inner_gap,
            ratio: st.and_then(|s| s.ratio).unwrap_or(self.config.tile_ratio),
            masters: st.and_then(|s| s.masters).unwrap_or(self.config.tile_masters as usize),
        }
    }

    /// The region whose layout places client `i`, if it is tiled.
    pub fn tile_region(&self, i: usize) -> Option<Region> {
        let c = &self.clients[i];
        if !c.mapped
            || c.widget
            || c.floating
            || c.minimized != 0
            || c.pin.is_some()
            || c.fullscreen
            || c.maximized.is_some()
            || self.tabs.is_behind(c.id)
        {
            return None;
        }
        // A window with one fixed size cannot be laid out.
        if c.fixed_size() {
            return None;
        }
        // A dialog goes over its parent, not into the layout.
        if self.parent_of(i).is_some() {
            return None;
        }
        (0..TAGCOUNT).find(|&t| c.tags & (1 << t) != 0 && self.tiling.tags[t].state.layout.is_some()).map(Region::Tag)
    }

    /// The region of the focused window if it is tiled, else the tag in use: what `tile-ratio` and
    /// `tile-masters` change.
    pub fn tile_focus_region(&self) -> Region {
        self.focus
            .and_then(|id| self.client_index(id))
            .and_then(|i| self.tile_region(i))
            .unwrap_or(Region::Tag(self.tile_target()))
    }

    /// The tag the tile actions work on: the one in use.
    pub fn tile_target(&self) -> usize {
        lowest_tag(self.tagset())
    }

    /// Whether any region has a layout (so there is something to keep in place).
    fn any_tiling(&self) -> bool {
        self.tiling.tags.iter().any(|t| t.state.layout.is_some())
    }

    /// The part of tag `t` the current monitor shows, or would show, minus its bars.
    fn fit_of_tag(&self, t: usize) -> Option<Fit> {
        let m = self.monitors.get(self.cur)?;
        let tagset = if t == self.tile_target() { self.tagset() } else { 1 << t };
        let (output, view) = (m.output.name(), m.target_viewport(tagset));
        Some(Fit { output, view, room: self.work_area_of(self.cur) })
    }

    /// A bar came or went, or a monitor changed: what fills the room fills the room there is now.
    pub fn refit(&mut self) {
        self.refit_maximized();
        for t in 0..TAGCOUNT {
            let tiling = &self.tiling.tags[t];
            let Some(mut fit) = tiling.fit.clone().filter(|_| tiling.state.layout.is_some()) else { continue };
            let Some(m) = self.monitors.iter().position(|m| m.output.name() == fit.output) else { continue };
            let room = self.work_area_of(m);
            if room != fit.room {
                fit.room = room;
                let tiling = &mut self.tiling.tags[t];
                (tiling.area, tiling.fit) = (fit.area(), Some(fit));
                self.retile(Region::Tag(t), Glide::Ease);
                self.tiling_changed();
            }
        }
    }

    // ---- placing -----------------------------------------------------------------------------

    /// Put every tiled window of `region` in its slot.
    pub fn retile(&mut self, region: Region, glide: Glide) {
        let Some(layout) = self.tile_state(region).and_then(|s| s.layout) else { return };
        let Some(area) = self.tile_area(region) else { return };
        // The windows, in layout order: the remembered order first, then newcomers by id.
        let mut ids: Vec<u32> = (0..self.clients.len())
            .filter(|&i| self.tile_region(i) == Some(region))
            .map(|i| self.clients[i].id)
            .collect();
        ids.sort_unstable();
        // The remembered order keeps a window's place while it is floating or minimized for a while
        // and drops the ones that are gone; newcomers go last, in the order they opened.
        let known = self.tile_state(region).map(|s| s.order.clone()).unwrap_or_default();
        let expected = |id| self.client_index(id).is_some() || self.session.pool.iter().any(|w| w.stand_in == id);
        let mut stored: Vec<u32> = known.into_iter().filter(|&id| expected(id)).collect();
        let newcomers: Vec<u32> = ids.iter().copied().filter(|id| !stored.contains(id)).collect();
        let mut at = stored.len();
        if layout == Layout::Row {
            // Right of where you are.
            let used = |id: u32| self.client_index(id).map_or(0, |i| self.clients[i].used);
            let last = (0..stored.len()).filter(|&i| ids.contains(&stored[i])).max_by_key(|&i| used(stored[i]));
            at = last.map_or(at, |i| i + 1);
        }
        stored.splice(at..at, newcomers);
        let ordered: Vec<u32> = stored.iter().copied().filter(|id| ids.contains(id)).collect();
        let shares: Vec<f64> = ordered.iter().map(|&id| self.tile_share(region, id)).collect();
        if let Some(s) = self.tile_state_mut(region) {
            s.widths.retain(|id, _| stored.contains(id));
            s.order = stored;
        }
        // What each window needs at least, in canvas px.
        let mins: Vec<layout::Min> = ordered
            .iter()
            .map(|&id| {
                let c = &self.clients[self.client_index(id).unwrap()];
                let s = c.scale.max(0.01);
                let px = |n: i32| (n as f64 * s).ceil() as i32;
                let strip = self.tab_strip(c).ceil() as i32;
                (px(c.limits.0 .0.max(c.tile_min.0)), px(c.limits.0 .1.max(c.tile_min.1) + strip))
            })
            .collect();
        let opts = self.tile_opts(region);
        let slots = match layout {
            Layout::Row => layout::row(area, &shares, opts, &mins),
            _ => layout::arrange(layout, area, ordered.len(), opts, &mins),
        };
        // The window being carried by the mouse keeps its slot but is not put into it.
        let lifted = match self.drag.what {
            Some(Drag::Move { id, .. }) => Some(id),
            _ => None,
        };
        for (id, slot) in ordered.into_iter().zip(slots) {
            if lifted == Some(id) {
                continue;
            }
            let Some(i) = self.client_index(id) else { continue };
            // The slot is the window's footprint, which is its size times its own scale.
            let s = self.clients[i].scale.max(0.01);
            // Its tabs lie at the top of it.
            let strip = self.tab_strip(&self.clients[i]);
            let want = Size::from((
                (((slot.size.w as f64) / s).round() as i32).max(50),
                (((slot.size.h as f64) / s - strip).round() as i32).max(30),
            ));
            self.clients[i].tile_want = Some((want.w, want.h));
            if self.clients[i].size() != want {
                self.resize_client(id, want.w, want.h);
            }
            let at = (slot.loc.x as f64, slot.loc.y as f64 + (strip * s).round());
            if (self.clients[i].canvas.x, self.clients[i].canvas.y) != at {
                let eased = match glide {
                    Glide::Ease => true,
                    Glide::Instant => false,
                    Glide::InstantFor(only) => only != id,
                };
                if eased {
                    self.move_client_eased(id, at.0, at.1);
                } else {
                    self.move_client(id, at.0, at.1);
                }
            }
        }
    }

    /// Re-place the windows of every region that has a layout; cheap when none has. Called wherever
    /// a window comes, goes or changes in a way that decides whether it is tiled.
    pub fn retile_all_with(&mut self, glide: Glide) {
        if !self.any_tiling() {
            return;
        }
        for t in 0..TAGCOUNT {
            self.retile(Region::Tag(t), glide);
        }
    }

    pub fn retile_all(&mut self) {
        self.retile_all_with(Glide::Ease);
    }

    // ---- turning layouts on and off ----------------------------------------------------------

    /// Tags that get their first window now start with the layout the config has for them.
    pub fn tile_begin(&mut self, tags: u32) {
        for t in (0..TAGCOUNT).filter(|t| tags & (1 << t) != 0) {
            if !std::mem::replace(&mut self.tiling.tags[t].begun, true) && self.tiling.tags[t].state.layout.is_none() {
                self.tile_tag(t, self.config.tag_looks[t].layout);
            }
        }
    }

    /// The config was read again; `before` is what its tags were like. A layout that is new there starts now.
    pub fn tile_begin_again(&mut self, before: &[crate::config::TagLook]) {
        for (t, old) in before.iter().enumerate().take(TAGCOUNT) {
            let new = self.config.tag_looks[t].layout;
            if new != old.layout {
                self.tiling.tags[t].begun = false;
                if self.clients.iter().any(|c| c.mapped && c.pin.is_none() && c.tags & (1 << t) != 0) {
                    self.tiling.tags[t].begun = true;
                    self.tile_tag(t, new);
                }
            }
        }
    }

    /// Turn a layout on for a tag (or off), over what the current monitor shows of it now.
    fn tile_tag(&mut self, tag: usize, layout: Option<Layout>) {
        let fit = self.fit_of_tag(tag).filter(|_| layout.is_some());
        let t = &mut self.tiling.tags[tag];
        t.state.layout = layout;
        match layout {
            Some(_) => t.area = fit.as_ref().map(Fit::area).unwrap_or_default(),
            None => t.state = TileState::default(),
        }
        t.fit = fit;
        self.tiling_changed();
    }

    /// The same for the tag in use.
    pub fn tile_set(&mut self, layout: Option<Layout>) {
        let tag = self.tile_target();
        self.tile_tag(tag, layout);
        self.retile(Region::Tag(tag), Glide::Ease);
        if let (Some(Layout::Row), Some(id)) = (layout, self.focus) {
            self.reveal(id);
        }
        self.tiling_changed();
    }

    /// Arrange the tag in use once and stay out of its way afterwards.
    pub fn tile_once(&mut self, layout: Layout) {
        let tag = self.tile_target();
        self.tile_tag(tag, Some(layout));
        self.retile(Region::Tag(tag), Glide::Ease);
        self.tiling.tags[tag] = TagTiling { begun: true, ..TagTiling::default() };
        self.tiling_changed();
    }

    /// The next one of `these` layouts (None = off), or of all and off.
    pub fn tile_cycle(&mut self, these: &[Option<Layout>]) {
        let all: Vec<Option<Layout>> = Layout::ALL.iter().copied().map(Some).chain([None]).collect();
        let these = if these.is_empty() { &all[..] } else { these };
        let now = self.tiling.tags[self.tile_target()].state.layout;
        let at = these.iter().position(|l| *l == now).map_or(0, |i| (i + 1) % these.len());
        self.tile_set(these[at]);
    }

    pub fn tile_ratio(&mut self, delta: f64) {
        if let Some((r, id)) = self.focused_in_row() {
            return self.tile_set_share(r, id, self.tile_share(r, id) + delta, Glide::Ease);
        }
        let r = self.tile_focus_region();
        let now = self.tile_opts(r).ratio;
        self.tile_region_set_ratio(r, now + delta, Glide::Ease);
    }

    pub fn tile_set_ratio(&mut self, ratio: f64) {
        if let Some((r, id)) = self.focused_in_row() {
            return self.tile_set_share(r, id, ratio, Glide::Ease);
        }
        let r = self.tile_focus_region();
        self.tile_region_set_ratio(r, ratio, Glide::Ease);
    }

    pub fn tile_region_set_ratio(&mut self, r: Region, ratio: f64, glide: Glide) {
        if let Some(s) = self.tile_state_mut(r) {
            s.ratio = Some(ratio.clamp(MIN_RATIO, MAX_RATIO));
        }
        self.retile(r, glide);
        self.tiling_changed();
    }

    pub fn tile_masters(&mut self, delta: i32) {
        let r = self.tile_focus_region();
        let now = self.tile_opts(r).masters as i32;
        self.tile_region_set_masters(r, (now + delta).max(1) as usize);
    }

    pub fn tile_set_masters(&mut self, n: usize) {
        let r = self.tile_focus_region();
        self.tile_region_set_masters(r, n);
    }

    fn tile_region_set_masters(&mut self, r: Region, n: usize) {
        if let Some(s) = self.tile_state_mut(r) {
            s.masters = Some(n.clamp(1, MAX_MASTERS));
        }
        self.retile(r, Glide::Ease);
        self.tiling_changed();
    }

    // ---- the row layout ----------------------------------------------------------------------

    /// The region whose row window `id` is in, if any.
    pub fn row_of(&self, id: u32) -> Option<Region> {
        let r = self.tile_region(self.client_index(id)?)?;
        (self.tile_state(r)?.layout == Some(Layout::Row)).then_some(r)
    }

    fn focused_in_row(&self) -> Option<(Region, u32)> {
        let id = self.focus?;
        Some((self.row_of(id)?, id))
    }

    /// The share of the width a window has in a row.
    fn tile_share(&self, r: Region, id: u32) -> f64 {
        self.tile_state(r).and_then(|s| s.widths.get(&id).copied()).unwrap_or(self.config.tile_row_width)
    }

    fn tile_set_share(&mut self, r: Region, id: u32, share: f64, glide: Glide) {
        if let Some(s) = self.tile_state_mut(r) {
            s.widths.insert(id, share.clamp(MIN_RATIO, 1.0));
        }
        self.retile(r, glide);
        if glide == Glide::Ease {
            self.reveal(id);
        }
        self.tiling_changed();
    }

    /// The windows that are in a region's layout now, in order. (`order` also has ones that floated away or have not
    /// come back yet.)
    fn row(&self, r: Region) -> Vec<u32> {
        let here = |x: &u32| self.client_index(*x).is_some_and(|i| self.tile_region(i) == Some(r));
        self.tile_state(r).map(|s| s.order.iter().copied().filter(here).collect()).unwrap_or_default()
    }

    /// The window next to one in a row: the one that takes its place when it goes, or the one before it.
    pub fn row_neighbour(&self, id: u32) -> Option<u32> {
        let row = self.row(self.row_of(id)?);
        let at = row.iter().position(|&x| x == id)?;
        row.get(at + 1).or_else(|| row.get(at.checked_sub(1)?)).copied()
    }

    /// `focus-direction` where every window is in the same place: the one before or after it in the layout.
    pub fn monocle_step(&self, id: u32, dir: Dir) -> Option<u32> {
        let r = self.tile_region(self.client_index(id)?)?;
        if self.tile_state(r)?.layout != Some(Layout::Monocle) {
            return None;
        }
        let row = self.row(r);
        let at = row.iter().position(|&x| x == id)?;
        let next = if matches!(dir, Dir::Left | Dir::Up) { at.checked_sub(1) } else { Some(at + 1) };
        row.get(next?).copied()
    }

    /// The tile next to tile `id` on that side.
    fn tile_beside(&self, id: u32, dir: Dir) -> Option<u32> {
        let i = self.client_index(id)?;
        let region = self.tile_region(i)?;
        let row = self.row(region);
        if matches!(self.tile_state(region)?.layout, Some(Layout::Row | Layout::Monocle)) {
            let at = row.iter().position(|&x| x == id)?;
            let by = match dir {
                Dir::Left => -1,
                Dir::Right => 1,
                // One after the other: there is nothing above or below.
                _ => return None,
            };
            return row.get(at.checked_add_signed(by)?).copied();
        }
        let others =
            row.iter().filter(|&&x| x != id).filter_map(|&x| Some((x, self.clients[self.client_index(x)?].rect())));
        neighbour(self.clients[i].rect(), dir, others)
    }

    /// Two windows of a layout change places, or one moves to the front of it.
    fn tile_reorder(&mut self, region: Region, id: u32, other: Option<u32>) {
        if let Some(s) = self.tile_state_mut(region) {
            let at = |x: u32| s.order.iter().position(|&o| o == x);
            match (at(id), other.and_then(at)) {
                (Some(a), Some(b)) => s.order.swap(a, b),
                (Some(a), None) => s.order[..=a].rotate_right(1),
                _ => {}
            }
        }
        self.retile(region, Glide::Ease);
        self.tiling_changed();
    }

    /// `move-window` for a tile: it changes places with the one on that side, if there is one. False if it is not in a
    /// layout.
    pub fn tile_step(&mut self, id: u32, dir: Dir) -> bool {
        let Some(region) = self.client_index(id).and_then(|i| self.tile_region(i)) else { return false };
        if let Some(other) = self.tile_beside(id, dir) {
            self.tile_reorder(region, id, Some(other));
            self.reveal(id);
        }
        true
    }

    /// `tile-promote`: the focused tile becomes the first of its layout (the master); if it is that, the next one does.
    pub fn tile_promote(&mut self) {
        let Some(id) = self.focus else { return };
        let Some(region) = self.client_index(id).and_then(|i| self.tile_region(i)) else { return };
        let row = self.row(region);
        let id = if row.first() == Some(&id) { row.get(1).copied() } else { Some(id) };
        if let Some(id) = id {
            self.tile_reorder(region, id, None);
            self.focus_and_reveal(id);
        }
    }

    /// `resize-window` for a tile: wider or narrower by `by` canvas px. In a row it alone, else with all on its side of
    /// the main split. False if it is not in a layout.
    pub fn tile_widen(&mut self, id: u32, by: f64) -> bool {
        let Some(i) = self.client_index(id) else { return false };
        let Some(region) = self.tile_region(i) else { return false };
        if by == 0.0 {
            return true;
        }
        match self.tile_state(region).and_then(|s| s.layout) {
            Some(Layout::Row) => {
                let share = self.tile_share(region, id) + by / self.row_width(region);
                self.tile_set_share(region, id, share, Glide::Ease);
            }
            Some(Layout::MasterStack | Layout::Dwindle | Layout::Spiral) => {
                let Some(area) = self.tile_area(region) else { return true };
                let o = self.tile_opts(region);
                let left = self.clients[i].rect().loc.x < (area.loc.x + o.outer) as f64 + 1.0;
                let space = (area.size.w - 2 * o.outer - o.inner).max(1) as f64;
                let by = if left { by } else { -by } / space;
                self.tile_region_set_ratio(region, o.ratio + by, Glide::Ease);
            }
            // All as wide as each other.
            _ => {}
        }
        true
    }

    /// The canvas px that a share of 1 is.
    fn row_width(&self, r: Region) -> f64 {
        let o = self.tile_opts(r);
        let w = self.tile_area(r).map_or(0, |a| a.size.w) - 2 * o.outer + o.inner;
        w.max(1) as f64
    }

    /// Bring a window of a row into view: along the row, just as far as it takes, at the height of the row.
    pub fn row_reveal(&mut self, id: u32) {
        let (Some(region), Some(i)) = (self.row_of(id), self.client_index(id)) else { return };
        let Some(area) = self.tile_area(region) else { return };
        let c = &self.clients[i];
        let m = self.mon_of(c);
        // It may not have drawn itself at the size of its slot yet.
        let w = c.tile_want.map_or(c.size().w, |w| w.0) as f64 * c.scale;
        let (x, outer) = (c.canvas.x, self.config.tile_gap as f64);
        let (ax, ay, aw, ah) = self.work_area_of(m);
        let vp = self.target_viewport_of(m);
        let (left, top) = vp.screen_to_canvas((ax, ay));
        let (shown_w, shown_h) = (aw / vp.zoom, ah / vp.zoom);
        let dx = if x - outer < left || w + 2.0 * outer > shown_w {
            x - outer - left
        } else {
            (x + w + outer - (left + shown_w)).max(0.0)
        };
        let (y, h) = (area.loc.y as f64, area.size.h as f64);
        // (A pixel over is rounding, not something to move for.)
        let dy = if y < top - 1.0 || y + h > top + shown_h + 1.0 { y - top } else { 0.0 };
        if dx != 0.0 || dy != 0.0 {
            self.with_viewport_eased_on(m, |v, _| (v.x, v.y) = (vp.x + dx, vp.y + dy));
        }
    }

    // ---- floating, dragging ------------------------------------------------------------------

    /// Keep a window out of (or put it back into) the layouts.
    pub fn set_floating(&mut self, id: u32, on: bool) {
        let Some(i) = self.client_index(id) else { return };
        if self.clients[i].floating == on {
            return;
        }
        self.clients[i].floating = on;
        self.retile_all();
        self.tiling_changed();
    }

    /// A window moved or resized with the keys or IPC leaves its layout, so the layout does not
    /// fight it and the others close up around the gap.
    pub fn release_from_tiling(&mut self, id: u32) {
        self.forget_maximized(id);
        if self.client_index(id).is_some_and(|i| self.tile_region(i).is_some()) {
            self.set_floating(id, true);
        }
    }

    /// The canvas point under the pointer or finger that drags, on the monitor it is on.
    pub fn drag_on_canvas(&self) -> Point<f64, Logical> {
        let at = self.drag_at();
        let m = self.mon_at(at);
        let local = at - self.origin_of(m);
        self.viewport_of(m).screen_to_canvas((local.x, local.y)).into()
    }

    /// Window `new` takes the slot of `old` in every layout that has it.
    pub fn tile_replace(&mut self, old: u32, new: u32) {
        self.tiling.tags.iter_mut().for_each(|t| t.state.rename(old, new));
    }

    /// The mouse let go of a window it was moving. A tile was lifted out of its slot: it goes where
    /// it was dropped (see the module docs).
    pub fn tile_drop(&mut self, id: u32) {
        let Some(i) = self.client_index(id) else { return };
        let Some(region) = self.tile_region(i) else { return };
        let p = self.drag_on_canvas();
        if self.tile_state(region).and_then(|s| s.layout) == Some(Layout::Row) {
            return self.row_drop(region, id, p);
        }
        // Over another tile of the same region: swap places.
        let other = (0..self.clients.len())
            .filter(|&j| j != i && self.tile_region(j) == Some(region))
            .find(|&j| contains(self.clients[j].rect(), p))
            .map(|j| self.clients[j].id);
        if other.is_some() {
            return self.tile_reorder(region, id, other);
        }
        // Inside its own region: back into the slot. Anywhere else: floating where it was dropped.
        let own = self.tile_area(region).is_some_and(|a| {
            contains(
                Rectangle::new((a.loc.x as f64, a.loc.y as f64).into(), (a.size.w as f64, a.size.h as f64).into()),
                p,
            )
        });
        if own {
            self.retile(region, Glide::Ease);
            self.tiling_changed();
        } else {
            self.set_floating(id, true);
        }
    }

    /// Let go at `p` over a row: between the windows there. Above or below it the window floats.
    fn row_drop(&mut self, region: Region, id: u32, p: Point<f64, Logical>) {
        let Some(area) = self.tile_area(region) else { return };
        if p.y < area.loc.y as f64 || p.y >= (area.loc.y + area.size.h) as f64 {
            return self.set_floating(id, true);
        }
        let mut order = self.tile_state(region).map(|s| s.order.clone()).unwrap_or_default();
        order.retain(|&x| x != id);
        let middle = |x: u32| {
            let i = self.client_index(x).filter(|&i| self.tile_region(i) == Some(region))?;
            let r = self.clients[i].rect();
            Some(r.loc.x + r.size.w / 2.0)
        };
        let at = order.iter().position(|&x| middle(x).is_some_and(|m| p.x < m)).unwrap_or(order.len());
        order.insert(at, id);
        if let Some(s) = self.tile_state_mut(region) {
            s.order = order;
        }
        self.retile(region, Glide::Ease);
        self.tiling_changed();
    }

    /// Resizing a tile with the mouse: the pointer's horizontal travel (canvas px) moves the main
    /// split. Columns have no split to move (nor is there one in monocle), so the window is floated instead. Returns
    /// whether the resize became a tile resize (and its starting ratio).
    pub fn tile_begin_resize(&mut self, id: u32) -> Option<(Region, f64)> {
        let i = self.client_index(id)?;
        let region = self.tile_region(i)?;
        if matches!(self.tile_state(region)?.layout, Some(Layout::Columns | Layout::Monocle)) {
            self.set_floating(id, true);
            return None;
        }
        if self.row_of(id).is_some() {
            return Some((region, self.tile_share(region, id)));
        }
        Some((region, self.tile_opts(region).ratio))
    }

    /// The ratio that follows a drag of `dx` canvas px from `ratio0`, by window `id`.
    pub fn tile_resize_to(&mut self, region: Region, id: u32, ratio0: f64, dx: f64) {
        if self.row_of(id) == Some(region) {
            return self.tile_set_share(region, id, ratio0 + dx / self.row_width(region), Glide::Instant);
        }
        let Some(area) = self.tile_area(region) else { return };
        let o = self.tile_opts(region);
        let space = (area.size.w - 2 * o.outer - o.inner).max(1) as f64;
        self.tile_region_set_ratio(region, ratio0 + dx / space, Glide::Instant);
    }

    // ---- what clients tell us ----------------------------------------------------------------

    /// A client committed: its size limits may have changed, or it may be drawing bigger than the
    /// slot it was told (it cannot be that small), and then the layout gives it the room.
    pub fn note_tile_hints(&mut self, i: usize) {
        let Shell::Wayland(w) = &self.clients[i].shell else { return };
        let Some(t) = w.toplevel() else { return };
        let limits: Limits = smithay::wayland::compositor::with_states(t.wl_surface(), |s| {
            let mut g = s.cached_state.get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
            let c = g.current();
            ((c.min_size.w.max(0), c.min_size.h.max(0)), (c.max_size.w.max(0), c.max_size.h.max(0)))
        });
        let acked = t.current_state().size;
        let size = self.clients[i].size();
        let c = &mut self.clients[i];
        let mut changed = c.limits != limits;
        c.limits = limits;
        if let Some((ww, wh)) = c.tile_want {
            // It has taken our size and still draws bigger: remember that as its minimum.
            if acked == Some(Size::from((ww, wh))) && (size.w > ww || size.h > wh) {
                let m = (c.tile_min.0.max(size.w.max(ww)), c.tile_min.1.max(size.h.max(wh)));
                if m != c.tile_min {
                    c.tile_min = m;
                    changed = true;
                }
            }
        }
        if changed && self.any_tiling() {
            self.retile_all_with(Glide::Ease);
        }
    }

    /// Something about tiling changed: the snapshot is out of date and a frame is due.
    pub fn tiling_changed(&mut self) {
        self.ipc.dirty = true;
        self.damage();
    }
}
