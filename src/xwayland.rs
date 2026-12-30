//! Xwayland: X11 apps on the canvas. The server is spawned at startup (when the `xwayland`
//! option is on, in a real session); the window manager attaches once it is ready. An X11
//! window becomes a client like any other: on the canvas, with the rules, layouts, decoration and the IPC.
//!
//! X programs think in screen coordinates, and put their menus and tooltips (override-redirect windows) there
//! themselves. A window tells them it is where it was on the screen when the view last came to rest
//! (`x11_sync`), and what they put on the screen is drawn as far from the window as they meant, at the zoom of the
//! window (`or_place`), and takes the pointer there: like the popups of a Wayland program.
//!
//! The clipboard and primary selection are bridged both ways: when an X client
//! takes a selection it is re-published to wayland clients as a compositor selection, and when
//! a wayland client takes one the X server is told, so pasting works across the divide.

use smithay::{
    reexports::{
        calloop::{
            timer::{TimeoutAction, Timer},
            LoopHandle, RegistrationToken,
        },
        wayland_server::protocol::wl_surface::WlSurface,
        x11rb::properties::{WmSizeHints, WmSizeHintsSpecification},
    },
    utils::{Logical, Point, Rectangle, Size},
    wayland::{
        selection::{data_device, primary_selection, SelectionTarget},
        xwayland_shell::{XWaylandShellHandler, XWaylandShellState},
    },
    xwayland::{
        xwm::{Reorder, ResizeEdge, WmWindowProperty, WmWindowType, XwmId},
        X11Surface, X11Wm, XWayland, XWaylandEvent, XwmHandler,
    },
};
use std::{
    os::unix::io::OwnedFd,
    time::{Duration, Instant},
};

use crate::{
    client::{Client, Fx, Shell},
    layer::Under,
    state::Uwc,
};

#[derive(Default)]
pub struct X11 {
    /// The X11 window manager, once Xwayland is up.
    pub wm: Option<X11Wm>,
    /// The server: its process, sockets and display number.
    server: Option<RegistrationToken>,
    /// When it stopped lately.
    stops: Vec<Instant>,
    /// `DISPLAY` for the programs uwc starts, once it has an X server.
    pub display: Option<String>,
    /// Override-redirect windows (menus, tooltips): drawn on top, not managed.
    pub menus: Vec<OrWindow>,
    /// X11 windows get to know their place on the screen soon (`x11_sync`).
    sync_armed: bool,
    /// By `sel_idx`.
    pub selection_owner: [SelectionOwner; 2],
}

/// Which side owns a selection target (clipboard, primary): a wayland client, an X11 client
/// (via the Xwayland bridge), or nobody.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SelectionOwner {
    #[default]
    None,
    Wayland,
    X11,
}

/// Index of a selection target in `X11::selection_owner`.
pub fn sel_idx(ty: SelectionTarget) -> usize {
    match ty {
        SelectionTarget::Clipboard => 0,
        SelectionTarget::Primary => 1,
    }
}

/// The smallest and largest size it can have (0: any).
fn x11_limits(s: &X11Surface) -> crate::tiling::Limits {
    let size = |s: Option<Size<i32, Logical>>| s.map_or((0, 0), |s| (s.w.max(0), s.h.max(0)));
    (size(s.min_size()), size(s.max_size()))
}

/// An override-redirect window: a menu, a tooltip. X programs put these on the screen themselves.
pub struct OrWindow {
    pub surface: X11Surface,
    /// The window it belongs to.
    owner: Option<u32>,
}

pub struct OrPlace {
    /// On the monitor, logical px.
    pub origin: Point<f64, Logical>,
    pub zoom: f64,
    /// The client it belongs to (an index), and where it is in the space that one's pointer location is in.
    owner: Option<(usize, Point<f64, Logical>)>,
}

impl Uwc {
    /// The client that is this X11 window, if any, by its X window id.
    pub fn x11_client(&self, s: &X11Surface) -> Option<usize> {
        self.clients.iter().position(|c| c.x11().is_some_and(|x| x.window_id() == s.window_id()))
    }

    /// An X11 window asked to be mapped: it opens as any window does, with the rules, in a free spot. Where it asked
    /// to be on the screen only counts when the user said so (`-geometry`).
    fn map_x11(&mut self, s: &X11Surface) {
        let _ = s.set_mapped(true);
        if self.x11_client(s).is_some() {
            return;
        }
        let id = self.stamps.next_id;
        self.stamps.next_id += 1;
        let mut c = Client::new(id, Shell::X11(Box::new(s.clone())), self.tagset());
        c.limits = x11_limits(s);
        // What it asked for before it was mapped.
        c.open.maximized = s.is_maximized().then_some(true);
        self.clients.push(c);
        self.open_rules(self.clients.len() - 1);
        self.map_client(self.clients.len() - 1);
        if let Some(i) = self.client_index(id) {
            // Tell it where it ended up on our screen.
            let _ = s.configure(Rectangle::new(self.x11_screen_pos(&self.clients[i]), s.geometry().size));
        }
    }

