//! What the seat's keyboard is on: a surface, and the X11 window that draws with it when it is one. Xwayland
//! passes keys only to the window that has X's own input focus, which the window manager (uwc) has to give it.

use std::borrow::Cow;

use smithay::{
    backend::input::KeyState,
    desktop::PopupKind,
    input::{
        keyboard::{KeyboardTarget, KeysymHandle, ModifiersState},
        Seat,
    },
    reexports::wayland_server::{backend::ClientId, protocol::wl_surface::WlSurface, Resource},
    utils::{IsAlive, Logical, Point, Rectangle, Serial},
    wayland::seat::WaylandFocus,
    xwayland::X11Surface,
};

use crate::{client::Shell, config::Dir, state::Uwc};

#[derive(Debug, Clone, PartialEq)]
pub struct KeyTarget {
    pub surface: WlSurface,
    /// Boxed: it is far larger than a surface handle.
    x11: Option<Box<X11Surface>>,
}

impl KeyTarget {
    pub fn new(surface: WlSurface, x11: Option<&X11Surface>) -> KeyTarget {
        KeyTarget { surface, x11: x11.map(|x| Box::new(x.clone())) }
    }

    /// The program it belongs to.
    pub fn client(&self) -> Option<ClientId> {
        Some(Resource::client(&self.surface)?.id())
    }
}

impl From<PopupKind> for KeyTarget {
    fn from(p: PopupKind) -> KeyTarget {
        KeyTarget::new(p.into(), None)
    }
}

impl From<KeyTarget> for WlSurface {
    fn from(t: KeyTarget) -> WlSurface {
        t.surface
    }
}

impl IsAlive for KeyTarget {
    fn alive(&self) -> bool {
        self.surface.alive()
    }
}

impl WaylandFocus for KeyTarget {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        Some(Cow::Borrowed(&self.surface))
    }
}

// The X11 side does the surface's part too.
impl KeyboardTarget<Uwc> for KeyTarget {
    fn enter(&self, seat: &Seat<Uwc>, data: &mut Uwc, keys: Vec<KeysymHandle<'_>>, serial: Serial) {
        match &self.x11 {
            Some(x) => x.enter(seat, data, keys, serial),
            None => KeyboardTarget::enter(&self.surface, seat, data, keys, serial),
        }
    }

    fn leave(&self, seat: &Seat<Uwc>, data: &mut Uwc, serial: Serial) {
        match &self.x11 {
            Some(x) => KeyboardTarget::leave(&**x, seat, data, serial),
            None => KeyboardTarget::leave(&self.surface, seat, data, serial),
        }
    }

    fn key(&self, seat: &Seat<Uwc>, data: &mut Uwc, key: KeysymHandle<'_>, state: KeyState, serial: Serial, time: u32) {
        match &self.x11 {
            Some(x) => x.key(seat, data, key, state, serial, time),
            None => self.surface.key(seat, data, key, state, serial, time),
        }
    }

    fn modifiers(&self, seat: &Seat<Uwc>, data: &mut Uwc, modifiers: ModifiersState, serial: Serial) {
        match &self.x11 {
            Some(x) => x.modifiers(seat, data, modifiers, serial),
            None => self.surface.modifiers(seat, data, modifiers, serial),
        }
    }
}

/// The one of `others` that is next to `r` on that side: the nearest and straightest within 45 degrees, else the
/// nearest that `r` would run into going that way (a tall window beside a stack of small ones).
pub fn neighbour(
    r: Rectangle<f64, Logical>,
    dir: Dir,
    others: impl Iterator<Item = (u32, Rectangle<f64, Logical>)> + Clone,
) -> Option<u32> {
    let d = dir.vec();
    let centre = |r: Rectangle<f64, Logical>| (r.loc.x + r.size.w / 2.0, r.loc.y + r.size.h / 2.0);
    let from = centre(r);
    let to = |o: Rectangle<f64, Logical>| {
        let c = centre(o);
        let to = (c.0 - from.0, c.1 - from.1);
        (to.0 * d.0 + to.1 * d.1, (to.0 * d.1 - to.1 * d.0).abs())
    };
    let nearest = |it: &mut dyn Iterator<Item = (u32, f64)>| it.min_by(|a, b| a.1.total_cmp(&b.1)).map(|b| b.0);
    let straight = others.clone().filter_map(|(id, o)| {
        let (along, across) = to(o);
        (along > 0.0 && across <= along).then_some((id, along + 2.0 * across))
    });
    let ahead = others.filter_map(|(id, o)| {
        let level = if d.0 != 0.0 {
            r.loc.y < o.loc.y + o.size.h && o.loc.y < r.loc.y + r.size.h
        } else {
            r.loc.x < o.loc.x + o.size.w && o.loc.x < r.loc.x + r.size.w
        };
        let (along, across) = to(o);
        (level && along > 0.0).then_some((id, along + 0.01 * across))
    });
    nearest(&mut { straight }).or_else(|| nearest(&mut { ahead }))
}

