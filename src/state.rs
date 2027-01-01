//! Compositor state: `Uwc`, which owns everything, and the window list. Protocol handlers live in `handlers.rs`,
//! input in `input.rs`, drawing in `render.rs`, the control socket in `ipc.rs`; see docs/HACKING.md for the rest.

use std::{cell::RefCell, ffi::OsString, rc::Rc, sync::Arc, time::Instant};

use smithay::{
    backend::renderer::element::Id,
    desktop::PopupManager,
    input::{keyboard::KeyboardHandle, pointer::PointerHandle, Seat, SeatState},
    reexports::{
        calloop::{
            timer::{TimeoutAction, Timer},
            LoopHandle, LoopSignal,
        },
        wayland_server::{
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::wl_surface::WlSurface,
            Display, DisplayHandle,
        },
    },
    utils::{Logical, Point, Rectangle, Size},
    wayland::{compositor::CompositorClientState, socket::ListeningSocketSource},
};

use crate::{
    backend::Backend,
    canvas::{Viewport, ALLTAGS},
    client::{Client, Shell},
    config::Config,
    drag::Drag,
    ipc::Ipc,
    monitors::Monitor,
};

#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
    /// Set for clients that connected through a `wp_security_context_v1` socket (sandboxed apps).
    pub security: Option<smithay::wayland::security_context::SecurityContext>,
}

impl ClientData for ClientState {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

/// Ids of the drawn elements there is only one of.
pub struct Ids {
    /// The rect behind a fullscreen window (`fullscreen-bg`).
    pub fullscreen_bg: Id,
}

/// Numbers that only go up.
pub struct Stamps {
    pub next_id: u32,
    /// How often a window got the keyboard.
    pub uses: u64,
    /// Counts minimize calls, so the newest minimized window comes back first.
    pub minimized: u32,
}

pub struct Uwc {
    /// smithay's state for the protocols it speaks for us.
    pub globals: crate::globals::Globals,
    pub x11: crate::xwayland::X11,
    pub idle: crate::idle::Idle,
    pub captures: crate::capture::Captures,
    pub buffers: crate::sync::Buffers,
    pub session: crate::session::Remembered,
    pub config_file: crate::config::ConfigFile,
    pub pointer_look: crate::cursor::Look,
    pub drag: crate::drag::Dragging,
    pub buttons: crate::held::Buttons,
    pub coast: crate::coast::Coast,
    pub kb: crate::kblayout::KbLayout,
    pub ghosts: crate::ghosts::Ghosts,
    pub shortcuts: crate::shortcuts::Shortcuts,
    pub shaders: crate::deco::UserShaders,
    pub color: crate::color_management::ColorManagement,
    pub blur: crate::blur::Blur,
    pub backdrop: crate::backdrop::Backdrop,
    pub zones: crate::zones::Zones,
    pub pacing: crate::presentation::Pacing,
    pub away: crate::monitors::Away,
    pub outputs: crate::output_management::Outputs,
    pub dnd: crate::dnd::Dnd,
    pub ids: Ids,
    pub stamps: Stamps,

    pub start_time: Instant,
    pub extras: crate::extras::Extras,
    pub display_handle: DisplayHandle,
    pub loop_handle: LoopHandle<'static, Uwc>,
    pub loop_signal: LoopSignal,
    pub socket_name: OsString,

    pub popups: PopupManager,
    pub seat: Seat<Uwc>,
    pub workspaces: crate::workspace::WorkspaceState,
    pub toplevels: crate::toplevels::ForeignToplevels,
    /// ext-session-lock-v1 (lock screen clients).
    pub session_lock: crate::sessionlock::SessionLock,
    /// The IME's popups (candidate lists), drawn on top.
    pub ime_popups: Vec<smithay::wayland::input_method::PopupSurface>,
    /// The layer surface that has the keyboard (a launcher, a lock screen), over any window focus.
    pub layer_focus: Option<WlSurface>,
    pub backend: Backend,

    pub config: Config,
    pub notices: crate::notice::Notices,
    pub marks: crate::marks::Marks,

