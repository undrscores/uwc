//! Compositor state: the window list, tags, viewport, focus. Protocol handlers live in `handlers.rs`,
//! input in `input.rs`, drawing in `render.rs`, the control socket in `ipc.rs`.

use std::{ffi::OsString, sync::Arc, time::Instant};

use smithay::{
    backend::renderer::element::Id,
    desktop::{PopupManager, Window},
    input::{keyboard::KeyboardHandle, pointer::PointerHandle, Seat, SeatState},
    output::Output,
    reexports::{
        calloop::{LoopHandle, LoopSignal},
        wayland_protocols_wlr::output_power_management::v1::server::zwlr_output_power_v1::ZwlrOutputPowerV1,
        wayland_server::{
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::wl_surface::WlSurface,
            Display, DisplayHandle, Resource,
        },
    },
    utils::{Logical, Point, Rectangle, Size},
    wayland::{compositor::CompositorClientState, socket::ListeningSocketSource},
};

use crate::{
    backend::Backend,
    canvas::{lowest_tag, Viewport, ALLTAGS, TAGCOUNT},
    config::{Action, Config, Dir},
    drag::Drag,
    ipc::Ipc,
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

/// How a window is drawn right now compared with where it rests: opacity and size factors and a
/// canvas offset, easing back to `Fx::REST` (so it never touches `canvas`, which clients and IPC
/// see). Driven by `Uwc::step_animations`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fx {
    pub alpha: f64,
    pub scale: f64,
    pub off: (f64, f64),
    /// How fast `scale` and `off` change, per second (`bounce`: a spring does not stop when it gets there).
    pub scale_v: f64,
    pub off_v: (f64, f64),
    /// How long the fade/grow and the glide take, as configured when they started.
    pub fade_ms: f64,
    pub move_ms: f64,
    /// Focus crossfade (`focus-ms`): 1 = settled on the current focus, 0 = just changed, with the
    /// configured duration alongside.
    pub focus_fade: f64,
    pub focus_ms: f64,
}

impl Fx {
    pub const REST: Fx = Fx {
        alpha: 1.0,
        scale: 1.0,
        off: (0.0, 0.0),
        scale_v: 0.0,
        off_v: (0.0, 0.0),
        fade_ms: 0.0,
        move_ms: 0.0,
        focus_fade: 1.0,
        focus_ms: 0.0,
    };

    pub fn at_rest(&self) -> bool {
        self.alpha == 1.0 && self.scale == 1.0 && self.off == (0.0, 0.0) && self.focus_fade == 1.0
    }
}

/// What a client is: a Wayland xdg-shell toplevel, or an X11 window through Xwayland.
#[derive(Clone)]
pub enum Shell {
    Wayland(Window),
    /// Boxed: an X11Surface is far larger than a Wayland window handle.
    X11(Box<smithay::xwayland::xwm::X11Surface>),
}

/// A toplevel window and where it sits on the canvas.
pub struct Client {
    pub id: u32,
    pub shell: Shell,
    /// Top-left of the window geometry in canvas px (what clients are told and IPC reports).
    pub canvas: Point<f64, Logical>,
    pub tags: u32,
    /// False until the client has committed a first buffer.
    pub mapped: bool,
    /// True once it has mapped (a window that hides itself maps again where it was).
    pub ever_mapped: bool,
    /// Wants attention (set by xdg-activation once that exists).
    pub urgent: bool,
    /// Pinned: the window's screen position (geometry top-left, logical px) on `pin_mon`. It stays
    /// there while the view moves, is not zoomed and is shown on every tag.
    pub pin: Option<Point<f64, Logical>>,
    pub pin_mon: usize,
    pub fullscreen: bool,
    /// It thinks it is fullscreen, in its window (windowed.rs).
    pub windowed: bool,
    /// Kept above the other windows.
    pub above: bool,
    /// Part of the canvas rather than a window on it (widgets.rs).
    pub widget: bool,
    pub title_drawn: crate::titles::Title,
    /// Which monitor a fullscreen window covers (its own screen).
    pub fs_mon: usize,
    /// The size to go back to when leaving fullscreen.
    pub prev_size: Option<Size<i32, Logical>>,
    /// Minimized (the scratchpad): 0 = no, else the order it was hidden in (newest highest).
    pub minimized: u32,
    /// Minimized because this window, of a program started from it, has its place (swallow.rs).
    pub swallowed_by: Option<u32>,
    /// It drew something and was not told yet that it was shown (frames.rs).
    pub waiting: bool,
    /// Kept out of the tiling layouts (tiling.rs): by a rule, `toggle-float`, or being moved by hand.
    pub floating: bool,
    /// Its announced (min, max) size, 0 = none; read at every commit.
    pub limits: crate::tiling::Limits,
    /// What a resize by its left or top side keeps in place (resize.rs).
    pub anchor: Option<crate::resize::Anchor>,
    /// Maximized, and what it goes back to (maximize.rs).
    pub maximized: Option<crate::maximize::Maximized>,
    /// The size it showed it needs when it drew bigger than the slot it was told.
    pub tile_min: (i32, i32),
    /// The size its layout last asked for.
    pub tile_want: Option<(i32, i32)>,
    /// What the rules' `open { }` blocks said, decided at the first configure, used when it maps.
    pub open: crate::rules::Open,
    /// The window's own scale on the canvas (1 = normal), on top of the view's zoom.
    pub scale: f64,
    /// Open, move and tag-switch animation state (drawing only).
    pub fx: Fx,
    /// When it last got the keyboard, as a number that counts up (`Uwc::uses`); 0 = never.
    pub used: u64,
    /// Counts the window's commits (new content), for captures that wait for damage.
    pub commits: u64,
    /// The render scale it was last told (fractional scale / preferred buffer scale).
    pub sent_scale: Option<f64>,
    /// Ids for the four border rects, stable so the damage tracker can tell frames apart.
    pub border_ids: [Id; 4],
    /// Ids for the dim, backdrop, border and shadow shader elements.
    pub deco_ids: [Id; 4],
    /// The icon the client set over xdg-toplevel-icon-v1: a stock icon name, and/or pixel data
    /// written to a PAM file under the cache dir (path here); `icon_hash` is what was written.
    pub icon_name: Option<String>,
    pub icon_path: Option<std::path::PathBuf>,
    pub icon_hash: u64,
}

impl Client {
    pub fn size(&self) -> Size<i32, Logical> {
        match &self.shell {
            Shell::Wayland(w) => w.geometry().size,
            Shell::X11(s) => s.geometry().size,
        }
    }

    pub fn toplevel(&self) -> Option<&smithay::wayland::shell::xdg::ToplevelSurface> {
        match &self.shell {
            Shell::Wayland(w) => w.toplevel(),
            Shell::X11(_) => None,
        }
    }

    /// The X11 window, when this client is one.
    pub fn x11(&self) -> Option<&smithay::xwayland::xwm::X11Surface> {
        match &self.shell {
            Shell::X11(s) => Some(s),
            Shell::Wayland(_) => None,
        }
    }