/// This many px of a window, both ways, are seen as a window.
const ENOUGH: f64 = 40.0;

impl Uwc {
    /// Give a client keyboard focus and raise it.
    pub fn focus_client(&mut self, id: Option<u32>) {
        self.set_focus(id, true);
    }

    /// Give a client keyboard focus, optionally raising it (sloppy focus does not).
    pub fn set_focus(&mut self, id: Option<u32>, raise: bool) {
        if id.and_then(|id| self.client_index(id)).is_some_and(|i| self.clients[i].widget) {
            return;
        }
        // One behind another in its frame comes to the front.
        if let Some(id) = id {
            self.tab_show(id);
        }
        let changed = self.focus != id;
        let old = self.focus;
        if changed && self.config.per_window_layout {
            // Each window keeps the layout it was typed in.
            let (cur, _, count) = self.kb.layout.clone();
            if let Some(o) = old {
                self.kb.of_windows.insert(o, cur);
            }
            if let Some(n) = id {
                let want = self.kb.of_windows.get(&n).copied().unwrap_or(0).min(count.saturating_sub(1));
                if want != cur {
                    self.set_layout(Some(want));
                }
            }
        }
        if let Some(i) = old.filter(|_| changed).and_then(|o| self.client_index(o)) {
            self.clients[i].left = std::time::Instant::now();
            self.clients[i].pointer = self.pointer_on(i).or(self.clients[i].pointer);
        }
        self.focus = id;
        // The focus look crossfades between the old and the new window over `focus-ms`.
        if changed && self.config.focus_ms > 0.0 {
            for c in &mut self.clients {
                if Some(c.id) == old || Some(c.id) == id {
                    c.fx.focus_fade = 0.0;
                    c.fx.focus_ms = self.config.focus_ms;
                }
            }
        }
        if let Some(i) = id.and_then(|id| self.client_index(id)).filter(|_| raise) {
            let c = self.clients.remove(i);
            self.clients.push(c);
        }
        if let Some(i) = id.and_then(|id| self.client_index(id)).filter(|_| changed) {
            self.stamps.uses += 1;
            self.clients[i].used = self.stamps.uses;
        }
        if changed && id.is_some() {
            self.run_hook(crate::hooks::Hook::Focus, id.and_then(|id| self.client_index(id)));
        }
        // Being focused answers the attention request (xdg-activation) that flagged it.
        if let Some(i) = id.and_then(|id| self.client_index(id)) {
            self.clients[i].urgent = false;
        }
        for c in &self.clients {
            match &c.shell {
                Shell::Wayland(w) => {
                    let Some(t) = w.toplevel() else { continue };
                    t.with_pending_state(|s| {
                        if Some(c.id) == id {
                            s.states.set(wayland_protocols::xdg::shell::server::xdg_toplevel::State::Activated);
                        } else {
                            s.states.unset(wayland_protocols::xdg::shell::server::xdg_toplevel::State::Activated);
                        }
                    });
                    if c.mapped {
                        t.send_pending_configure();
                    }
                }
                Shell::X11(s) => {
                    let _ = s.set_activated(Some(c.id) == id);
                }
            }
        }
        // A layer surface holding the keyboard (a launcher) keeps it; the window focus is remembered.
        self.update_keyboard_focus();
        self.deco_commit.increment();
        self.damage();
    }

    /// The window for the keyboard once `i` is not there any more: the terminal it took the place of, else its
    /// neighbour in a row, else the topmost one. (Windows may be in another order afterwards.)
    pub fn focus_after(&mut self, i: usize) -> Option<u32> {
        let id = self.clients[i].id;
        let near = self.swallowed_back(i).or_else(|| self.tab_closing(id)).or_else(|| self.row_neighbour(id));
        near.or_else(|| self.topmost(Some(id)))
    }

    /// Called once per turn of the event loop: a view has come to rest somewhere else. Is the window with the keyboard
    /// still on the screen? What is typed is not to go where nobody sees it while there are windows that show.
    pub fn focus_in_view(&mut self) {
        let views = (0..self.monitors.len()).map(|m| self.target_viewport_of(m));
        if self.focus_seen.0 == self.tagset && views.clone().eq(self.focus_seen.1.iter().copied()) {
            return;
        }
        // (Something still moves it, or a menu is open: once that is over.)
        let moving = self.drag.what.is_some() || self.gesture.is_some() || self.coast.fling.is_some();
        if moving || self.edge_pan_velocity().is_some() || self.pointer().is_grabbed() {
            return;
        }
        self.focus_seen = (self.tagset, views.collect());
        let shows = |c: &crate::client::Client| !c.widget && self.visible(c) && self.in_view(c);
        let now = self.focus.and_then(|id| self.client_index(id));
        if !self.config.focus_in_view || now.is_some_and(|i| shows(&self.clients[i])) {
            return;
        }
        // Under the pointer, once the view is there.
        let mut from_top = (0..self.clients.len()).rev().filter(|_| self.config.sloppy_focus);
        let under = from_top.find(|i| shows(&self.clients[*i]) && self.pointer_on(*i).is_some());
        let last = || self.clients.iter().filter(|c| shows(c)).max_by_key(|c| c.used).map(|c| c.id);
        let next = under.map(|i| self.clients[i].id).or_else(last);
        if next.is_some() {
            self.set_focus(next, false);
        }
    }