    /// Bottom to top.
    pub clients: Vec<Client>,
    pub focus: Option<u32>,
    /// The tags and the views when it was last looked at whether that is on the screen (focus.rs).
    pub focus_seen: (u32, Vec<Viewport>),
    /// The monitors. Each is another camera onto the one canvas, with its own view of every tag, somewhere
    /// in the global input space (monitors.rs).
    pub monitors: Vec<Monitor>,
    /// The monitor the pointer is on: where view actions (pan, zoom, overview, bookmarks) apply.
    pub cur: usize,
    /// The tags in use (shared by all monitors) and the ones shown before.
    pub tagset: u32,
    pub prev_tagset: u32,
    /// Pointer position in the global input space (logical px).
    pub cursor: Point<f64, Logical>,
    /// The window switcher, while it is up.
    pub switcher: Option<crate::switcher::Switcher>,
    /// The app-id `toggle-app` last started a program for.
    pub app_started: Option<(String, Instant)>,
    /// Scrolling that has not come to a whole notch yet (wheel.rs).
    pub scrolled: crate::wheel::Scrolled,
    /// See `turn_changed`.
    pub touched: bool,
    /// The touchpad gesture in progress, when it is ours.
    pub gesture: Option<crate::config::Gesture>,
    pub hot: crate::hotzones::HotState,
    /// Each tag's tiling layout (tiling.rs).
    pub tiling: crate::tiling::Tiling,
    /// Which windows share a frame.
    pub tabs: crate::tabs::Tabs,
    /// Hint mode (`jump-hints`) while it is up.
    pub hints: Option<crate::hints::Hints>,
    pub touch: crate::touch::TouchState,
    pub pen: Option<crate::tablet::Pen>,
    /// Which keys uwc took, what repeats, and the key mode (keys.rs).
    pub keys: crate::keys::Keys,
    /// Whoever waits for `pick-window`: an IPC connection (pick.rs).
    pub picking: Option<u32>,
    /// And for `pick-button`, over which window.
    pub picking_button: Option<(u32, u32)>,
    /// Bumped on anything that changes how decorations look, so the damage tracker redraws them.
    pub deco_commit: smithay::backend::renderer::utils::CommitCounter,
    /// Set by anything that needs a new frame.
    pub redraw: bool,
    pub pictures: crate::picture::Pictures,
    /// Set while drawing a frame that is part of an animation: the backend asks for the next one.
    pub animating: bool,
    /// When the eased view move last stepped.
    pub anim_stepped: Instant,
    pub timing: crate::timing::Timing,
    pub decos: RefCell<crate::rules::DecoCache>,
    pub ipc: Ipc,
}

impl Uwc {
    pub fn new(
        display: Display<Uwc>,
        loop_handle: LoopHandle<'static, Uwc>,
        loop_signal: LoopSignal,
        config: Config,
        config_path: Option<std::path::PathBuf>,
    ) -> anyhow::Result<Uwc> {
        let dh = display.handle();
        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(&dh, "seat0");
        seat.add_keyboard(Default::default(), 200, 25)?;
        seat.add_pointer();
        seat.add_touch();

        let socket_name = Self::init_socket(&loop_handle)?;

        // The display itself is polled by the event loop so clients' requests are dispatched.
        loop_handle
            .insert_source(
                calloop::generic::Generic::new(display, calloop::Interest::READ, calloop::Mode::Level),
                |_, display, state| {
                    // Safety: the display is not dropped while it is being dispatched.
                    let display = unsafe { display.get_mut() };
                    dispatch_surviving_panics(display, state);
                    Ok(calloop::PostAction::Continue)
                },
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;

        let ipc = Ipc::new(&loop_handle, &socket_name)?;
        crate::virtual_pointer::create_global(&dh);
        Uwc::bg_effect_new(&dh);
        Uwc::gamma_new(&dh);
        Uwc::output_power_new(&dh);
        Uwc::pointer_warp_new(&dh);
        Uwc::tearing_new(&dh);
        Uwc::color_management_new(&dh);
        Uwc::global_shortcuts_new(&dh);
        Uwc::toplevel_drag_new(&dh);
        let globals = crate::globals::Globals::new(&dh, seat_state);
        let extras = crate::extras::Extras::new(&dh, &globals.primary_selection);

        crate::output_management::create_global(&dh);

        Ok(Uwc {
            x11: Default::default(),
            idle: crate::idle::Idle::new(&dh, loop_handle.clone()),
            captures: crate::capture::Captures::new(&dh),
            buffers: Default::default(),
            session: Default::default(),
            config_file: crate::config::ConfigFile {
                path: config_path,
                error: None,
                rev: 1,
                ipc_rules: Vec::new(),
                monitors: config.monitors.list.clone(),
                watch: Default::default(),
                unused_timer: false,
            },
            pointer_look: crate::cursor::Look::new(&config),
            drag: Default::default(),
            buttons: Default::default(),
            coast: Default::default(),
            kb: Default::default(),
            ghosts: Default::default(),
            shortcuts: Default::default(),
            color: Default::default(),
            shaders: Default::default(),
            blur: Default::default(),
            backdrop: Default::default(),
            zones: Default::default(),
            pacing: Default::default(),
            away: Default::default(),
            outputs: Default::default(),
            dnd: Default::default(),
            ids: Ids { fullscreen_bg: Id::new() },
            stamps: Stamps { next_id: 1, uses: 0, minimized: 0 },
            globals,
            start_time: Instant::now(),
            extras,
            popups: PopupManager::default(),
            workspaces: crate::workspace::WorkspaceState::new(&dh),
            toplevels: crate::toplevels::ForeignToplevels::new(&dh),
            session_lock: crate::sessionlock::SessionLock::new(&dh),
            ime_popups: Vec::new(),
            layer_focus: None,
            backend: Backend::None,
            switcher: None,
            app_started: None,
            touched: true,
            scrolled: Default::default(),
            seat,
            display_handle: dh.clone(),
            loop_handle,
            loop_signal,
            socket_name,
            config,
            notices: Default::default(),
            marks: Default::default(),
            clients: Vec::new(),
            focus: None,
            focus_seen: Default::default(),
            monitors: Vec::new(),
            cur: 0,
            tagset: 1,
            prev_tagset: 1,
            cursor: (0.0, 0.0).into(),
            gesture: None,
            hot: Default::default(),
            tiling: Default::default(),
            tabs: Default::default(),
            hints: None,
            touch: Default::default(),
            pen: None,
            keys: Default::default(),
            picking: None,
            picking_button: None,
            deco_commit: Default::default(),
            redraw: true,
            pictures: Default::default(),
            animating: false,
            anim_stepped: Instant::now(),
            timing: Default::default(),
            decos: Default::default(),
            ipc,
        })
    }

    fn init_socket(handle: &LoopHandle<'static, Uwc>) -> anyhow::Result<OsString> {
        let source = ListeningSocketSource::new_auto()?;
        let name = source.socket_name().to_os_string();
        handle
            .insert_source(source, |stream, _, state| {
                if let Err(e) = state.display_handle.insert_client(stream, Arc::new(ClientState::default())) {
                    tracing::warn!("rejecting client: {e}");
                }
            })
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(name)
    }

    pub fn keyboard(&self) -> KeyboardHandle<Uwc> {
        self.seat.get_keyboard().unwrap()
    }

    pub fn pointer(&self) -> PointerHandle<Uwc> {
        self.seat.get_pointer().unwrap()
    }

    pub fn damage(&mut self) {
        self.redraw = true;
        self.ipc.dirty = true;
    }

    /// Whether anything happened this turn of the event loop that the lists other programs keep, the scales and the
    /// idle state could follow from: a request, a change, a frame. A pointer that only moves is not worth going
    /// through every window for, a thousand times a second.
    pub fn turn_changed(&mut self) -> bool {
        std::mem::take(&mut self.touched) || self.ipc.dirty
    }

    // ---- monitor / viewport -------------------------------------------------------------

    /// The monitor that shows a window: the one it is pinned or fullscreened to, else one whose view has its centre on
    /// screen. Views can overlap, and do when nothing was panned yet: then it is the monitor in use, so that what you
    /// do with a window happens where you are.
    pub fn mon_of(&self, c: &Client) -> usize {
        self.mon_of_from(c, self.cur)
    }

    /// The same whichever monitor is in use: for what its program is told, which should not change with every step of
    /// the pointer.
    pub fn steady_mon_of(&self, c: &Client) -> usize {
        self.mon_of_from(c, 0)
    }

    /// The monitor that shows it: `first` if that does.
    fn mon_of_from(&self, c: &Client, first: usize) -> usize {
        if c.fullscreen {
            return c.fs_mon;
        }
        if c.pin.is_some() {
            return c.pin_mon;
        }
        std::iter::once(first).chain(0..self.monitors.len()).find(|m| self.has_centre(*m, c)).unwrap_or(self.cur)
    }

    /// The view of monitor `m` has the centre of a window on the canvas on screen.
    pub fn has_centre(&self, m: usize, c: &Client) -> bool {
        let r = c.rect();
        let centre = (r.loc.x + r.size.w / 2.0, r.loc.y + r.size.h / 2.0);
        self.monitors.get(m).is_some_and(|mon| {
            let (x, y) = mon.viewport(self.tagset).canvas_to_screen(centre);
            x >= 0.0 && y >= 0.0 && x < mon.size.w as f64 && y < mon.size.h as f64
        })
    }

    pub fn viewport(&self) -> Viewport {
        self.viewport_of(self.cur)
    }

    pub fn viewport_of(&self, m: usize) -> Viewport {
        self.monitors.get(m).map(|x| x.viewport(self.tagset)).unwrap_or_default()
    }

    /// The view an eased move is heading for (what IPC reports and relative moves build on).
    pub fn target_viewport_of(&self, m: usize) -> Viewport {
        self.monitors.get(m).map(|x| x.target_viewport(self.tagset)).unwrap_or_default()
    }

    /// The cursor monitor's size: the screen view actions and window placements work with.
    pub fn screen_size(&self) -> (f64, f64) {
        self.screen_size_of(self.cur)
    }

    pub fn screen_size_of(&self, m: usize) -> (f64, f64) {
        self.monitors.get(m).map(|m| (m.size.w as f64, m.size.h as f64)).unwrap_or((1280.0, 720.0))
    }

    /// The part of the canvas monitor `m` shows.
    pub fn shown_on(&self, m: usize) -> Rectangle<f64, Logical> {
        let ((w, h), v) = (self.screen_size_of(m), self.viewport_of(m));
        Rectangle::new(v.screen_to_canvas((0.0, 0.0)).into(), (w / v.zoom, h / v.zoom).into())
    }

    /// Where monitor `m` sits in the global input space.
    pub fn origin_of(&self, m: usize) -> Point<f64, Logical> {
        self.monitors.get(m).map(|x| x.origin).unwrap_or((0.0, 0.0).into())
    }

    // ---- windows ------------------------------------------------------------------------

    pub fn client_index(&self, id: u32) -> Option<usize> {
        self.clients.iter().position(|c| c.id == id)
    }

    pub fn client_by_surface(&self, s: &WlSurface) -> Option<usize> {
        self.clients.iter().position(|c| c.surface().as_ref() == Some(s))
    }

    pub fn close_client(&mut self, id: u32) {
        if let Some(i) = self.client_index(id) {
            // The last frame for the fade-out: the client may destroy its surface before its
            // toplevel, leaving nothing to capture when the destroy arrives.
            if let Some(g) = self.closing_ghost(i) {
                self.ghosts.pending.insert(id, g);
            }
            match &self.clients[i].shell {
                Shell::Wayland(w) => {
                    if let Some(t) = w.toplevel() {
                        t.send_close();
                    }
                }
                Shell::X11(s) => {
                    let _ = s.close();
                }
            }
        }
    }

    /// Take a client out of the list: keep its last frame for the fade-out, hand focus to what
    /// is left on top, and end a drag it was part of.
    pub fn remove_client(&mut self, i: usize) {
        if self.clients[i].ever_mapped {
            self.run_hook(crate::hooks::Hook::WindowClose, Some(i));
        }
        // Keep the last frame to fade out over close-ms: the one captured when the close was
        // asked for, else one captured now if the surface is still alive (skipped without a
        // renderer, so closing stays instant headless).
        let idle = !self.anim_running();
        let g = self.ghosts.pending.remove(&self.clients[i].id).or_else(|| self.closing_ghost(i));
        if let Some(g) = g {
            self.ghosts.fading.push(g);
            if idle {
                self.begin_anim();
            }
            self.damage();
        }
        let id = self.clients[i].id;
        let next = self.focus_after(i);
        if let Some(i) = self.client_index(id) {
            self.clients.remove(i);
        }
        self.is_gone(id, next);
    }

    /// Window `id` closed, or hid itself.
    pub fn is_gone(&mut self, id: u32, next: Option<u32>) {
        self.export_on_close(id);
        self.switch_forget(id);
        let focused = self.focus == Some(id);
        if focused {
            self.focus = None;
            self.focus_client(next);
        }
        if let Some(
            Drag::Move { id: d, .. }
            | Drag::Resize { id: d, .. }
            | Drag::TileResize { id: d, .. }
            | Drag::Tab { id: d, .. },
        ) = self.drag.what
        {
            if d == id {
                self.drag.what = None;
                // Whoever got the press gets the release: the program, or nobody.
                let from_client = std::mem::take(&mut self.drag.from_client);
                self.buttons.consumed |= !from_client && !self.drag.by_finger;
            }
        }
        self.carry_forget(id);
        self.retile_all();
        // The rest of a row closed up; the view should not be left past its end.
        if let Some(next) = next.filter(|&n| focused && self.row_of(n).is_some()) {
            self.reveal(next);
        }
        self.refresh_pointer();
        self.damage();
    }

    /// Move a window to canvas position `x`, `y`. A pinned window goes where that is on screen now.
    pub fn move_client(&mut self, id: u32, x: f64, y: f64) {
        let (x, y) = crate::canvas::on_canvas((x, y));
        if let Some(i) = self.client_index(id) {
            if self.clients[i].pin.is_some() {
                let s = self.viewport().canvas_to_screen((x, y));
                self.clients[i].pin = Some(s.into());
            }
            self.clients[i].canvas = (x, y).into();
            self.clients[i].anchor = None;
            self.refresh_pointer();
            self.damage();
        }
    }

    /// `move_client`, but the window glides there over `move-ms` (keys and IPC; drags are instant).
    pub fn move_client_eased(&mut self, id: u32, x: f64, y: f64) {
        let Some(i) = self.client_index(id) else { return };
        let idle = !self.anim_running();
        // Where it is drawn now, in the space `fx.off` is in: canvas px, or screen px when pinned.
        let before =
            self.clients[i].pin.map(|p| (p.x, p.y)).unwrap_or((self.clients[i].canvas.x, self.clients[i].canvas.y));
        self.move_client(id, x, y);
        let c = &mut self.clients[i];
        let after = c.pin.map(|p| (p.x, p.y)).unwrap_or((c.canvas.x, c.canvas.y));
        if self.config.move_ms > 0.0 && !c.fullscreen && before != after {
            c.fx.off = (c.fx.off.0 + before.0 - after.0, c.fx.off.1 + before.1 - after.1);
            c.fx.move_ms = self.config.move_ms;
            if idle {
                self.begin_anim();
            }
            self.damage();
        }
    }

    pub fn resize_client(&mut self, id: u32, w: i32, h: i32) {
        if let Some(i) = self.client_index(id) {
            match &self.clients[i].shell {
                Shell::Wayland(win) => {
                    if let Some(t) = win.toplevel() {
                        t.with_pending_state(|s| s.size = Some((w.max(50), h.max(30)).into()));
                        t.send_pending_configure();
                    }
                }
                // The X11 window is told its new X geometry: its screen position and the size.
                Shell::X11(s) => {
                    let c = &self.clients[i];
                    let at = self.x11_screen_pos(c);
                    let _ = s.configure(Rectangle::new(at, Size::from((w.max(50), h.max(30)))));
                }
            }
        }
    }

    /// Re-send the pointer position so focus follows what is under it after the scene moved.
    pub fn refresh_pointer(&mut self) {
        let t = self.start_time.elapsed().as_millis() as u32;
        self.pointer_motion_to(self.cursor, t);
    }

    // ---- tags ---------------------------------------------------------------------------

    /// After a panic in a handler: drop what was half done (drags, gestures, hint mode, held
    /// touches) so the next event starts clean, and redraw.
    pub fn recover_after_panic(&mut self) {
        self.drag.what = None;
        self.gesture = None;
        self.coast.fling = None;
        self.drag.in_motion = false;
        self.captures.drawing = false;
        self.decos.get_mut().end();
        self.carry_reset();
        self.buttons.consumed = false;
        self.drag.from_client = false;
        self.hints_cancel();
        self.keys_reset();
        self.touch_cancel();
        self.buttons.held = None;
        self.pen_away(self.start_time.elapsed().as_millis() as u32);
        self.damage();
    }

    // ---- pin, minimize, fullscreen -------------------------------------------------------------

    /// Pin (keep on screen while the view moves, unzoomed, on every tag) or unpin, as in uwm.
    /// A fullscreen window cannot be pinned.
    pub fn set_pinned(&mut self, id: u32, on: bool) {
        let Some(i) = self.client_index(id) else { return };
        if self.clients[i].fullscreen || self.clients[i].pin.is_some() == on {
            return;
        }
        self.forget_maximized(id);
        let ts = self.tagset();
        let cur = self.cur;
        let vp = self.viewport();
        let pin_vp = self.viewport_of(self.clients[i].pin_mon);
        let c = &mut self.clients[i];
        c.anchor = None;
        if on {
            // Pinned to the monitor it is on when pinned; the spot is that monitor's screen px.
            c.pin_mon = cur;
            c.pin = Some(vp.canvas_to_screen((c.canvas.x, c.canvas.y)).into());
            c.tags = ALLTAGS;
        } else {
            let p = c.pin.take().unwrap();
            c.canvas = pin_vp.screen_to_canvas((p.x, p.y)).into();
            c.tags = ts;
        }
        self.focus_client(Some(id));
        self.retile_all();
        self.refresh_pointer();
        self.damage();
    }

    /// Hide a window until it is restored (the scratchpad), or bring it back where you are.
    pub fn set_minimized(&mut self, id: u32, on: bool) {
        self.tab_show(id);
        let Some(i) = self.client_index(id) else { return };
        if (self.clients[i].minimized != 0) == on || !self.clients[i].mapped {
            return;
        }
        if on {
            if self.clients[i].fullscreen {
                self.set_fullscreen(id, false);
            }
            self.stamps.minimized += 1;
            self.clients[i].minimized = self.stamps.minimized;
            if self.focus == Some(id) {
                let top = self.topmost(None);
                self.focus_client(top);
            }
            self.retile_all();
            self.refresh_pointer();
            self.damage();
        } else {
            (self.clients[i].minimized, self.clients[i].swallowed_by) = (0, None);
            if self.clients[i].pin.is_none() {
                self.clients[i].tags = self.tagset();
            }
            self.retile_all();
            self.focus_and_reveal(id);
            self.damage();
        }
    }

    /// Bring back the window minimized last.
    pub fn restore_newest(&mut self) {
        if let Some(id) = self.clients.iter().filter(|c| c.minimized != 0).max_by_key(|c| c.minimized).map(|c| c.id) {
            self.set_minimized(id, false);
        }
    }

    // ---- actions ------------------------------------------------------------------------

    /// What rules see of a window, and its decoration: the options with every fitting rule applied
    /// (the file's rules, then those added over IPC).
    pub fn deco_for(&self, c: &Client) -> Rc<crate::rules::Deco> {
        if let Some(deco) = self.decos.borrow().get(c.id) {
            return deco;
        }
        let (app_id, title) = (c.app_id(), c.title());
        let f = self.facts(c, &app_id, &title);
        let rules: Vec<&crate::rules::Rule> = self.config.rules.iter().chain(&self.config_file.ipc_rules).collect();
        // Without a gap around it a maximized window reaches the edges: no border or round corners to leave some of them
        // bare. (A rule for maximized windows can still give it those.)
        let mut base = std::borrow::Cow::Borrowed(&self.config.deco);
        if f.maximized && self.config.maximize_gap == 0.0 {
            let base = base.to_mut();
            (base.border_width, base.corner_radius) = Default::default();
        }
        let deco = Rc::new(crate::rules::resolve_deco(&base, &rules, &f, &self.config.vars));
        self.decos.borrow_mut().put(c.id, &deco);
        deco
    }

    pub fn facts<'a>(&self, c: &Client, app_id: &'a str, title: &'a str) -> crate::rules::Facts<'a> {
        crate::rules::Facts {
            app_id,
            title,
            tags: c.tags,
            focused: self.focus == Some(c.id),
            pinned: c.pin.is_some(),
            fullscreen: c.fullscreen,
            maximized: c.maximized.is_some(),
            above: c.above,
            widget: c.widget,
            urgent: c.urgent,
            unused: if self.focus == Some(c.id) { 0.0 } else { c.left.elapsed().as_secs_f64() },
        }
    }

    /// Has windows looked at now and then, if a rule is about how long they went without use.
    pub fn unused_watch(&mut self) {
        if self.config_file.unused_timer || self.unused_waits().next().is_none() {
            return;
        }
        let every = std::time::Duration::from_millis(500);
        let mut last = Instant::now();
        let look = move |_: Instant, (): &mut (), state: &mut Uwc| {
            state.unused_check(std::mem::replace(&mut last, Instant::now()).elapsed().as_secs_f64());
            if state.unused_waits().next().is_none() {
                state.config_file.unused_timer = false;
                return TimeoutAction::Drop;
            }
            TimeoutAction::ToDuration(every)
        };
        self.config_file.unused_timer = self.loop_handle.insert_source(Timer::from_duration(every), look).is_ok();
    }

    /// The times that the rules have, in seconds.
    fn unused_waits(&self) -> impl Iterator<Item = f64> + '_ {
        self.config.rules.iter().chain(&self.config_file.ipc_rules).flat_map(crate::rules::Rule::waits)
    }

