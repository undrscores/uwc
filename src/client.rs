//! A window: what kind it is, where it rests on the canvas, and how it is drawn right now.

use smithay::{
    backend::renderer::element::Id,
    desktop::Window,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Rectangle, Size},
};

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
    /// Its tab, when it shares a frame (tabs.rs).
    pub tab_cell: crate::tabs::Cell,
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
    /// Where on it the pointer was when it lost the keyboard: how far across and down, 0 to 1.
    pub pointer: Option<(f64, f64)>,
    /// When it lost the keyboard, or opened without it.
    pub left: std::time::Instant,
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
    /// Its program allows one size only (many dialogs, some games).
    pub fn fixed_size(&self) -> bool {
        let (min, max) = self.limits;
        min.0 > 0 && min.1 > 0 && min == max
    }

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
            tab_cell: Default::default(),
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
            pointer: None,
            left: std::time::Instant::now(),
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

/// What a client is: a Wayland xdg-shell toplevel, or an X11 window through Xwayland.
#[derive(Clone)]
pub enum Shell {
    Wayland(Window),
    /// Boxed: an X11Surface is far larger than a Wayland window handle.
    X11(Box<smithay::xwayland::xwm::X11Surface>),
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