    /// What an X11 window asks for itself goes into the rules' answer.
    pub fn x11_open(&self, s: &X11Surface, open: &mut crate::rules::Open) {
        open.fullscreen |= s.is_fullscreen();
        // Splash screens, tool boxes and the like are no part of a layout.
        open.float |= !matches!(s.window_type(), None | Some(WmWindowType::Normal));
        let by_user = |h: WmSizeHints| matches!(h.position, Some((WmSizeHintsSpecification::UserSpecified, ..)));
        if open.position.is_none() && s.size_hints().is_some_and(by_user) {
            let at = s.geometry().loc.to_f64();
            let m = self.mon_at(at);
            let local = at - self.origin_of(m);
            open.pin_mon = m;
            open.position =
                Some(if open.pinned { local.into() } else { self.viewport_of(m).screen_to_canvas((local.x, local.y)) });
        }
    }

    /// Where an X11 window is told to be: its top left corner on the screen, in the global input space. X itself
    /// has 16 bits for a coordinate, which a canvas does not fit in.
    pub fn x11_screen_pos(&self, c: &Client) -> Point<i32, Logical> {
        let m = self.steady_mon_of(c);
        let at = self.place_on(m, c, &Fx::REST).origin + self.origin_of(m);
        (at.x.round().clamp(-16000.0, 16000.0) as i32, at.y.round().clamp(-16000.0, 16000.0) as i32).into()
    }

    /// X11 programs compute where a menu goes from where they were told to be, and keep it on the screen. So they
    /// are told again when the view has come to rest somewhere else. (`or_place` goes by what they were told, so
    /// a menu is in the right place on its window whether or not they know.)
    pub fn x11_sync(&mut self) {
        if self.x11.sync_armed || self.x11_moved().is_empty() {
            return;
        }
        self.x11.sync_armed = true;
        let _ = self.loop_handle.insert_source(Timer::from_duration(Duration::from_millis(100)), |_, _, state| {
            state.x11.sync_armed = false;
            // Still going: the next turn of the event loop looks again.
            state.touched = true;
            if !state.anim_running() && state.drag.what.is_none() && state.gesture.is_none() {
                for (s, to) in state.x11_moved() {
                    let _ = s.configure(Rectangle::new(to, s.geometry().size));
                }
            }
            TimeoutAction::Drop
        });
    }

    /// The X11 windows in view that are not where they were told to be, and where they are.
    fn x11_moved(&self) -> Vec<(X11Surface, Point<i32, Logical>)> {
        let moved = |c: &Client| {
            let (s, to) = (c.x11()?, self.x11_screen_pos(c));
            // A menu that is open was put where it is by what its window was told.
            let menu = self.x11.menus.iter().any(|w| w.owner == Some(c.id));
            (s.geometry().loc != to && !menu && self.seen(c)).then(|| (s.clone(), to))
        };
        self.clients.iter().filter_map(moved).collect()
    }

    /// The window a menu or tooltip belongs to: the one it says, else one of the same program, first the one with
    /// the keyboard, then the one under the pointer, then the one used last.
    fn or_owner(&self, s: &X11Surface) -> Option<u32> {
        if let Some(parent) = s.is_transient_for() {
            if let Some(c) = self.clients.iter().find(|c| c.x11().is_some_and(|x| x.window_id() == parent)) {
                return Some(c.id);
            }
            // A submenu.
            if let Some(w) = self.x11.menus.iter().find(|w| w.surface.window_id() == parent) {
                return w.owner;
            }
        }
        let pointed = self.under(self.cursor).and_then(|u| u.window());
        let same = |c: &Client| {
            c.x11().is_some_and(|x| match (x.pid(), s.pid()) {
                (Some(a), Some(b)) => a == b,
                // It does not say: then only the one in use will do.
                _ => self.focus == Some(c.id),
            })
        };
        let its = self.clients.iter().enumerate().filter(|(_, c)| self.visible(c) && same(c));
        its.max_by_key(|(i, c)| (self.focus == Some(c.id), pointed == Some(*i), c.used)).map(|(_, c)| c.id)
    }