    /// The window's footprint on the canvas: its size times its own scale.
    pub fn rect(&self) -> Rectangle<f64, Logical> {
        let s = self.size();
        Rectangle::new(self.canvas, (s.w as f64 * self.scale, s.h as f64 * self.scale).into())
    }

    /// The surface the client draws with. An X11 window that only renders into pixmaps (an
    /// ancient X app) has none and is not drawn.
    pub fn surface(&self) -> Option<WlSurface> {
        match &self.shell {
            Shell::Wayland(w) => Some(w.toplevel().expect("wayland window").wl_surface().clone()),
            Shell::X11(s) => s.wl_surface(),
        }
    }

    /// A window that is not on the screen yet.
    pub fn new(id: u32, shell: Shell, tags: u32) -> Client {
        Client {
            id,
            shell,
            canvas: (0.0, 0.0).into(),
            tags,
            mapped: false,
            ever_mapped: false,
            floating: false,
            limits: ((0, 0), (0, 0)),
            anchor: None,
            maximized: None,
            tile_min: (0, 0),
            tile_want: None,
            urgent: false,
            pin: None,
            pin_mon: 0,
            fullscreen: false,
            windowed: false,
            above: false,
            widget: false,
            title_drawn: Default::default(),
            fs_mon: 0,
            prev_size: None,
            minimized: 0,
            swallowed_by: None,
            waiting: false,
            open: Default::default(),
            scale: 1.0,
            fx: Fx::REST,
            sent_scale: None,
            commits: 0,
            used: 0,
            border_ids: std::array::from_fn(|_| Id::new()),
            deco_ids: std::array::from_fn(|_| Id::new()),
            icon_name: None,
            icon_path: None,
            icon_hash: 0,
        }
    }

    pub fn title(&self) -> String {
        match &self.shell {
            Shell::X11(s) => s.title(),
            Shell::Wayland(w) => {
                let surface = w.toplevel().expect("wayland window").wl_surface();
                smithay::wayland::compositor::with_states(surface, |s| {
                    s.data_map
                        .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
                        .and_then(|d| d.lock().ok().and_then(|d| d.title.clone()))
                })
                .unwrap_or_default()
            }
        }
    }

    pub fn app_id(&self) -> String {
        match &self.shell {
            Shell::X11(s) => s.class(),
            Shell::Wayland(w) => {
                let surface = w.toplevel().expect("wayland window").wl_surface();
                smithay::wayland::compositor::with_states(surface, |s| {
                    s.data_map
                        .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
                        .and_then(|d| d.lock().ok().and_then(|d| d.app_id.clone()))
                })
                .unwrap_or_default()
            }
        }
    }
}

/// A touchpad gesture the compositor is taking (see `gestures { }` in the config); gestures with no
/// bind go to the client under the pointer (zwp-pointer-gestures-v1).
#[derive(Debug, Clone, PartialEq)]
pub enum Gesture {
    /// A swipe that pans the view with the fingers; releasing while moving coasts on (fling).
    Pan,
    /// A swipe with direction binds: when the fingers lift, run the action of the direction the
    /// swipe went (if it went far enough), with the total travel in `dx`/`dy`.
    Dir { dirs: Vec<(Dir, Action)>, dx: f64, dy: f64 },
    /// Run this action when the fingers lift (a swipe or pinch bound to an action).
    End(Action),
    /// A pinch that zooms the view; `last` is the scale the previous update reported (absolute).
    Zoom { last: f64 },
}

/// Where a window is drawn: its geometry's top-left on the screen (logical px), and screen px per
/// window px. Canvas windows follow the viewport; pinned and fullscreen ones are fixed to the screen
/// and never zoomed.
#[derive(Debug, Clone, Copy)]
pub struct Place {
    pub origin: Point<f64, Logical>,
    pub zoom: f64,
    pub on_canvas: bool,
}

/// A window surface under the pointer. `origin` and `location` are in the window's own space (canvas
/// px for canvas windows, screen px for pinned and fullscreen ones) so surface-local coordinates
/// come out right whatever the zoom.
pub struct WindowHit {
    pub idx: usize,
    pub surface: WlSurface,
    pub origin: Point<f64, Logical>,
    pub location: Point<f64, Logical>,
}

/// When windows are drawn, front to back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    /// The ones over a fullscreen window.
    Over,
    Fullscreen,
    Canvas,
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

