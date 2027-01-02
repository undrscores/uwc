//! Wayland protocol handlers: wl_compositor, xdg-shell (+ decoration), shm, seat, data device, output.

use std::os::unix::io::OwnedFd;

use smithay::{
    backend::allocator::dmabuf::Dmabuf,
    backend::renderer::utils::on_commit_buffer_handler,
    delegate_alpha_modifier, delegate_compositor, delegate_data_device, delegate_dmabuf, delegate_idle_inhibit,
    delegate_idle_notify, delegate_input_method_manager, delegate_output, delegate_pointer_constraints,
    delegate_pointer_gestures, delegate_primary_selection, delegate_relative_pointer, delegate_seat,
    delegate_session_lock, delegate_shm, delegate_text_input_manager, delegate_xdg_activation, delegate_xdg_decoration,
    delegate_xdg_shell, delegate_xdg_toplevel_icon, delegate_xwayland_shell,
    desktop::{utils::output_update, PopupKeyboardGrab, PopupKind, PopupPointerGrab, Window},
    input::{
        pointer::{CursorImageStatus, Focus},
        Seat, SeatHandler, SeatState,
    },
    reexports::{
        wayland_protocols::xdg::{
            decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecoMode, shell::server::xdg_toplevel,
        },
        wayland_server::{
            protocol::{wl_buffer, wl_seat, wl_surface::WlSurface},
            Client, Resource,
        },
    },
    utils::{Rectangle, Serial},
    wayland::{
        buffer::BufferHandler,
        compositor::{
            get_parent, is_sync_subsurface, with_states, BufferAssignment, CompositorClientState, CompositorHandler,
            CompositorState, SurfaceAttributes,
        },
        dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
        output::OutputHandler,
        selection::{
            data_device::{set_data_device_focus, DataDeviceHandler, DataDeviceState},
            primary_selection::{PrimarySelectionHandler, PrimarySelectionState},
            SelectionHandler, SelectionSource, SelectionTarget,
        },
        shell::xdg::{
            decoration::XdgDecorationHandler, PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler,
            XdgShellState, XdgToplevelSurfaceData,
        },
        shm::{ShmHandler, ShmState},
        text_input::TextInputSeat,
    },
};

use crate::{
    canvas::ALLTAGS,
    client::{Client as UClient, Shell},
    state::{ClientState, Uwc},
};

impl CompositorHandler for Uwc {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.globals.compositor
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        if let Some(d) = client.get_data::<ClientState>() {
            return &d.compositor_state;
        }
        // The Xwayland server's client carries its own.
        &client.get_data::<smithay::xwayland::XWaylandClientData>().unwrap().compositor_state
    }

    fn destroyed(&mut self, surface: &WlSurface) {
        self.blur.asked.remove(surface);
        self.lock_surface_gone(surface);
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        Uwc::watch_buffer_readiness(surface);
    }

    fn commit(&mut self, surface: &WlSurface) {
        // `on_commit_buffer_handler` consumes the buffer assignment, so read it first: a NULL attach
        // (`Removed`) is the client hiding its window, and it may commit a buffer again later.
        let (attached, removed) = with_states(surface, |s| {
            let mut guard = s.cached_state.get::<SurfaceAttributes>();
            let b = guard.current().buffer.as_ref();
            (matches!(b, Some(BufferAssignment::NewBuffer(_))), matches!(b, Some(BufferAssignment::Removed)))
        });
        on_commit_buffer_handler::<Self>(surface);
        if is_sync_subsurface(surface) {
            return;
        }
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }

        if let Some(i) = self.client_by_surface(&root) {
            self.clients[i].commits += 1;
            match self.clients[i].shell.clone() {
                Shell::Wayland(w) => {
                    w.on_commit();
                    let toplevel = w.toplevel().unwrap().clone();
                    let sent = with_states(&root, |s| {
                        s.data_map.get::<XdgToplevelSurfaceData>().unwrap().lock().unwrap().initial_configure_sent
                    });
                    if !sent {
                        self.open_rules(i);
                        toplevel.send_configure();
                    }
                    if root == *surface {
                        self.note_tile_hints(i);
                        self.resize_commit(i);
                        if !self.clients[i].mapped {
                            if attached && w.geometry().size.w > 0 {
                                self.map_client(i);
                            }
                        } else if removed {
                            self.unmap_client(i);
                        }
                    }
                }
                // An X11 window maps when the X server asks for it, not on a commit.
                Shell::X11(_) => {}
            }
            self.ipc.dirty = true;
            let id = self.clients[i].id;
            self.export_on_commit(id);
            self.note_icon(i);
        }

        self.dnd_icon_commit(surface);
        self.layer_commit(&root);
        self.pace_unseen(&root);

        self.popups.commit(surface);
        if let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(surface) {
            if !popup.is_initial_configure_sent() {
                let _ = popup.send_configure();
            }
        }
        self.redraw = true;
    }
}