    /// Where a menu or tooltip is on monitor `m`: with its window, as far from it as the program meant and as large
    /// as it is drawn, or just at its place on the screen. None when it is not to be seen there.
    pub fn or_place(&self, m: usize, w: &OrWindow) -> Option<OrPlace> {
        w.surface.wl_surface()?;
        let at = w.surface.geometry().loc.to_f64();
        let Some(idx) = w.owner.and_then(|id| self.client_index(id)) else {
            return Some(OrPlace { origin: at - self.origin_of(m), zoom: 1.0, owner: None });
        };
        let c = &self.clients[idx];
        if !self.visible_on(m, c) {
            return None;
        }
        let off = at - c.x11()?.geometry().loc.to_f64();
        let pl = self.place_on(m, c, &c.fx);
        let origin = (pl.origin.x + off.x * pl.zoom, pl.origin.y + off.y * pl.zoom).into();
        let space = if pl.on_canvas { c.canvas } else { pl.origin };
        Some(OrPlace { origin, zoom: pl.zoom, owner: Some((idx, space + off)) })
    }

    /// The menu or tooltip at `p` on monitor `m`.
    pub fn or_under(&self, m: usize, p: Point<f64, Logical>) -> Option<Under> {
        self.x11.menus.iter().rev().find_map(|w| {
            let pl = self.or_place(m, w)?;
            let local = Point::<f64, Logical>::from(((p.x - pl.origin.x) / pl.zoom, (p.y - pl.origin.y) / pl.zoom));
            if !Rectangle::from_size(w.surface.geometry().size.to_f64()).contains(local) {
                return None;
            }
            let surface = w.surface.wl_surface()?;
            Some(match pl.owner {
                // Part of its window, as an xdg popup is.
                Some((idx, origin)) => Under::Window { idx, surface, origin, location: origin + local },
                None => Under::Layer {
                    root: surface.clone(),
                    surface,
                    origin: pl.origin,
                    interactive: false,
                    background: false,
                },
            })
        })
    }

    /// Start Xwayland: spawn the server; the window manager attaches once it is ready. The child
    /// gets a cleared environment (smithay keeps only PATH), so the library path Xwayland needs
    /// in a non-standard setup is passed on explicitly.
    pub fn start_xwayland(&mut self) -> std::io::Result<()> {
        let envs: Vec<(String, String)> = ["LD_LIBRARY_PATH", "XDG_DATA_DIRS"]
            .iter()
            .filter_map(|k| std::env::var(k).ok().map(|v| ((*k).to_string(), v)))
            .collect();
        let null = std::process::Stdio::null;
        let spawn = |display: Option<u32>| {
            XWayland::spawn(&self.display_handle, display, envs.clone(), true, null(), null(), |_| ())
        };
        // One that takes the place of another has its number, if it can: programs were told that one.
        let before = self.x11.display.as_ref().and_then(|d| d.strip_prefix(':')?.parse().ok());
        let (xwayland, client) = match before {
            Some(n) => spawn(Some(n)).or_else(|_| spawn(None))?,
            None => spawn(None)?,
        };
        // Its sockets are open already: a program that connects before the server is up waits for it.
        self.x11.display = Some(format!(":{}", xwayland.display_number()));
        let handle: LoopHandle<'static, Uwc> = self.loop_handle.clone();
        let token = self
            .loop_handle
            .insert_source(xwayland, move |event, _, state| match event {
                XWaylandEvent::Ready { x11_socket, display_number } => {
                    match X11Wm::start_wm(handle.clone(), x11_socket, client.clone()) {
                        Ok(wm) => {
                            tracing::info!("xwayland: ready, display :{display_number}");
                            state.x11.wm = Some(wm);
                        }
                        Err(e) => tracing::error!("xwayland window manager: {e:#}"),
                    }
                }
                XWaylandEvent::Error => tracing::error!("xwayland: failed to start"),
            })
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        self.x11.server = Some(token);
        Ok(())
    }

    /// Xwayland is gone, and its programs with it. The ones to come get a new one, unless it keeps stopping.
    fn x11_lost(&mut self) {
        self.x11.wm = None;
        self.x11.menus.clear();
        for ty in [SelectionTarget::Clipboard, SelectionTarget::Primary] {
            self.x11_selection_gone(ty);
        }
        while let Some(i) = self.clients.iter().position(|c| c.x11().is_some()) {
            self.remove_client(i);
        }
        let Some(token) = self.x11.server.take() else { return };
        self.loop_handle.remove(token);
        self.x11.stops.retain(|t| t.elapsed() < Duration::from_secs(60));
        self.x11.stops.push(Instant::now());
        if self.x11.stops.len() > 3 {
            tracing::error!("xwayland: keeps stopping; no X11 programs until uwc starts again");
            return;
        }
        tracing::warn!("xwayland: stopped; starting it again");
        let before = self.x11.display.clone();
        if let Err(e) = self.start_xwayland() {
            tracing::error!("xwayland: {e}");
        }
        if let Some(d) = self.x11.display.as_ref().filter(|d| Some(*d) != before.as_ref()) {
            std::env::set_var("DISPLAY", d);
        }
    }