/// Where a ghost is in the stack: with the windows of a pass, or in a layer of the layer shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plane {
    Pass(Pass),
    Layer(smithay::wayland::shell::wlr_layer::Layer),
}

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
    /// An eased move in progress: the view `vp[tag]` is heading for.
    /// The eased move in progress, and the tag it belongs to.
    pub target: Option<(usize, Viewport)>,
    /// The views before this one (history.rs).
    pub history: crate::history::History,
    /// Sharp zoom: the zoom this monitor's windows are told, once it has settled.
    pub settled_zoom: f64,
    /// Whether it has a variable refresh rate now, and what the output was last told to do (vrr.rs).
    pub vrr: bool,
    pub vrr_wanted: bool,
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
    pub fn settle(&mut self, _tagset: u32) {
        if let Some((t, v)) = self.target.take() {
            self.vp[t] = v;
        }
    }

    /// For direct, instant changes: a pending eased move is finished first, so they build on the
    /// view IPC reported and nothing is left to pull it back.
    pub fn viewport_mut(&mut self, tagset: u32) -> &mut Viewport {
        self.settle(tagset);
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

/// Ids of the drawn elements there is only one of.
pub struct Ids {
    pub background: Id,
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
    pub shaders: crate::deco::UserShaders,
    pub blur: crate::blur::Blur,
    pub pacing: crate::presentation::Pacing,
    pub away: crate::monitors::Away,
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
    /// zwlr-output-management-v1 (kanshi, wdisplays).
    pub output_management: crate::output_management::OutputManagement,
    /// zwlr-output-power-management-v1 (swayidle): the `zwlr_output_power_v1`s there are, with the name of the output
    /// each is about.
    pub output_powers: Vec<(ZwlrOutputPowerV1, String)>,
    /// The color ramps clients set (gamma.rs).
    pub gamma: Vec<crate::gamma::Control>,
    /// The layer surface that has the keyboard (a launcher, a lock screen), over any window focus.
    pub layer_focus: Option<WlSurface>,
    pub backend: Backend,

    pub config: Config,
    pub notices: crate::notice::Notices,
    pub marks: crate::marks::Marks,

    /// Bottom to top.
    pub clients: Vec<Client>,
    pub focus: Option<u32>,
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
    pub app_started: Option<(String, std::time::Instant)>,
    /// Scrolling that has not come to a whole notch yet (wheel.rs).
    pub scrolled: crate::wheel::Scrolled,
    /// See `turn_changed`.
    pub touched: bool,
    /// The touchpad gesture in progress, when it is ours.
    pub gesture: Option<Gesture>,
    pub hot: crate::hotzones::HotState,
    /// Each tag's tiling layout (tiling.rs).
    pub tiling: crate::tiling::Tiling,
    /// Hint mode (`jump-hints`) while it is up.
    pub hints: Option<crate::hints::Hints>,
    pub touch: crate::touch::TouchState,
    pub pen: Option<crate::tablet::Pen>,
    /// What a drag-and-drop shows under the pointer.
    pub dnd_icon: Option<crate::dnd::DndIcon>,
    /// Windows that go along with a drag-and-drop (toplevel_drag.rs).
    pub toplevel_drags: crate::toplevel_drag::ToplevelDrags,
    /// Which keys uwc took, what repeats, and the key mode (keys.rs).
    pub keys: crate::keys::Keys,
    /// Whoever waits for `pick-window`: an IPC connection (pick.rs).
    pub picking: Option<u32>,
    /// Bumped on anything that changes how decorations look, so the damage tracker redraws them.
    pub deco_commit: smithay::backend::renderer::utils::CommitCounter,
    /// Set by anything that needs a new frame.
    pub redraw: bool,
    /// Counts zoom changes, so only the last of a burst settles.
    pub scale_gen: u64,
    pub pictures: crate::picture::Pictures,
    /// Set while drawing a frame that is part of an animation: the backend asks for the next one.
    pub animating: bool,
    /// When the eased view move last stepped.
    pub anim_stepped: Instant,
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
                smithay::reexports::calloop::generic::Generic::new(
                    display,
                    smithay::reexports::calloop::Interest::READ,
                    smithay::reexports::calloop::Mode::Level,
                ),
                |_, display, state| {
                    // Safety: the display is not dropped while it is being dispatched.
                    let display = unsafe { display.get_mut() };
                    dispatch_surviving_panics(display, state);
                    Ok(smithay::reexports::calloop::PostAction::Continue)
                },
            )
            .map_err(|e| anyhow::anyhow!("{e}"))?;

        let ipc = Ipc::new(&loop_handle, &socket_name)?;
        crate::virtual_pointer::create_global(&dh);
        Uwc::bg_effect_new(&dh);
        Uwc::gamma_new(&dh);
        Uwc::output_power_new(&dh);
        Uwc::pointer_warp_new(&dh);
        Uwc::toplevel_drag_new(&dh);
        let globals = crate::globals::Globals::new(&dh, seat_state);
        let extras = crate::extras::Extras::new(&dh, &globals.primary_selection);

        // zwlr-output-management-v1 (kanshi, wdisplays): the manager global.
        dh.create_global::<Uwc, smithay::reexports::wayland_protocols_wlr::output_management::v1::server::zwlr_output_manager_v1::ZwlrOutputManagerV1, ()>(4, ());

        Ok(Uwc {
            x11: Default::default(),
            idle: crate::idle::Idle::new(&dh, loop_handle.clone()),
            captures: crate::capture::Captures::new(&dh),
            buffers: Default::default(),
            session: Default::default(),
            config_file: crate::config::ConfigFile { path: config_path, error: None, rev: 1, ipc_rules: Vec::new() },
            pointer_look: crate::cursor::Look::new(&config),
            drag: Default::default(),
            buttons: Default::default(),
            coast: Default::default(),
            kb: Default::default(),
            ghosts: Default::default(),
            shaders: Default::default(),
            blur: Default::default(),
            pacing: Default::default(),
            away: Default::default(),
            ids: Ids { background: Id::new(), fullscreen_bg: Id::new() },
            stamps: Stamps { next_id: 1, uses: 0, minimized: 0 },
            globals,
            start_time: Instant::now(),
            extras,
            popups: PopupManager::default(),
            workspaces: crate::workspace::WorkspaceState::new(&dh),
            toplevels: crate::toplevels::ForeignToplevels::new(&dh),
            session_lock: crate::sessionlock::SessionLock::new(&dh),
            ime_popups: Vec::new(),
            output_management: Default::default(),
            output_powers: Vec::new(),
            gamma: Vec::new(),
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
            monitors: Vec::new(),
            cur: 0,
            tagset: 1,
            prev_tagset: 1,
            cursor: (0.0, 0.0).into(),
            gesture: None,
            hot: Default::default(),
            tiling: Default::default(),
            hints: None,
            touch: Default::default(),
            pen: None,
            dnd_icon: None,
            toplevel_drags: Default::default(),
            keys: Default::default(),
            picking: None,
            deco_commit: Default::default(),
            redraw: true,
            scale_gen: 0,
            pictures: Default::default(),
            animating: false,
            anim_stepped: Instant::now(),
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

    /// The monitor that shows a window: the one it is pinned or fullscreened to, else the one whose
    /// view has its centre on screen (views can overlap; a window can be on several, and follow the
    /// view as it moves, like everything on the canvas).
    pub fn mon_of(&self, c: &Client) -> usize {
        if c.fullscreen {
            return c.fs_mon;
        }
        if c.pin.is_some() {
            return c.pin_mon;
        }
        let r = c.rect();
        let centre = (r.loc.x + r.size.w / 2.0, r.loc.y + r.size.h / 2.0);
        for (m, mon) in self.monitors.iter().enumerate() {
            let vp = mon.viewport(self.tagset);
            let (sx, sy) = vp.canvas_to_screen(centre);
            if sx >= 0.0 && sy >= 0.0 && sx < mon.size.w as f64 && sy < mon.size.h as f64 {
                return m;
            }
        }
        self.cur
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

    /// Whether the window is drawn anywhere at all.
    /// What output captures may be written into besides shm: only with `capture-dmabuf` on and a udev backend.
    pub fn dmabuf_offer(&self) -> Option<&crate::capture::DmabufOffer> {
        self.config.capture_dmabuf.then_some(self.captures.dmabuf.as_ref()).flatten()
    }

    pub fn visible(&self, c: &Client) -> bool {
        c.mapped && c.minimized == 0 && (c.pin.is_some() || c.tags & self.tagset != 0)
    }

    /// The topmost fullscreen window on monitor `m`. It covers the windows below it in the stack; the ones above
    /// it (used after it, or its own dialogs) are drawn over it.
    fn cover_of(&self, m: usize) -> Option<usize> {
        self.clients.iter().rposition(|c| c.fullscreen && self.visible_on(m, c))
    }

    /// A fullscreen window has monitor `m` to itself: no bars, no marks, no other windows.
    pub fn covered(&self, m: usize) -> bool {
        self.cover_of(m).is_some_and(|f| !self.clients[f + 1..].iter().any(|c| self.visible_on(m, c)))
    }

    /// The visible windows of one pass on monitor `m`, topmost first.
    pub fn in_pass(&self, m: usize, pass: Pass) -> impl Iterator<Item = &Client> {
        let cover = self.cover_of(m);
        let its = move |i: usize, c: &Client| match cover {
            _ if c.fullscreen => Pass::Fullscreen,
            _ if c.widget => Pass::Canvas,
            Some(f) if i > f => Pass::Over,
            _ => Pass::Canvas,
        };
        // The ones kept above come first, widgets last. (Mostly there are none of either.)
        let level = |i: usize| match &self.clients[i] {
            c if c.widget => 0,
            _ if self.is_above(i) => 2,
            _ => 1,
        };
        let kept = self.clients.iter().any(|c| c.above || c.widget);
        let rounds: &[u8] = if kept { &[2, 1, 0] } else { &[1] };
        rounds.iter().flat_map(move |&round| {
            let here = move |(i, c): &(usize, &Client)| {
                its(*i, c) == pass && self.visible_on(m, c) && (!kept || level(*i) == round)
            };
            self.clients.iter().enumerate().rev().filter(here).map(|(_, c)| c)
        })
    }

    /// Kept above the other windows, or a dialog of one that is.
    fn is_above(&self, i: usize) -> bool {
        // (Parents that go round in a circle are a client's joke; no real chain is this long.)
        let mut chain = std::iter::successors(Some(i), |&i| self.parent_of(i)).take(8);
        chain.any(|i| self.clients[i].above)
    }

    pub fn set_above(&mut self, id: u32, on: bool) {
        let Some(i) = self.client_index(id) else { return };
        if self.clients[i].above != on {
            self.clients[i].above = on;
            self.refresh_pointer();
            self.damage();
        }
    }

    /// A window that does not get the keyboard does not come before the fullscreen one either.
    pub fn tuck_under_fullscreen(&mut self, id: u32) {
        let Some(i) = self.client_index(id) else { return };
        let m = self.mon_of(&self.clients[i]);
        if let Some(f) = self.cover_of(m).filter(|f| *f < i) {
            let c = self.clients.remove(i);
            self.clients.insert(f, c);
        }
    }

    /// Whether the window is drawn on monitor `m`.
    pub fn visible_on(&self, m: usize, c: &Client) -> bool {
        if !self.visible(c) {
            return false;
        }
        if c.fullscreen {
            return m == c.fs_mon;
        }
        c.pin.is_none() || m == c.pin_mon
    }

    /// Where a window is drawn and hit right now (on the cursor monitor): its placement with the
    /// open/move/tag animation on.
    pub fn place(&self, c: &Client) -> Place {
        self.place_on(self.cur, c, &c.fx)
    }

    /// Where it rests, for maths on the window's real position (anchoring a scale, drag factors).
    pub fn place_at_rest(&self, c: &Client) -> Place {
        self.place_on(self.cur, c, &Fx::REST)
    }

    /// Where a window is drawn on monitor `m` (each monitor is another camera onto the canvas).
    pub fn place_on(&self, m: usize, c: &Client, fx: &Fx) -> Place {
        if c.fullscreen {
            return Place { origin: (0.0, 0.0).into(), zoom: 1.0, on_canvas: false };
        }
        // Pinned windows ignore the view's zoom but keep their own scale.
        let (mut origin, mut zoom, on_canvas, view_zoom) = match c.pin {
            Some(p) if m == c.pin_mon => (p, c.scale, false, 1.0),
            _ => {
                let vp = self.viewport_of(m);
                (vp.canvas_to_screen((c.canvas.x, c.canvas.y)).into(), vp.zoom * c.scale, true, vp.zoom)
            }
        };
        // The animation on top: the glide offset, then the grow about the window's centre.
        origin = (origin.x + fx.off.0 * view_zoom, origin.y + fx.off.1 * view_zoom).into();
        if fx.scale != 1.0 {
            let s = c.size();
            let k = (1.0 - fx.scale) / 2.0;
            origin = (origin.x + s.w as f64 * zoom * k, origin.y + s.h as f64 * zoom * k).into();
            zoom *= fx.scale;
        }
        Place { origin, zoom, on_canvas }
    }

    /// Scale a window on the canvas by `factor` (its own scale, 0.1 to 4), keeping screen point
    /// `anchor` over the same spot of the window (default: its centre).
    pub fn scale_window(&mut self, id: u32, factor: f64, anchor: Option<Point<f64, Logical>>) {
        self.set_window_scale(id, self.client_index(id).map(|i| self.clients[i].scale * factor).unwrap_or(1.0), anchor);
    }

    pub fn set_window_scale(&mut self, id: u32, scale: f64, anchor: Option<Point<f64, Logical>>) {
        let Some(i) = self.client_index(id) else { return };
        if self.clients[i].fullscreen || !scale.is_finite() {
            return;
        }
        let new = scale.clamp(0.1, 4.0);
        self.forget_maximized(id);
        self.clients[i].anchor = None;
        let old = self.clients[i].scale;
        let pl = self.place_at_rest(&self.clients[i]);
        let size = self.clients[i].size();
        let anchor = anchor.unwrap_or_else(|| {
            (pl.origin.x + size.w as f64 * pl.zoom / 2.0, pl.origin.y + size.h as f64 * pl.zoom / 2.0).into()
        });
        // Screen origin so the anchor stays put: origin' = anchor - (anchor - origin) * new / old.
        let r = new / old;
        let origin: Point<f64, Logical> =
            (anchor.x - (anchor.x - pl.origin.x) * r, anchor.y - (anchor.y - pl.origin.y) * r).into();
        let (m, pinned) = (self.mon_of(&self.clients[i]), self.clients[i].pin.is_some());
        let canvas = self.viewport_of(m).screen_to_canvas((origin.x, origin.y));
        let c = &mut self.clients[i];
        c.scale = new;
        if pinned {
            c.pin = Some(origin);
        } else {
            c.canvas = canvas.into();
        }
        self.refresh_pointer();
        self.damage();
    }

    /// Apply `f` to the viewport in use, then re-send the pointer position so what is under
    /// it is right after the canvas moved.
    /// `f` gets the work area (the screen minus bars) for centring.
    pub fn with_viewport(&mut self, f: impl FnOnce(&mut Viewport, crate::canvas::Area)) {
        self.with_viewport_on(self.cur, f);
    }

    /// `with_viewport`, on monitor `m`.
    pub fn with_viewport_on(&mut self, m: usize, f: impl FnOnce(&mut Viewport, crate::canvas::Area)) {
        self.coast.fling = None;
        let area = self.work_area_of(m);
        let tagset = self.tagset;
        if let Some(mon) = self.monitors.get_mut(m) {
            mon.overview = None;
            f(mon.viewport_mut(tagset), area);
        }
        self.refresh_pointer();
        self.damage();
    }

    /// Like `with_viewport`, but the view eases to the result over `view-ms` (builds on where an
    /// earlier eased move is heading, so repeated key pans add up).
    pub fn with_viewport_eased(&mut self, f: impl FnOnce(&mut Viewport, crate::canvas::Area)) {
        self.with_viewport_eased_on(self.cur, f);
    }

    /// `with_viewport_eased`, on monitor `m`.
    pub fn with_viewport_eased_on(&mut self, m: usize, f: impl FnOnce(&mut Viewport, crate::canvas::Area)) {
        self.coast.fling = None;
        if self.config.view_ms <= 0.0 {
            return self.with_viewport_on(m, f);
        }
        let area = self.work_area_of(m);
        let idle = !self.anim_running();
        let tagset = self.tagset;
        let Some(m) = self.monitors.get_mut(m) else { return };
        m.overview = None;
        let tag = lowest_tag(tagset);
        let mut v = m.target_viewport(tagset);
        f(&mut v, area);
        m.target = (v != m.vp[tag]).then_some((tag, v));
        if idle {
            self.begin_anim();
        }
        self.damage();
    }

    /// One step of an eased move, called when a frame is drawn: the view closes in on its target
    /// (the centre of the screen and the log of the zoom move by the same fraction, so the time
    /// does not matter and a new target mid-move just bends the path). True while still moving.
    fn step_view(&mut self, dt: f64) -> bool {
        let tau = (self.config.view_ms / 1000.0 / 4.0).max(1e-4);
        let mut moving_any = false;
        for mi in 0..self.monitors.len() {
            moving_any |= self.step_view_of(mi, dt, tau);
        }
        moving_any
    }

    fn step_view_of(&mut self, mi: usize, dt: f64, tau: f64) -> bool {
        let Some(m) = self.monitors.get_mut(mi) else { return false };
        let Some((tag, goal)) = m.target else { return false };
        let cur = m.vp[tag];
        let dz = (goal.zoom / cur.zoom).ln();
        // The pivot: the screen point both views show the same canvas point at (a scroll zoom's
        // pointer), found per axis from p/z0 + x0 = p/z1 + x1. Scaling about it reaches the goal
        // exactly and keeps that point still. Without a zoom change the screen centre will do.
        let centre = (m.size.w as f64 / 2.0, m.size.h as f64 / 2.0);
        let d = 1.0 / cur.zoom - 1.0 / goal.zoom;
        let (w, h) = if dz.abs() > 1e-3 { ((goal.x - cur.x) / d, (goal.y - cur.y) / d) } else { centre };
        let (c, g) = (cur.screen_to_canvas((w, h)), goal.screen_to_canvas((w, h)));
        let near = {
            let (cc, gc) = (cur.screen_to_canvas(centre), goal.screen_to_canvas(centre));
            (gc.0 - cc.0).abs() * cur.zoom < 0.25 && (gc.1 - cc.1).abs() * cur.zoom < 0.25 && dz.abs() < 1e-3
        };
        let moving = if near || self.config.view_ms <= 0.0 {
            m.vp[tag] = goal;
            m.target = None;
            false
        } else {
            let k = 1.0 - (-dt / tau).exp();
            let zoom = cur.zoom * (dz * k).exp();
            let c = (c.0 + (g.0 - c.0) * k, c.1 + (g.1 - c.1) * k);
            m.vp[tag] = Viewport { x: c.0 - w / zoom, y: c.1 - h / zoom, zoom };
            true
        };
        self.refresh_pointer();
        self.redraw = true;
        if !moving {
            self.ipc.dirty = true;
        }
        moving
    }

    /// Something is easing (a view, a window, or a closing window fading out).
    pub fn anim_running(&self) -> bool {
        self.coast.fling.is_some()
            || self.edge_pan_velocity().is_some()
            || self.monitors.iter().any(|m| m.target.is_some())
            || self.clients.iter().any(|c| !c.fx.at_rest())
            || !self.ghosts.fading.is_empty()
            || self.layers_fading()
            || self.picture_fading()
    }

    /// Call before starting an animation when none was running: time counts from now, not from the
    /// last frame, which may have been long ago.
    pub fn begin_anim(&mut self) {
        self.anim_stepped = Instant::now();
    }

    /// Everything that eases, stepped once per drawn frame. True while something is still moving.
    pub fn step_animations(&mut self) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.anim_stepped).as_secs_f64().min(0.05);
        self.anim_stepped = now;
        let view = self.step_view(dt) | self.step_fling(dt) | self.step_edge_pan(dt);
        let fx = self.step_fx(dt);
        let ghosts = self.step_ghosts(dt);
        let layers = self.step_layers(dt);
        let picture = self.step_picture(dt);
        view || fx || ghosts || layers || picture
    }

    /// Windows' open, move and tag fades close in on rest, each by the same fraction per time, or (`bounce`) as if
    /// on a spring.
    fn step_fx(&mut self, dt: f64) -> bool {
        let bounce = self.config.bounce;
        let mut moving = false;
        let mut finished = false;
        for c in self.clients.iter_mut().filter(|c| !c.fx.at_rest()) {
            let f = &mut c.fx;
            let k = |ms: f64| 1.0 - (-dt / (ms / 1000.0 / 4.0).max(1e-4)).exp();
            f.alpha += (1.0 - f.alpha) * k(f.fade_ms);
            let ease = |x: f64, v: f64, ms: f64| crate::canvas::spring(x, v, dt, ms, bounce);
            let grown = ease(f.scale - 1.0, f.scale_v, f.fade_ms);
            (f.scale, f.scale_v) = (1.0 + grown.0, grown.1);
            let (x, y) = (ease(f.off.0, f.off_v.0, f.move_ms), ease(f.off.1, f.off_v.1, f.move_ms));
            (f.off, f.off_v) = ((x.0, y.0), (x.1, y.1));
            f.focus_fade += (1.0 - f.focus_fade) * k(f.focus_ms);
            if (1.0 - f.alpha) < 0.01 {
                f.alpha = 1.0;
            }
            // There, and not about to swing on past it.
            let still = |v: f64, ms: f64, by: f64| (v * ms / 4000.0).abs() < by;
            if (1.0 - f.scale).abs() < 0.002 && still(f.scale_v, f.fade_ms, 0.002) {
                (f.scale, f.scale_v) = (1.0, 0.0);
            }
            let slow = still(f.off_v.0, f.move_ms, 0.25) && still(f.off_v.1, f.move_ms, 0.25);
            if f.off.0.abs() < 0.25 && f.off.1.abs() < 0.25 && slow {
                (f.off, f.off_v) = ((0.0, 0.0), (0.0, 0.0));
            }
            if (1.0 - f.focus_fade) < 0.01 {
                f.focus_fade = 1.0;
            }
            if f.at_rest() {
                *f = Fx::REST;
                finished = true;
            } else {
                moving = true;
            }
        }
        if moving || finished {
            // Fades change how the shader elements look without changing their geometry.
            self.deco_commit.increment();
            self.refresh_pointer();
            self.redraw = true;
        }
        if finished && !moving {
            self.ipc.dirty = true;
        }
        moving
    }

    pub fn pan_canvas(&mut self, dx: f64, dy: f64) {
        self.with_viewport_eased(|v, _| v.pan_canvas(dx, dy));
    }

    pub fn zoom_by(&mut self, factor: f64) {
        // The viewport's screen space is the monitor's own.
        let p = self.cursor - self.origin_of(self.cur);
        self.with_viewport_eased(|v, _| v.zoom_at(factor, (p.x, p.y)));
    }

    // ---- windows ------------------------------------------------------------------------

    pub fn client_index(&self, id: u32) -> Option<usize> {
        self.clients.iter().position(|c| c.id == id)
    }

    pub fn client_by_surface(&self, s: &WlSurface) -> Option<usize> {
        self.clients.iter().position(|c| c.surface().as_ref() == Some(s))
    }

    /// Topmost window surface under screen point `p`, among the windows of one pass.
    pub fn window_under(&self, m: usize, p: Point<f64, Logical>, pass: Pass) -> Option<WindowHit> {
        for c in self.in_pass(m, pass).filter(|c| self.carried() != Some(c.id)) {
            let idx = self.client_index(c.id)?;
            let pl = self.place_on(m, c, &c.fx);
            // The point relative to the window geometry, in window px.
            let local: Point<f64, Logical> = ((p.x - pl.origin.x) / pl.zoom, (p.y - pl.origin.y) / pl.zoom).into();
            match &c.shell {
                Shell::Wayland(w) => {
                    let g = w.geometry().loc.to_f64();
                    if let Some((surface, loc)) = w.surface_under(local + g, smithay::desktop::WindowSurfaceType::ALL) {
                        let space = if pl.on_canvas { c.canvas } else { pl.origin };
                        return Some(WindowHit {
                            idx,
                            surface,
                            origin: space - g + loc.to_f64(),
                            location: space + local,
                        });
                    }
                }
                // An X11 window has no subsurfaces: the whole geometry is the hit rect.
                Shell::X11(s) => {
                    if Rectangle::from_size(s.geometry().size.to_f64()).contains(local) {
                        if let Some(surface) = s.wl_surface() {
                            let space = if pl.on_canvas { c.canvas } else { pl.origin };
                            return Some(WindowHit {
                                idx,
                                surface: surface.clone(),
                                origin: space,
                                location: space + local,
                            });
                        }
                    }
                }
            }
        }
        None
    }

    /// Give a client keyboard focus and raise it.
    pub fn focus_client(&mut self, id: Option<u32>) {
        self.set_focus(id, true);
    }

    /// Give a client keyboard focus, optionally raising it (sloppy focus does not).
    pub fn set_focus(&mut self, id: Option<u32>, raise: bool) {
        if id.and_then(|id| self.client_index(id)).is_some_and(|i| self.clients[i].widget) {
            return;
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
                            s.states.set(
                                smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State::Activated,
                            );
                        } else {
                            s.states.unset(
                                smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State::Activated,
                            );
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

    /// Pan (not zoom) so the window is fully on screen if it is not; used by keyboard focus changes.
    pub fn reveal(&mut self, id: u32) {
        let Some(i) = self.client_index(id) else { return };
        let m = self.mon_of(&self.clients[i]);
        // Pinned and fullscreen windows are on screen wherever the view is.
        if !self.place_on(m, &self.clients[i], &Fx::REST).on_canvas {
            return;
        }
        if self.row_of(id).is_some() {
            return self.row_reveal(id);
        }
        let r = self.clients[i].rect();
        let (ax, ay, aw, ah) = self.work_area_of(m);
        let vp = self.target_viewport_of(m);
        let (sx, sy) = vp.canvas_to_screen((r.loc.x, r.loc.y));
        let (ex, ey) = vp.canvas_to_screen((r.loc.x + r.size.w, r.loc.y + r.size.h));
        if sx >= ax && sy >= ay && ex <= ax + aw && ey <= ay + ah {
            return;
        }
        let c = (r.loc.x + r.size.w / 2.0, r.loc.y + r.size.h / 2.0);
        self.with_viewport_eased_on(m, |v, s| v.center_on(c, s));
    }

    pub fn focus_and_reveal(&mut self, id: u32) {
        self.focus_client(Some(id));
        self.reveal(id);
        if self.config.warp_cursor {
            self.warp_cursor_into(id);
        }
    }

    /// Put the pointer in the middle of a window, where that will be once the view has come to rest.
    pub fn warp_cursor_into(&mut self, id: u32) {
        let Some(c) = self.client_index(id).map(|i| &self.clients[i]) else { return };
        let m = self.mon_of(c);
        let half = (c.size().w as f64 / 2.0, c.size().h as f64 / 2.0);
        let at: Point<f64, Logical> = match c.pin {
            _ if c.fullscreen => half.into(),
            Some(p) => (p.x + half.0 * c.scale, p.y + half.1 * c.scale).into(),
            None => {
                let to = (c.canvas.x + half.0 * c.scale, c.canvas.y + half.1 * c.scale);
                self.target_viewport_of(m).canvas_to_screen(to).into()
            }
        };
        self.cursor = crate::monitors::confine(&self.monitor_rects(), Some(m), at + self.origin_of(m));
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
        let next = self.focus_after(i);
        let gone = self.clients.remove(i);
        self.is_gone(gone.id, next);
    }

    /// The window for the keyboard once `i` is not there any more: the terminal it took the place of, else its
    /// neighbour in a row, else the topmost one.
    pub fn focus_after(&mut self, i: usize) -> Option<u32> {
        let id = self.clients[i].id;
        let near = self.swallowed_back(i).or_else(|| self.row_neighbour(id));
        near.or_else(|| self.topmost(Some(id)))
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
        if let Some(Drag::Move { id: d, .. } | Drag::Resize { id: d, .. } | Drag::TileResize { id: d, .. }) =
            self.drag.what
        {
            if d == id {
                self.drag.what = None;
                // Whoever got the press gets the release: the program, or nobody.
                self.buttons.consumed = !std::mem::take(&mut self.drag.from_client);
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

    /// The look of the tag in view (its own, over the global options).
    pub fn tag_look(&self) -> (crate::config::Color, String) {
        let l = &self.config.tag_looks[lowest_tag(self.tagset)];
        (
            l.root_color.unwrap_or(self.config.root_color),
            l.background_shader.clone().unwrap_or_else(|| self.config.background_shader.clone()),
        )
    }

    pub fn set_tagset(&mut self, tags: u32) {
        self.hints_cancel();
        let tags = tags & ALLTAGS;
        if tags == 0 {
            return;
        }
        let idle = !self.anim_running();
        let was: Vec<bool> = self.clients.iter().map(|c| self.visible(c)).collect();
        if self.monitors.is_empty() {
            return;
        }
        if self.tagset != tags {
            self.prev_tagset = self.tagset;
            self.tagset = tags;
            for m in &mut self.monitors {
                m.overview = None;
            }
            self.run_hook(crate::hooks::Hook::TagChange, None);
        }
        // Windows that just came into view fade in.
        if self.config.tag_ms > 0.0 {
            let now: Vec<bool> = self.clients.iter().map(|c| self.visible(c)).collect();
            let mut any = false;
            for ((c, was), now) in self.clients.iter_mut().zip(was).zip(now) {
                if now && !was {
                    c.fx.alpha = 0.0;
                    c.fx.fade_ms = self.config.tag_ms;
                    any = true;
                }
            }
            if any && idle {
                self.begin_anim();
            }
        }
        // Keyboard focus follows the tag: keep it if still visible, else take the top window.
        let keep = self.focus.and_then(|id| self.client_index(id)).is_some_and(|i| self.visible(&self.clients[i]));
        if !keep {
            let top = self.topmost(None);
            self.focus_client(top);
        }
        self.refresh_pointer();
        self.damage();
    }

    pub fn tagset(&self) -> u32 {
        self.tagset
    }

    pub fn send_to_tag(&mut self, tag: usize) {
        if let Some(id) = self.focus {
            self.send_window(id, tag);
        }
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

    /// View the next tag (`by` 1) or the one before (-1), round the end; `used`: only the ones with windows.
    pub fn cycle_tag(&mut self, by: i32, used: bool) {
        let now = lowest_tag(self.tagset()) as i32;
        let n = TAGCOUNT as i32;
        let windows =
            |t: i32| self.clients.iter().any(|c| c.mapped && !c.widget && c.pin.is_none() && c.tags & (1 << t) != 0);
        let next = (1..n).map(|k| (now + by * k).rem_euclid(n)).find(|&t| !used || windows(t));
        if let Some(t) = next {
            self.set_tagset(1 << t);
        }
    }

    /// Remember the view of the tag in use as bookmark `n` (0-based).
    pub fn bookmark_save(&mut self, n: usize) {
        let t = crate::canvas::lowest_tag(self.tagset);
        if let Some(m) = self.monitors.get_mut(self.cur) {
            m.bookmarks[t][n] = Some(m.target_viewport(self.tagset));
            self.ipc.dirty = true;
        }
    }

    /// Jump to bookmark `n` of the tag in use; false if it was never saved.
    pub fn bookmark_goto(&mut self, n: usize) -> bool {
        let t = crate::canvas::lowest_tag(self.tagset);
        let Some(v) = self.monitors.get(self.cur).and_then(|m| m.bookmarks[t][n]) else {
            return false;
        };
        self.with_viewport_eased(|vp, _| *vp = v);
        true
    }

    /// Bring back the window minimized last.
    pub fn restore_newest(&mut self) {
        if let Some(id) = self.clients.iter().filter(|c| c.minimized != 0).max_by_key(|c| c.minimized).map(|c| c.id) {
            self.set_minimized(id, false);
        }
    }

    /// Make a window cover the monitor (unscaled, undecorated, above bars), or put it back at its
    /// earlier size. The canvas position is kept throughout.
    pub fn set_fullscreen(&mut self, id: u32, on: bool) {
        let Some(i) = self.client_index(id) else { return };
        if self.clients[i].windowed {
            if !on {
                return self.set_windowed_fullscreen(id, false);
            }
            self.clients[i].windowed = false;
        }
        self.cover_monitor(id, on, on);
    }

    /// Over the whole monitor or not; the program is told that it is fullscreen if `told`.
    pub fn cover_monitor(&mut self, id: u32, on: bool, told: bool) {
        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
        let Some(i) = self.client_index(id) else { return };
        let fs_mon = self.mon_of(&self.clients[i]);
        let screen = self.monitors.get(fs_mon).map(|m| m.size).unwrap_or((1280, 720).into());
        if let Some(s) = self.clients[i].x11().cloned() {
            let c = &mut self.clients[i];
            if c.fullscreen != on {
                c.fullscreen = on;
                if on {
                    c.fs_mon = fs_mon;
                    // A repeated request must not overwrite the saved size with the fullscreen one.
                    c.prev_size = Some(c.size()).filter(|s| s.w > 0 && s.h > 0);
                }
            }
            let prev = c.prev_size;
            let at = self.x11_screen_pos(&self.clients[i]);
            // An X11 window is told its state, and its X geometry: the monitor, or its old size.
            let _ = s.set_fullscreen(told);
            let size = if on { screen } else { prev.unwrap_or(screen) };
            let _ = s.configure(Rectangle::new(at, size));
            if on && self.visible(&self.clients[i]) {
                self.focus_client(Some(id));
            }
            self.retile_all();
            self.refresh_pointer();
            self.damage();
            return;
        }
        let c = &mut self.clients[i];
        if c.fullscreen != on {
            c.fullscreen = on;
            if on {
                c.fs_mon = fs_mon;
                // A repeated request must not overwrite the saved size with the fullscreen one.
                c.prev_size = Some(c.size()).filter(|s| s.w > 0 && s.h > 0);
            }
        }
        let prev = c.prev_size;
        let Some(t) = (match &c.shell {
            Shell::Wayland(w) => w.toplevel().cloned(),
            Shell::X11(_) => None,
        }) else {
            return;
        };
        let output = self.monitors.get(fs_mon).and_then(|m| {
            let client = self.display_handle.get_client(t.wl_surface().id()).ok()?;
            m.output.client_outputs(&client).next()
        });
        t.with_pending_state(|s| {
            if told {
                s.states.set(State::Fullscreen);
            } else {
                s.states.unset(State::Fullscreen);
            }
            s.size = if on { Some(screen) } else { prev };
            s.fullscreen_output = output.filter(|_| on);
        });
        // Before the first configure the state simply goes out with it.
        if t.is_initial_configure_sent() {
            t.send_pending_configure();
        }
        if on && self.visible(&self.clients[i]) {
            self.focus_client(Some(id));
        }
        self.retile_all();
        self.refresh_pointer();
        self.damage();
    }

    pub fn toggle_overview(&mut self) {
        // Only canvas windows: pinned and fullscreen ones are on screen anyway. The overview fits
        // what this monitor's view can see of them.
        let cur = self.cur;
        let rects: Vec<Rectangle<f64, Logical>> = self
            .clients
            .iter()
            .filter(|c| self.visible_on(cur, c) && self.place_on(cur, c, &crate::state::Fx::REST).on_canvas)
            .map(|c| c.rect())
            .collect();
        let screen = self.work_area();
        let tagset = self.tagset;
        let Some(m) = self.monitors.get_mut(cur) else { return };
        if let Some(prev) = m.overview.take() {
            self.with_viewport_eased(|v, _| *v = prev);
        } else if let Some(first) = rects.first() {
            let all = rects.iter().fold(*first, |a, r| a.merge(*r));
            let before = m.target_viewport(tagset);
            self.with_viewport_eased(|v, _| v.fit((all.loc.x, all.loc.y, all.size.w, all.size.h), screen, 60.0));
            self.monitors[cur].overview = Some(before);
        }
    }

    // ---- actions ------------------------------------------------------------------------

    pub fn run_action(&mut self, action: &Action) {
        match action {
            Action::Spawn(argv) => self.spawn(&argv[0], &argv[1..]),
            Action::SpawnSh(cmd) => self.spawn("sh", &["-c".to_string(), cmd.clone()]),
            Action::CloseWindow => {
                if let Some(id) = self.focus {
                    self.close_client(id)
                }
            }
            Action::None => {}
            Action::Quit => self.loop_signal.stop(),
            Action::ViewTag(t) => self.set_tagset(1 << t),
            Action::ToggleViewTag(t) => {
                let ts = self.tagset() ^ (1 << t);
                self.set_tagset(ts);
            }
            Action::SendToTag(t) => self.send_to_tag(*t),
            Action::ViewAll => self.set_tagset(ALLTAGS),
            Action::ViewPrevious => {
                let p = self.prev_tagset;
                self.set_tagset(p);
            }
            Action::CycleTag { by, used } => self.cycle_tag(*by, *used),
            Action::PowerOffMonitors => {
                for m in 0..self.monitors.len() {
                    self.set_powered(m, false);
                }
            }
            Action::ViewHistory { back } => {
                self.view_history(*back);
            }
            Action::FocusNext => self.focus_visible_cycle(true),
            Action::SwitchWindows(by) => self.switch_windows(*by, None),
            Action::FocusPrevious => self.focus_visible_cycle(false),
            Action::FocusDirection(d) => self.focus_direction(*d),
            Action::MoveGroup(d) => {
                let (v, s) = (d.vec(), self.config.move_step);
                self.move_group(v.0 * s, v.1 * s);
            }
            Action::MoveWindow(d) => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let v = d.vec();
                    let s = self.config.move_step;
                    let c = self.clients[i].canvas;
                    let id = self.clients[i].id;
                    if self.tile_step(id, *d) {
                        return;
                    }
                    self.release_from_tiling(id);
                    self.move_client_eased(id, c.x + v.0 * s, c.y + v.1 * s);
                }
            }
            Action::ResizeWindow(d) => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let v = d.vec();
                    let s = self.config.move_step;
                    let sz = self.clients[i].size();
                    let id = self.clients[i].id;
                    if self.tile_widen(id, v.0 * s) {
                        return;
                    }
                    self.release_from_tiling(id);
                    self.resize_client(id, sz.w + (v.0 * s) as i32, sz.h + (v.1 * s) as i32);
                }
            }
            Action::PanView(d) => {
                let v = d.vec();
                let s = self.config.pan_step;
                self.pan_canvas(v.0 * s, v.1 * s);
            }
            Action::Zoom(f) => self.zoom_by(*f),
            Action::ZoomReset => {
                let c = (self.cursor.x, self.cursor.y);
                self.with_viewport_eased(|v, _| v.set_zoom_at(1.0, c));
            }
            Action::CenterWindow => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let r = self.clients[i].rect();
                    let c = (r.loc.x + r.size.w / 2.0, r.loc.y + r.size.h / 2.0);
                    self.with_viewport_eased(|v, s| v.center_on(c, s));
                }
            }
            Action::FitWindow => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let r = self.clients[i].rect();
                    self.with_viewport_eased(|v, s| v.fit((r.loc.x, r.loc.y, r.size.w, r.size.h), s, 40.0));
                }
            }
            Action::ToggleOverview => self.toggle_overview(),
            Action::ToggleShortcutsInhibit => self.toggle_shortcuts_inhibit(),
            Action::ShowBinds => {
                self.notices.binds_shown = !self.notices.binds_shown;
                self.damage();
            }
            Action::JumpHints => self.hints_toggle(),
            Action::ToggleApp { app_id, command } => self.toggle_app(app_id, command),
            Action::NextLayout => self.set_layout(None),
            Action::Tile(l) => self.tile_set(Some(*l)),
            Action::TileOnce(l) => self.tile_once(*l),
            Action::TileOff => self.tile_set(None),
            Action::TileCycle(these) => self.tile_cycle(these),
            Action::TilePromote => self.tile_promote(),
            Action::TileRatio(d) => self.tile_ratio(*d),
            Action::TileMasters(d) => self.tile_masters(*d),
            Action::ToggleFloat => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let (id, on) = (self.clients[i].id, !self.clients[i].floating);
                    self.set_floating(id, on);
                }
            }
            Action::EnterMode(m) => {
                let on = self.keys.mode.as_ref() != Some(m);
                self.set_key_mode(on.then(|| m.clone()));
            }
            Action::LeaveMode => self.set_key_mode(None),
            Action::ToggleFullscreen => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let (id, on) = (self.clients[i].id, !self.clients[i].fullscreen);
                    self.set_fullscreen(id, on);
                }
            }
            Action::ToggleWindowedFullscreen => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let (id, on) = (self.clients[i].id, !self.clients[i].windowed);
                    self.set_windowed_fullscreen(id, on);
                }
            }
            Action::ToggleMaximize => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let (id, on) = (self.clients[i].id, self.clients[i].maximized.is_none());
                    self.set_maximized(id, on);
                }
            }
            Action::TogglePin => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let (id, on) = (self.clients[i].id, self.clients[i].pin.is_none());
                    self.set_pinned(id, on);
                }
            }
            Action::ToggleAbove => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let (id, on) = (self.clients[i].id, !self.clients[i].above);
                    self.set_above(id, on);
                }
            }
            Action::MinimizeWindow => {
                if let Some(id) = self.focus {
                    self.set_minimized(id, true);
                }
            }
            Action::RestoreWindow => self.restore_newest(),
            Action::ScaleWindow(f) => {
                if let Some(id) = self.focus {
                    self.scale_window(id, *f, None);
                }
            }
            Action::ScaleWindowReset => {
                if let Some(id) = self.focus {
                    self.set_window_scale(id, 1.0, None);
                }
            }
            Action::BookmarkSave(n) => self.bookmark_save(*n),
            Action::BookmarkGoto(n) => {
                self.bookmark_goto(*n);
            }
            // Mouse-only actions are handled where the button press is.
            Action::DragMove | Action::DragMoveGroup | Action::DragResize | Action::DragPan => {}
            Action::SwitchVt(vt) => self.backend.switch_vt(*vt),
        }
    }

    /// What rules see of a window, and its decoration: the options with every fitting rule applied
    /// (the file's rules, then those added over IPC).
    pub fn deco_for(&self, c: &Client) -> crate::rules::Deco {
        let (app_id, title) = (c.app_id(), c.title());
        let f = self.facts(c, &app_id, &title);
        let rules: Vec<&crate::rules::Rule> = self.config.rules.iter().chain(&self.config_file.ipc_rules).collect();
        crate::rules::resolve_deco(&self.config.deco, &rules, &f, &self.config.vars)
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
        }
    }

    pub fn spawn(&self, cmd: &str, args: &[String]) {
        let mut c = self.command(cmd);
        c.args(args);
        crate::hooks::run_apart(c, &format!("spawn {cmd}"));
    }

    // ---- config -------------------------------------------------------------------------

    pub fn reload_config(&mut self) -> Result<(), String> {
        match Config::load(self.config_file.path.as_deref()) {
            Ok(c) => {
                let before = std::mem::replace(&mut self.config, c);
                // A mode that is gone could not be left with the keys it had.
                self.keys_reset();
                self.config_file.ipc_rules.clear();
                // Shader files may have changed (saving one is what reloaded the config).
                self.shaders.programs.clear();
                self.shaders.errors.clear();
                self.pictures_refresh();
                self.apply_input_config(Some(before.keyboard.clone()));
                self.pointer_look.theme.configure(&self.config.cursor_theme, self.config.cursor_size);
                self.backend.config_changed(&self.config);
                self.udev_scan_connectors();
                self.headless_outputs();
                self.monitors_changed();
                self.config_file.error = None;
                self.config_file.rev += 1;
                self.deco_commit.increment();
                self.tile_begin_again(&before.tag_looks);
                self.retile_all();
                self.damage();
                Ok(())
            }
            Err(e) => {
                let msg = format!("{e:#}");
                tracing::warn!("config rejected: {msg}");
                self.config_file.error = Some(msg.clone());
                self.damage();
                Err(msg)
            }
        }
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