impl Uwc {
    /// Before the first configure: decide what the rules' `open { }` blocks say (app-id and title are
    /// set by then), and put the size and fullscreen state into that configure so the window never
    /// shows at the wrong size.
    pub fn open_rules(&mut self, i: usize) {
        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
        let c = &self.clients[i];
        let (app_id, title) = (c.app_id(), c.title());
        let f = self.facts(c, &app_id, &title);
        let rules: Vec<&crate::rules::Rule> = self.config.rules.iter().chain(&self.config_file.ipc_rules).collect();
        let mut open = crate::rules::resolve_open(&rules, &f);
        // Where it was last time wins over the rules (session restore).
        if self.config.session_restore {
            if let Some(saved) = self.session_claim(i) {
                saved.apply(&mut open);
            }
        }
        if let Shell::X11(s) = &self.clients[i].shell {
            self.x11_open(s, &mut open);
        }
        // What the client itself asked for, unless a rule or the session says otherwise.
        let maximized = open.maximized.or(self.clients[i].open.maximized) == Some(true);
        open.maximized = Some(maximized);
        self.clients[i].maximized = maximized.then(|| crate::maximize::Maximized::new((0.0, 0.0).into(), None));
        let full = (maximized && open.before.is_none()).then(|| {
            self.clients[i].open.pinned = open.pinned;
            self.maximized_open_size(i, open.tags.unwrap_or(self.tagset), open.scale.unwrap_or(1.0))
        });
        let screen = self.monitors.get(self.cur).map(|m| m.size).unwrap_or((1280, 720).into());
        let c = &mut self.clients[i];
        if let Shell::X11(s) = &c.shell {
            let size = if open.fullscreen { Some(screen) } else { full.or(open.size.map(Into::into)) };
            c.prev_size = open.fullscreen.then(|| s.geometry().size);
            let _ = s.set_maximized(maximized);
            let _ = s.set_fullscreen(open.fullscreen);
            if let Some(size) = size {
                let _ = s.configure(Rectangle::new(s.geometry().loc, size));
            }
        }
        if let Shell::Wayland(w) = &c.shell {
            if let Some(t) = w.toplevel() {
                t.with_pending_state(|s| {
                    if let Some((w, h)) = open.size {
                        s.size = Some((w, h).into());
                    }
                    if maximized {
                        s.states.set(State::Maximized);
                        s.size = full.or(s.size);
                    }
                    if open.fullscreen {
                        s.states.set(State::Fullscreen);
                        s.size = Some(screen);
                    }
                });
            }
        }
        if open.fullscreen {
            c.fullscreen = true;
            c.fs_mon = open.fs_mon.min(self.monitors.len().saturating_sub(1));
            c.prev_size = full.or(open.size.map(Into::into)).or(c.prev_size);
        }
        c.open = open;
    }