    /// Nobody in X owns this selection any more: clear the wayland side, but only if it was X-backed.
    fn x11_selection_gone(&mut self, selection: SelectionTarget) {
        if self.x11.selection_owner[sel_idx(selection)] != SelectionOwner::X11 {
            return;
        }
        self.x11.selection_owner[sel_idx(selection)] = SelectionOwner::None;
        let dh = self.display_handle.clone();
        let seat = self.seat.clone();
        match selection {
            SelectionTarget::Clipboard => data_device::clear_data_device_selection::<Uwc>(&dh, &seat),
            SelectionTarget::Primary => primary_selection::clear_primary_selection::<Uwc>(&dh, &seat),
        }
    }
}

impl XWaylandShellHandler for Uwc {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.globals.xwayland_shell
    }

    // The window was focused when it mapped, but only now is there a surface to send keys to.
    fn surface_associated(&mut self, _: XwmId, _: WlSurface, _: X11Surface) {
        self.update_keyboard_focus();
        self.refresh_pointer();
        self.damage();
    }
}

impl XwmHandler for Uwc {
    fn xwm_state(&mut self, _: XwmId) -> &mut X11Wm {
        self.x11.wm.as_mut().expect("the xwm is running")
    }

    fn new_window(&mut self, _: XwmId, _: X11Surface) {}

    // An X client took a selection: re-publish it to wayland clients as a compositor selection.
    fn new_selection(&mut self, _: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        self.x11.selection_owner[sel_idx(selection)] = SelectionOwner::X11;
        let mimes: Vec<String> = mime_types
            .iter()
            .filter_map(|m| match m.as_str() {
                "UTF8_STRING" | "STRING" | "TEXT" | "COMPOUND_TEXT" => Some("text/plain;charset=utf-8".to_string()),
                "TARGETS" | "TIMESTAMP" | "MULTIPLE" | "DELETE" | "SAVE_TARGETS" | "ATOM" | "ATOM_PAIR" => None,
                m => Some(m.to_string()),
            })
            .collect();
        let dh = self.display_handle.clone();
        let seat = self.seat.clone();
        match selection {
            SelectionTarget::Clipboard => data_device::set_data_device_selection::<Uwc>(&dh, &seat, mimes, ()),
            SelectionTarget::Primary => primary_selection::set_primary_selection::<Uwc>(&dh, &seat, mimes, ()),
        }
    }

    fn cleared_selection(&mut self, _: XwmId, selection: SelectionTarget) {
        self.x11_selection_gone(selection);
    }

    fn disconnected(&mut self, _: XwmId) {
        self.x11_lost();
    }

    // An X client wants to read the selection: only when a wayland client owns it.
    fn allow_selection_access(&mut self, _: XwmId, selection: SelectionTarget) -> bool {
        self.x11.selection_owner[sel_idx(selection)] == SelectionOwner::Wayland
    }

    // Forward the X read request to the wayland client that owns the selection.
    fn send_selection(&mut self, _: XwmId, selection: SelectionTarget, mime_type: String, fd: OwnedFd) {
        let seat = self.seat.clone();
        match selection {
            SelectionTarget::Clipboard => {
                let _ = data_device::request_data_device_client_selection::<Uwc>(&seat, mime_type, fd);
            }
            SelectionTarget::Primary => {
                let _ = primary_selection::request_primary_client_selection::<Uwc>(&seat, mime_type, fd);
            }
        }
    }

    fn new_override_redirect_window(&mut self, _: XwmId, _: X11Surface) {}

    fn mapped_override_redirect_window(&mut self, _: XwmId, s: X11Surface) {
        self.x11.menus.retain(|w| w.surface.window_id() != s.window_id());
        let owner = self.or_owner(&s);
        self.x11.menus.push(OrWindow { surface: s, owner });
        self.damage();
    }

    fn map_window_request(&mut self, _: XwmId, s: X11Surface) {
        self.map_x11(&s);
    }