    /// Whether a window went without use for as long as a rule is about, in the last `dt` seconds.
    fn unused_check(&mut self, dt: f64) {
        let waits: Vec<f64> = self.unused_waits().collect();
        let now = |c: &Client| {
            let unused = c.left.elapsed().as_secs_f64();
            self.focus != Some(c.id) && waits.iter().any(|w| (unused - dt..=unused).contains(w))
        };
        if self.clients.iter().any(now) {
            self.deco_commit.increment();
            self.damage();
        }
    }

    // ---- config -------------------------------------------------------------------------

    pub fn reload_config(&mut self) -> Result<(), String> {
        // (Before it is read: what is changed meanwhile is a change.)
        self.config_watch();
        let (config, wrong) = Config::load_what_works(self.config_file.path.as_deref());
        // (Those of one that is not taken too: what is wrong with it may be in a file that was only just included.)
        self.config_watch_too(&config.files);
        if !wrong.is_empty() {
            let wrong = wrong.join("\n");
            tracing::warn!("config rejected: {wrong}");
            self.config_file.error = Some(wrong.clone());
            self.damage();
            return Err(wrong);
        }
        let before = std::mem::replace(&mut self.config, config);
        // A mode that is gone could not be left with the keys it had.
        self.keys_reset();
        self.config_file.ipc_rules.clear();
        self.config.monitors.learn_from(&before.monitors);
        self.hdr_keep(&before);
        // Shader files may have changed (saving one is what reloaded the config).
        self.shaders.programs.clear();
        self.shaders.errors.clear();
        self.pictures_refresh();
        self.apply_input_config(Some(before.keyboard.clone()));
        self.pointer_look.theme.configure(&self.config.cursor_theme, self.config.cursor_size);
        self.monitor_config_changed();
        self.config_file.error = None;
        self.config_file.rev += 1;
        self.deco_commit.increment();
        self.tile_begin_again(&before.tag_looks);
        self.retile_all();
        self.zoom_option();
        self.damage();
        Ok(())
    }
}

/// Dispatch the clients' requests. A panic in a protocol handler unwinds out of `dispatch_clients` (uwc uses
/// the pure Rust wayland backend, see Cargo.toml), leaving the requests that client had sent after the
/// guilty one buffered in the backend: the socket is empty, so nothing would wake the loop for them and the
/// client would hang waiting for its reply. So after a panic every client is dispatched again, then the panic
/// goes on to `serve` (main.rs), which counts it and drops the half-done state.
fn dispatch_surviving_panics(display: &mut Display<Uwc>, state: &mut Uwc) {
    use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
    state.touched = true;
    let Err(first) = catch_unwind(AssertUnwindSafe(|| display.dispatch_clients(state).unwrap())) else {
        return;
    };
    state.recover_after_panic();
    // A bounded number of rounds: each one that panics again has used up a request, but a client could
    // send a lot of them.
    for _ in 0..16 {
        let mut ids = Vec::new();
        display.backend().handle().with_all_clients(|id| ids.push(id));
        let mut more = false;
        for id in ids {
            match catch_unwind(AssertUnwindSafe(|| display.backend().dispatch_single_client(state, id))) {
                Ok(Ok(n)) => more |= n > 0,
                Ok(Err(_)) => {}
                Err(_) => {
                    state.recover_after_panic();
                    more = true;
                }
            }
        }
        if !more {
            break;
        }
    }
    resume_unwind(first);
}