    /// The first buffer arrived: place the window as its rules say (else where `new-window-placement` puts it),
    /// and focus it. A window that comes back after hiding itself maps where it was.
    pub fn map_client(&mut self, i: usize) {
        self.clients[i].mapped = true;
        // It opened somewhere the screen does not show.
        let mut out_of_view = false;
        let mut swallower = None;
        let first_map = !self.clients[i].ever_mapped;
        if !self.clients[i].ever_mapped {
            self.clients[i].ever_mapped = true;
            let open = self.clients[i].open.clone();
            (self.clients[i].floating, self.clients[i].above) = (open.float, open.above);
            self.clients[i].widget = open.widget;
            let size = self.clients[i].size();
            let vp = self.viewport();
            // A dialog (xdg parent, X11 transient-for) opens over its parent, on its tags, pinned
            // if it is: on an infinite canvas "somewhere in the middle" is nowhere near the window
            // it belongs to.
            // A program that takes the place of its terminal does the same.
            let terminal = self.swallower(i);
            swallower = terminal.map(|t| self.clients[t].id);
            if let Some(t) = terminal {
                self.clients[i].floating |= self.clients[t].floating;
            }
            let parent = self.parent_of(i).or(terminal).map(|p| {
                let p = &self.clients[p];
                // A fullscreen parent is what the screen shows, not where it was on the canvas.
                let rect = if p.fullscreen { self.shown_on(p.fs_mon) } else { p.rect() };
                (rect, p.tags, p.pin, p.pin_mon, p.scale)
            });
            let mut open = open;
            let c = &mut self.clients[i];
            c.scale = open.scale.unwrap_or(1.0);
            c.tags = open.tags.unwrap_or(self.tagset);
            let (id, scale) = (c.id, c.scale);
            if let Some(at) = self.torn_off_at(id, scale) {
                (open.position, open.pinned, open.minimized) = (Some(at), false, false);
            }
            self.tile_begin(self.clients[i].tags);
            let (spot, in_view) = self.new_window_spot(i);
            let mut spot = (spot.x, spot.y);
            let c = &mut self.clients[i];
            if let Some((pr, ptags, ppin, pmon, pscale)) = parent {
                c.scale = open.scale.unwrap_or(pscale);
                let (w, h) = (size.w as f64 * c.scale, size.h as f64 * c.scale);
                spot = (pr.loc.x + (pr.size.w - w) / 2.0, pr.loc.y + (pr.size.h - h) / 2.0);
                c.tags = open.tags.unwrap_or(ptags);
                if let Some(pp) = ppin {
                    open.pinned = true;
                    open.pin_mon = pmon;
                    if open.position.is_none() {
                        open.position = Some((pp.x + (pr.size.w - w) / 2.0, pp.y + (pr.size.h - h) / 2.0));
                    }
                }
            }
            if open.pinned && !c.fullscreen {
                // A pinned window's position is a screen position, on the monitor it opens on.
                let at = open.position.unwrap_or(vp.canvas_to_screen(spot));
                c.pin_mon = open.pin_mon.min(self.monitors.len().saturating_sub(1));
                c.pin = Some(at.into());
                c.canvas = vp.screen_to_canvas(at).into();
                c.tags = ALLTAGS;
            } else {
                let (x, y) = open.position.unwrap_or(spot);
                out_of_view = !in_view && open.position.is_none() && parent.is_none();
                c.canvas = crate::canvas::on_canvas((x.round(), y.round())).into();
            }
            match open.before {
                Some(before) => self.clients[i].maximized = Some(before),
                None if open.maximized == Some(true) => self.map_maximized(i, open.size),
                None => {}
            }
            if self.config.open_ms > 0.0 && !open.minimized && !self.clients[i].fullscreen {
                if !self.anim_running() {
                    self.begin_anim();
                }
                let c = &mut self.clients[i];
                c.fx = crate::client::Fx {
                    alpha: 0.0,
                    scale: self.config.open_scale,
                    fade_ms: self.config.open_ms,
                    ..crate::client::Fx::REST
                };
            }
            if open.minimized {
                self.stamps.minimized += 1;
                self.clients[i].minimized = self.stamps.minimized;
            }
        }
        if let Some(surface) = self.clients[i].surface() {
            for m in &self.monitors {
                let rect = Rectangle::from_size(m.size);
                output_update(&m.output, Some(rect), &surface);
            }
        }
        let id = self.clients[i].id;
        // It takes the keyboard unless a rule says not to, or it opened out of sight.
        if self.clients[i].open.focus != Some(false) && self.visible(&self.clients[i]) {
            self.focus_client(Some(id));
        } else {
            self.tuck_under_fullscreen(id);
        }
        if let Some(terminal) = swallower {
            self.swallow(terminal, id);
        }
        if first_map {
            if let Some(tab) = self.client_index(id).and_then(|i| self.clients[i].open.tab) {
                self.tab_restore(id, tab);
            }
            self.run_hook(crate::hooks::Hook::WindowOpen, self.client_index(id));
        }
        // You opened it, so you get to see it; one that did not take the keyboard is left where it is.
        if out_of_view && self.focus == Some(id) && self.hints.is_none() {
            let tiled = self.client_index(id).is_some_and(|i| self.tile_region(i).is_some());
            if !tiled {
                self.reveal(id);
            }
        }
        // A new window goes straight to its slot; the others glide to theirs.
        self.retile_all_with(if first_map { crate::tiling::Glide::InstantFor(id) } else { crate::tiling::Glide::Ease });
        if let Some(i) = self.client_index(id) {
            // Torn off: under the pointer, whatever a layout had in mind.
            if let Some(at) = self.torn_off_at(id, self.clients[i].scale) {
                self.clients[i].canvas = at.into();
                self.carry_begin();
            }
        }
        if self.focus == Some(id) && self.hints.is_none() && self.row_of(id).is_some() && self.carried() != Some(id) {
            self.reveal(id);
        }
        self.refresh_pointer();
        self.damage();
    }