    fn unmapped_window(&mut self, _: XwmId, s: X11Surface) {
        if let Some(i) = self.x11_client(&s) {
            self.remove_client(i);
        }
        // Toolkits keep a menu's window and map it again.
        self.x11.menus.retain(|w| w.surface.window_id() != s.window_id());
        self.refresh_pointer();
        self.damage();
    }

    fn destroyed_window(&mut self, _: XwmId, s: X11Surface) {
        if let Some(i) = self.x11_client(&s) {
            self.remove_client(i);
        }
        self.x11.menus.retain(|w| w.surface.window_id() != s.window_id());
        self.damage();
    }

    fn configure_request(
        &mut self,
        _: XwmId,
        s: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        // An X client controls these numbers: sizes are kept to what a window can sensibly be (a u32 above i32::MAX
        // would be negative here, and a negative `Size` is a bug).
        let clamp = |v: u32| v.clamp(1, 16384) as i32;
        let g = s.geometry();
        let asked =
            Size::from((clamp(w.unwrap_or(g.size.w.max(1) as u32)), clamp(h.unwrap_or(g.size.h.max(1) as u32))));
        let rect = match self.x11_client(&s) {
            // Where it is on the canvas is not its business; how large it is, unless something else decides that.
            Some(i) => {
                let c = &self.clients[i];
                let set = c.fullscreen || c.maximized.is_some() || self.tile_region(i).is_some();
                Rectangle::new(g.loc, if set { g.size } else { asked })
            }
            None => Rectangle::new((x.unwrap_or(g.loc.x), y.unwrap_or(g.loc.y)).into(), asked),
        };
        let _ = s.configure(rect);
        self.damage();
    }

    fn configure_notify(&mut self, _: XwmId, _: X11Surface, _: Rectangle<i32, Logical>, _: Option<u32>) {
        self.damage();
    }

    /// Its title or class, that it wants attention, or the sizes it can have.
    fn property_notify(&mut self, _: XwmId, s: X11Surface, property: WmWindowProperty) {
        let Some(i) = self.x11_client(&s) else { return };
        match property {
            WmWindowProperty::Title | WmWindowProperty::Class => {
                // Rules may go by these, so its look can change.
                self.deco_commit.increment();
                self.damage();
            }
            WmWindowProperty::Hints => {
                let on = s.hints().is_some_and(|h| h.urgent);
                self.set_urgent(self.clients[i].id, on);
            }
            WmWindowProperty::NormalHints => {
                self.clients[i].limits = x11_limits(&s);
                self.retile_all();
            }
            _ => {}
        }
    }

    fn maximize_request(&mut self, _: XwmId, s: X11Surface) {
        if let Some(i) = self.x11_client(&s) {
            let id = self.clients[i].id;
            self.set_maximized(id, true);
        }
    }

    fn unmaximize_request(&mut self, _: XwmId, s: X11Surface) {
        if let Some(i) = self.x11_client(&s) {
            let id = self.clients[i].id;
            self.set_maximized(id, false);
        }
    }

    fn fullscreen_request(&mut self, _: XwmId, s: X11Surface) {
        if let Some(i) = self.x11_client(&s) {
            self.fullscreen_asked(i);
        }
    }

    fn unfullscreen_request(&mut self, _: XwmId, s: X11Surface) {
        if let Some(i) = self.x11_client(&s) {
            let id = self.clients[i].id;
            self.set_fullscreen(id, false);
        }
    }

    fn minimize_request(&mut self, _: XwmId, s: X11Surface) {
        if let Some(i) = self.x11_client(&s) {
            let id = self.clients[i].id;
            self.set_minimized(id, true);
        }
    }

    fn unminimize_request(&mut self, _: XwmId, s: X11Surface) {
        if let Some(i) = self.x11_client(&s) {
            let id = self.clients[i].id;
            self.set_minimized(id, false);
        }
    }

    fn resize_request(&mut self, _: XwmId, s: X11Surface, _button: u32, edge: ResizeEdge) {
        // The X client holds an implicit grab; uwc's own drag takes over from here and ends
        // on the button release, which the grab delivers.
        if let Some(i) = self.x11_client(&s).filter(|_| s.wl_surface().is_some_and(|s| self.drag_asked(&s))) {
            self.begin_resize(i, Some(crate::resize::Edges::of_x11(edge)));
            self.drag_answered();
        }
    }

    fn move_request(&mut self, _: XwmId, s: X11Surface, _button: u32) {
        if let Some(i) = self.x11_client(&s).filter(|_| s.wl_surface().is_some_and(|s| self.drag_asked(&s))) {
            self.begin_move(i);
            self.drag_answered();
        }
    }
}