    /// Whether enough of a window to recognise it is on a monitor once its view has come to rest.
    pub fn in_view(&self, c: &crate::client::Client) -> bool {
        (0..self.monitors.len()).filter(|m| self.visible_on(*m, c)).any(|m| {
            let (w, h) = self.screen_size_of(m);
            let ((x, y), zoom) = match c.pin {
                _ if c.fullscreen => return true,
                Some(p) => ((p.x, p.y), c.scale),
                None => {
                    let v = self.target_viewport_of(m);
                    (v.canvas_to_screen((c.canvas.x, c.canvas.y)), v.zoom * c.scale)
                }
            };
            let shows =
                |at: f64, long: f64, screen: f64| (at + long).min(screen) - at.max(0.0) >= (long / 2.0).min(ENOUGH);
            shows(x, c.size().w as f64 * zoom, w) && shows(y, c.size().h as f64 * zoom, h)
        })
    }

    pub fn focus_and_reveal(&mut self, id: u32) {
        self.focus_client(Some(id));
        self.reveal(id);
        if self.config.warp_cursor {
            self.warp_cursor_into(id);
        }
    }

    /// Where a window will be on all monitors together, in screen px, once the view has come to rest.
    fn resting_rect(&self, c: &crate::client::Client) -> Rectangle<f64, Logical> {
        let m = self.mon_of(c);
        let (at, zoom) = match c.pin {
            _ if c.fullscreen => ((0.0, 0.0).into(), 1.0),
            Some(p) => (p, c.scale),
            None => {
                let v = self.target_viewport_of(m);
                (v.canvas_to_screen((c.canvas.x, c.canvas.y)).into(), v.zoom * c.scale)
            }
        };
        let size = (c.size().w as f64 * zoom, c.size().h as f64 * zoom).into();
        Rectangle::new(at + self.origin_of(m), size)
    }

    /// Where on window `i` the pointer is, if it is: how far across and down, 0 to 1.
    fn pointer_on(&self, i: usize) -> Option<(f64, f64)> {
        let r = self.resting_rect(&self.clients[i]);
        let p = self.cursor - r.loc;
        r.contains(self.cursor).then_some((p.x / r.size.w, p.y / r.size.h))
    }

    /// Put the pointer into a window: where it was on it last, or else in the middle. If it is there already it stays.
    pub fn warp_cursor_into(&mut self, id: u32) {
        let Some(i) = self.client_index(id) else { return };
        let c = &self.clients[i];
        if self.pointer_on(i).is_some() {
            return;
        }
        let (r, (x, y)) = (self.resting_rect(c), c.pointer.unwrap_or((0.5, 0.5)));
        let at = Point::from((r.loc.x + r.size.w * x, r.loc.y + r.size.h * y));
        self.cursor = crate::monitors::confine(&self.monitor_rects(), Some(self.mon_of(c)), at);
        self.cur = self.mon_at(self.cursor);
        self.refresh_pointer();
        self.damage();
    }

    pub fn focus_visible_cycle(&mut self, forward: bool) {
        let ids: Vec<u32> = self.clients.iter().filter(|c| self.visible(c) && !c.widget).map(|c| c.id).collect();
        if ids.is_empty() {
            return;
        }
        // `clients` is in stacking order, top last; "next" walks down the stack.
        let pos = self.focus.and_then(|f| ids.iter().position(|&i| i == f));
        let n = ids.len();
        let next = match (pos, forward) {
            (Some(p), true) => ids[(p + n - 1) % n],
            (Some(p), false) => ids[(p + 1) % n],
            (None, _) => ids[n - 1],
        };
        self.focus_and_reveal(next);
    }

    pub fn focus_direction(&mut self, dir: Dir) {
        let Some(cur) = self.focus.and_then(|id| self.client_index(id)) else {
            return self.focus_visible_cycle(true);
        };
        if let Some(id) = self.monocle_step(self.clients[cur].id, dir) {
            return self.focus_and_reveal(id);
        }
        let others =
            self.clients.iter().enumerate().filter(|(i, c)| *i != cur && self.visible(c) && !c.widget && !c.fullscreen);
        if let Some(id) = neighbour(self.clients[cur].rect(), dir, others.map(|(_, c)| (c.id, c.rect()))) {
            self.focus_and_reveal(id);
        }
    }
}