    /// A client wants to be maximized, or not any more; before its first configure that is how it opens.
    fn maximize_asked(&mut self, surface: &ToplevelSurface, on: bool) {
        let Some(i) = self.client_by_surface(surface.wl_surface()) else { return };
        if surface.is_initial_configure_sent() {
            self.set_maximized(self.clients[i].id, on);
        } else {
            self.clients[i].open.maximized = Some(on);
        }
    }

    /// The window `i` is a dialog of, if any.
    pub fn parent_of(&self, i: usize) -> Option<usize> {
        let parent = match &self.clients[i].shell {
            Shell::Wayland(w) => w.toplevel()?.parent().and_then(|s| self.client_by_surface(&s)),
            Shell::X11(s) => {
                let id = s.is_transient_for()?;
                self.clients.iter().position(|c| c.x11().is_some_and(|x| x.window_id() == id))
            }
        };
        parent.filter(|&p| p != i && self.clients[p].mapped)
    }

    /// The client took its buffer back (a NULL attach): hide it until it maps again.
    fn unmap_client(&mut self, i: usize) {
        let id = self.clients[i].id;
        let next = self.focus_after(i);
        if let Some(i) = self.client_index(id) {
            self.clients[i].mapped = false;
        }
        self.is_gone(id, next);
    }
}

impl BufferHandler for Uwc {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl ShmHandler for Uwc {
    fn shm_state(&self) -> &ShmState {
        &self.globals.shm
    }
}

impl XdgShellHandler for Uwc {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.globals.xdg_shell
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let id = self.stamps.next_id;
        self.stamps.next_id += 1;
        let shell = Shell::Wayland(Window::new_wayland_window(surface));
        self.clients.push(UClient::new(id, shell, self.tagset()));
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        surface.with_pending_state(|s| s.geometry = positioner.get_geometry());
        self.menu_opened(surface.wl_surface());
        let _ = self.popups.track_popup(PopupKind::Xdg(surface));
    }

    fn reposition_request(&mut self, surface: PopupSurface, positioner: PositionerState, token: u32) {
        surface.with_pending_state(|s| {
            s.geometry = positioner.get_geometry();
            s.positioner = positioner;
        });
        surface.send_repositioned(token);
    }

    // A popup asked for a grab (a menu opened by a click): smithay's PopupGrab redirects keyboard
    // input to it and dismisses it when a press lands outside it (or its client), so the click that
    // closes a menu does not also focus or drag what is under it.
    fn grab(&mut self, surface: PopupSurface, _seat: wl_seat::WlSeat, serial: Serial) {
        // Its grab would take the keys typed into the lock screen.
        if self.is_locked() {
            return surface.send_popup_done();
        }
        let kind = PopupKind::Xdg(surface);
        let Ok(root) = smithay::desktop::find_popup_root_surface(&kind) else { return };
        let seat = self.seat.clone();
        match self.popups.grab_popup(crate::focus::KeyTarget::new(root, None), kind, &seat, serial) {
            Ok(grab) => {
                if let Some(kb) = seat.get_keyboard() {
                    kb.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
                }
                if let Some(ptr) = seat.get_pointer() {
                    ptr.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
                    // The menu's grab replaces that of the press that opened it.
                    self.buttons.held = None;
                }
            }
            Err(e) => tracing::warn!("popup grab: {e}"),
        }
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        if let Some(i) = self.client_by_surface(surface.wl_surface()) {
            self.remove_client(i);
        }
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        self.maximize_asked(&surface, true);
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        self.maximize_asked(&surface, false);
    }

    fn fullscreen_request(
        &mut self,
        surface: ToplevelSurface,
        _output: Option<smithay::reexports::wayland_server::protocol::wl_output::WlOutput>,
    ) {
        match self.client_by_surface(surface.wl_surface()) {
            Some(i) => self.fullscreen_asked(i),
            None => {
                surface.send_pending_configure();
            }
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        if let Some(i) = self.client_by_surface(surface.wl_surface()) {
            let id = self.clients[i].id;
            self.set_fullscreen(id, false);
        }
    }

    fn move_request(&mut self, surface: ToplevelSurface, _seat: wl_seat::WlSeat, _serial: Serial) {
        if !self.drag_asked(surface.wl_surface()) {
            return;
        }
        if let Some(i) = self.client_by_surface(surface.wl_surface()) {
            self.begin_move(i);
        }
        self.drag_answered();
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: wl_seat::WlSeat,
        _serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        if !self.drag_asked(surface.wl_surface()) {
            return;
        }
        if let Some(i) = self.client_by_surface(surface.wl_surface()) {
            self.begin_resize(i, crate::resize::Edges::of_xdg(edges));
        }
        self.drag_answered();
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        // `UWC_DEBUG_PANIC=1`: a window titled "uwc-debug-panic" panics here, inside a protocol handler,
        // to test that the session survives one (see `serve` in main.rs).
        if std::env::var_os("UWC_DEBUG_PANIC").is_some() {
            let title = with_states(surface.wl_surface(), |s| {
                s.data_map.get::<XdgToplevelSurfaceData>().and_then(|d| d.lock().ok().and_then(|d| d.title.clone()))
            });
            if title.as_deref() == Some("uwc-debug-panic") {
                panic!("uwc-debug-panic title");
            }
        }
        self.ipc.dirty = true;
    }

    fn app_id_changed(&mut self, _surface: ToplevelSurface) {
        self.ipc.dirty = true;
    }
}

impl XdgDecorationHandler for Uwc {
    // uwc has no client-side decorations to negotiate: windows get borders from the compositor.
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|s| s.decoration_mode = Some(DecoMode::ServerSide));
        // Asked before the first commit (foot does), it goes along with the first configure. One from here would take
        // the place of that, and the rules' `open { }` and the session would not be looked at.
        if toplevel.is_initial_configure_sent() {
            toplevel.send_configure();
        }
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: DecoMode) {
        toplevel.with_pending_state(|s| s.decoration_mode = Some(DecoMode::ServerSide));
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        self.request_mode(toplevel, DecoMode::ServerSide);
    }
}

impl SeatHandler for Uwc {
    type KeyboardFocus = crate::focus::KeyTarget;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Uwc> {
        &mut self.globals.seat
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&crate::focus::KeyTarget>) {
        let focused = focused.map(|t| &t.surface);
        let dh = &self.display_handle;
        let client = focused.and_then(|s| dh.get_client(s.id()).ok());
        set_data_device_focus(dh, seat, client);
        // Text input follows the keyboard focus, so the IME knows where its text goes.
        let ti = seat.text_input();
        ti.leave();
        ti.set_focus(focused.cloned());
        if focused.is_some() {
            ti.enter();
        }
        self.ipc.dirty = true;
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.pointer_look.status = image;
        self.redraw = true;
    }
}

impl SelectionHandler for Uwc {
    type SelectionUserData = ();

    // A wayland client took (or cleared) a selection: remember the owner and tell the X server,
    // so X clients see it.
    fn new_selection(&mut self, ty: SelectionTarget, source: Option<SelectionSource>, _seat: Seat<Self>) {
        self.x11.selection_owner[crate::xwayland::sel_idx(ty)] = if source.is_some() {
            crate::xwayland::SelectionOwner::Wayland
        } else {
            crate::xwayland::SelectionOwner::None
        };
        if let Some(xwm) = self.x11.wm.as_mut() {
            let _ = xwm.new_selection(ty, source.map(|s| s.mime_types()));
        }
    }

    // A wayland client reads an X11-owned selection: forward the request to the X server.
    fn send_selection(&mut self, ty: SelectionTarget, mime_type: String, fd: OwnedFd, _seat: Seat<Self>, _: &()) {
        if let Some(xwm) = self.x11.wm.as_mut() {
            let _ = xwm.send_selection(ty, mime_type, fd, self.loop_handle.clone());
        }
    }
}

impl PrimarySelectionHandler for Uwc {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.globals.primary_selection
    }
}

delegate_primary_selection!(Uwc);

impl DataDeviceHandler for Uwc {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.globals.data_device
    }
}

impl OutputHandler for Uwc {}

impl DmabufHandler for Uwc {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.buffers.dmabuf
    }

    fn dmabuf_imported(&mut self, _global: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        if self.backend.import_dmabuf(&dmabuf) {
            let _ = notifier.successful::<Uwc>();
        } else {
            notifier.failed();
        }
    }
}

impl smithay::wayland::xdg_toplevel_icon::XdgToplevelIconHandler for Uwc {}

delegate_alpha_modifier!(Uwc);
delegate_xdg_toplevel_icon!(Uwc);
delegate_compositor!(Uwc);
delegate_shm!(Uwc);
delegate_xdg_shell!(Uwc);
delegate_xdg_decoration!(Uwc);
delegate_seat!(Uwc);
delegate_data_device!(Uwc);
delegate_output!(Uwc);
delegate_dmabuf!(Uwc);
delegate_xdg_activation!(Uwc);
delegate_session_lock!(Uwc);
delegate_pointer_constraints!(Uwc);
delegate_relative_pointer!(Uwc);
delegate_xwayland_shell!(Uwc);
delegate_text_input_manager!(Uwc);
delegate_pointer_gestures!(Uwc);
delegate_input_method_manager!(Uwc);
delegate_idle_notify!(Uwc);
delegate_idle_inhibit!(Uwc);
