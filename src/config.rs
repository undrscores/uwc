//! KDL config: `include`, `vars`, `options`, `binds`.
//!
//! The syntax is the one uwm uses (KDL v1, so `true`/`false` are bare). `config.def.kdl` is the
//! built-in default and the documentation; a user file only needs what it changes.
//! A file that fails to parse or validate is rejected as a whole.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use crate::{
    bindlist::BindLine,
    kdl::{self, Node, Val},
};
use anyhow::{anyhow, bail, Context, Result};
use smithay::input::keyboard::{xkb, Keysym};

/// The config as a file, and what was added to it since it was read.
pub struct ConfigFile {
    pub path: Option<PathBuf>,
    /// What is wrong with the file as it is now, if it was not taken.
    pub error: Option<String>,
    /// How often a config was applied.
    pub rev: u32,
    /// Rules added over IPC (`rule { ... }`), until the next reload.
    pub ipc_rules: Vec<crate::rules::Rule>,
}

pub const DEFAULT_CONFIG: &str = include_str!("../config.def.kdl");

pub type Color = [f32; 4];

/// A gradient: 2 to 6 colors along `angle` (CSS degrees: 0 = first color at the bottom, 90 = at the left).
#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    pub colors: Vec<Color>,
    pub angle: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModKey {
    Super,
    Alt,
    Ctrl,
    Shift,
}

impl ModKey {
    pub fn name(self) -> &'static str {
        match self {
            ModKey::Super => "Super",
            ModKey::Alt => "Alt",
            ModKey::Ctrl => "Ctrl",
            ModKey::Shift => "Shift",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub logo: bool,
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

impl Dir {
    /// Unit vector in canvas space (y grows downwards).
    pub fn vec(self) -> (f64, f64) {
        match self {
            Dir::Left => (-1.0, 0.0),
            Dir::Right => (1.0, 0.0),
            Dir::Up => (0.0, -1.0),
            Dir::Down => (0.0, 1.0),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// `none`: takes a bind away.
    None,
    Spawn(Vec<String>),
    SpawnSh(String),
    CloseWindow,
    Quit,
    ViewTag(usize),
    ToggleViewTag(usize),
    SendToTag(usize),
    ViewAll,
    ViewPrevious,
    /// The next tag (`by` 1) or the one before; `used`: only those with windows.
    CycleTag {
        by: i32,
        used: bool,
    },
    PowerOffMonitors,
    ViewHistory {
        back: bool,
    },
    FocusNext,
    FocusPrevious,
    /// Go to another window by when it was last used (switcher.rs): 1 = the one before this, -1 = the oldest.
    SwitchWindows(i32),
    FocusDirection(Dir),
    MoveWindow(Dir),
    MoveGroup(Dir),
    ResizeWindow(Dir),
    PanView(Dir),
    Zoom(f64),
    ZoomReset,
    CenterWindow,
    FitWindow,
    ToggleOverview,
    /// Take the keyboard back from a client that inhibited the shortcuts (works while inhibited).
    ToggleShortcutsInhibit,
    /// Label every window and jump to the one you type (see hints.rs).
    JumpHints,
    /// Switch to the next keyboard layout.
    NextLayout,
    /// Start a program, bring its window here, or hide it (summon.rs).
    ToggleApp {
        app_id: String,
        command: Vec<String>,
    },
    /// List the key binds on the screen, or stop doing so.
    ShowBinds,
    /// Tile the tag in use with a layout (and keep it tiled), tile it once, stop tiling it, or step to
    /// the next layout (tiling.rs).
    Tile(crate::layout::Layout),
    TileOnce(crate::layout::Layout),
    TileOff,
    /// (None is off; no list is all of them.)
    TileCycle(Vec<Option<crate::layout::Layout>>),
    TilePromote,
    /// Change the share the master column / first split takes, or the number of masters, by this much.
    TileRatio(f64),
    TileMasters(i32),
    /// Keep the focused window out of the layouts, or put it back.
    ToggleFloat,
    /// Take plain keys as the commands of `mode "NAME" { }` (again: stop doing so), or stop doing so.
    EnterMode(String),
    LeaveMode,
    ToggleFullscreen,
    ToggleWindowedFullscreen,
    ToggleMaximize,
    TogglePin,
    ToggleAbove,
    MinimizeWindow,
    RestoreWindow,
    /// Multiply the focused window's own scale.
    ScaleWindow(f64),
    ScaleWindowReset,
    /// 0-based slot.
    BookmarkSave(usize),
    BookmarkGoto(usize),
    DragMove,
    /// With the windows next to it (group.rs).
    DragMoveGroup,
    DragResize,
    DragPan,
    SwitchVt(i32),
}

impl Action {
    /// One written on a line, as in a bind: `focus-direction "left"`. For the control socket, so not the ones that run
    /// a program (docs/SECURITY.md) or need a mouse button.
    pub fn from_line(line: &str) -> Result<Action> {
        let nodes = kdl::parse(line).map_err(|e| anyhow!("{e}"))?;
        let [n] = nodes.as_slice() else { bail!("expected one action") };
        if !n.kids.is_empty() || !n.props.is_empty() {
            bail!("an action is a name and what it takes, as in `focus-direction \"left\"`");
        }
        let action = parse_action(n)?;
        match &action {
            Action::Spawn(_) | Action::SpawnSh(_) => bail!("`{}` is for the config file only", n.name),
            Action::ToggleApp { command, .. } if !command.is_empty() => {
                bail!("`toggle-app` takes no command here, only the app-id: programs are started from the config")
            }
            Action::DragMove | Action::DragMoveGroup | Action::DragResize | Action::DragPan => {
                bail!("`{}` needs a mouse button", n.name)
            }
            _ => Ok(action),
        }
    }
}

/// What a tag has of its own: the colour behind the canvas, a background shader and a picture (None = the global
/// option), a name, and the layout it starts with.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TagLook {
    pub name: Option<String>,
    pub layout: Option<crate::layout::Layout>,
    pub root_color: Option<Color>,
    pub background_shader: Option<String>,
    pub background_image: Option<String>,
}

fn parse_tag_look(n: &Node, vars: &HashMap<String, String>) -> Result<(usize, TagLook)> {
    let t =
        n.args.first().and_then(Val::as_num).ok_or_else(|| anyhow!("`tag` needs a number, e.g. tag 2 {{ ... }}"))?;
    if t.fract() != 0.0 || t < 1.0 || t > crate::canvas::TAGCOUNT as f64 {
        bail!("tag must be 1 to {}", crate::canvas::TAGCOUNT);
    }
    let mut look = TagLook::default();
    for k in &n.kids {
        let arg = k.arg_str(0).ok_or_else(|| anyhow!("`{}` needs a value in quotes (line {})", k.name, k.line))?;
        match k.name.as_str() {
            "root-color" => look.root_color = Some(parse_color(arg, vars)?),
            "background-shader" => look.background_shader = Some(arg.to_string()),
            "background-image" => look.background_image = Some(arg.to_string()),
            "name" if !arg.is_empty() => look.name = Some(arg.to_string()),
            "layout" => {
                let l = crate::layout::Layout::parse(arg);
                let known = crate::layout::Layout::names();
                look.layout = Some(l.ok_or_else(|| anyhow!("a layout is one of: {known} (line {})", k.line))?);
            }
            other => {
                bail!(
                    "unknown tag option `{other}` (line {}); known: name, layout, root-color, background-shader, background-image",
                    k.line
                )
            }
        }
    }
    Ok((t as usize - 1, look))
}

#[derive(Debug, Clone)]
pub struct KeyBind {
    pub mods: Mods,
    pub sym: Keysym,
    pub action: Action,
    /// `allow-when-locked=true`: also on a locked screen.
    pub when_locked: bool,
    /// `repeat=true|false`: whether it runs again and again while the key is held; None = as the action does.
    pub repeat: Option<bool>,
    /// `on-release=true`: when the key is let go. A modifier key only counts when nothing else happened meanwhile
    /// (a tap of Super opens the menu, Super+T does not).
    pub on_release: bool,
}

impl KeyBind {
    pub fn repeats(&self) -> bool {
        let by_itself = matches!(
            self.action,
            Action::PanView(_)
                | Action::Zoom(_)
                | Action::MoveWindow(_)
                | Action::MoveGroup(_)
                | Action::ResizeWindow(_)
                | Action::ScaleWindow(_)
                | Action::TileRatio(_)
                | Action::SwitchWindows(_)
        );
        self.repeat.unwrap_or(by_itself)
    }
}

#[derive(Debug, Clone)]
pub struct MouseBind {
    pub mods: Mods,
    pub button: u32,
    pub action: Action,
}

/// `swipe` or `pinch` in a `gestures { }` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureKind {
    Swipe,
    Pinch,
}

/// What one touchpad gesture does, from `gestures { swipe 3 { pan; } ... }`.
#[derive(Debug, Clone, PartialEq)]
pub enum GestureBind {
    /// Send the gesture to the client under the pointer (zwp-pointer-gestures-v1, e.g. a browser's pinch).
    Client,
    /// Pan the view with the fingers while they move; release while moving and it coasts on.
    Pan,
    /// Zoom the view with the pinch while it runs.
    Zoom,
    /// libinput reports a swipe as a pinch on some trackpads (the Magic Trackpad does): handle the
    /// pinch per the `swipe N` binds for its finger count.
    AsSwipe,
    /// Run this action when the fingers lift.
    Act(Action),
}

/// One `gestures { }` line: `swipe 4 left { focus-direction left; }`.
#[derive(Debug, Clone, PartialEq)]
pub struct GestureEntry {
    pub kind: GestureKind,
    pub fingers: u32,
    pub dir: Option<Dir>,
    pub bind: GestureBind,
}

/// The gesture defaults (uwm's): a 3-finger swipe pans the view, a 4-finger swipe focuses the
/// neighbouring window in the swipe's direction, a 2-finger pinch zooms. A pinch reported with a
/// finger count that has swipe binds is treated as that swipe (see GestureBind::AsSwipe's note).
pub fn default_gestures() -> Vec<GestureEntry> {
    let mut v = vec![GestureEntry { kind: GestureKind::Swipe, fingers: 3, dir: None, bind: GestureBind::Pan }];
    // The canvas follows the fingers, so a swipe left acts on what was to the right (uwm's rule).
    for (d, opposite) in [(Dir::Left, Dir::Right), (Dir::Right, Dir::Left), (Dir::Up, Dir::Down), (Dir::Down, Dir::Up)]
    {
        v.push(GestureEntry {
            kind: GestureKind::Swipe,
            fingers: 4,
            dir: Some(d),
            bind: GestureBind::Act(Action::FocusDirection(opposite)),
        });
    }
    v.push(GestureEntry { kind: GestureKind::Pinch, fingers: 2, dir: None, bind: GestureBind::Zoom });
    v
}

/// The direction a swipe of `(dx, dy)` mostly went, if it travelled at least `threshold` that way.
pub fn swipe_direction(dx: f64, dy: f64, threshold: f64) -> Option<Dir> {
    let (along, dir) = if dx.abs() >= dy.abs() {
        (dx.abs(), if dx < 0.0 { Dir::Left } else { Dir::Right })
    } else {
        (dy.abs(), if dy < 0.0 { Dir::Up } else { Dir::Down })
    };
    (along >= threshold).then_some(dir)
}

/// `input { keyboard { ... } }`. Empty strings mean "from XKB_DEFAULT_*".
#[derive(Debug, Clone, PartialEq)]
pub struct Keyboard {
    pub rules: String,
    pub model: String,
    pub layout: String,
    pub variant: String,
    pub options: Option<String>,
    pub repeat_rate: i32,
    pub repeat_delay: i32,
    /// Num Lock is on at the start.
    pub numlock: bool,
}

impl Default for Keyboard {
    fn default() -> Self {
        Keyboard {
            rules: String::new(),
            model: String::new(),
            layout: String::new(),
            variant: String::new(),
            options: None,
            repeat_rate: 25,
            repeat_delay: 600,
            numlock: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollMethod {
    None,
    TwoFinger,
    Edge,
    OnButtonDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickMethod {
    None,
    ButtonAreas,
    Clickfinger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccelProfile {
    Flat,
    Adaptive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendEvents {
    Enabled,
    Disabled,
    DisabledOnExternalMouse,
}

/// `input { touchpad { ... } }` / `mouse { ... }`: libinput settings; `None` keeps the device default.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pointer {
    pub tap: Option<bool>,
    pub tap_and_drag: Option<bool>,
    pub drag_lock: Option<bool>,
    pub natural_scroll: Option<bool>,
    pub disable_while_typing: Option<bool>,
    pub left_handed: Option<bool>,
    pub middle_emulation: Option<bool>,
    pub scroll_method: Option<ScrollMethod>,
    pub click_method: Option<ClickMethod>,
    pub accel_profile: Option<AccelProfile>,
    pub accel_speed: Option<f64>,
    /// true = left/right/middle for 1/2/3 fingers ("lrm"), false = "lmr".
    pub tap_button_map_lrm: Option<bool>,
    pub send_events: Option<SendEvents>,
    /// What apps get of the scrolling: 0.5 is half.
    pub scroll_factor: Option<f64>,
}

impl Pointer {
    /// These settings, and `base` for what they leave open.
    fn over(self, base: Pointer) -> Pointer {
        macro_rules! over {
            ($($field:ident)*) => { Pointer { $($field: self.$field.or(base.$field)),* } };
        }
        over!(tap tap_and_drag drag_lock natural_scroll disable_while_typing left_handed middle_emulation scroll_method
              click_method accel_profile accel_speed tap_button_map_lrm send_events scroll_factor)
    }
}

/// The settings of pointer devices: per kind, and for the ones with a name that fits, in file order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pointers {
    pub touchpad: Pointer,
    pub mouse: Pointer,
    pub devices: Vec<(String, Pointer)>,
    /// The monitor a device (a touchscreen, a drawing tablet) covers.
    pub outputs: Vec<(String, String)>,
}

impl Pointers {
    pub fn of(&self, name: &str, touchpad: bool) -> Pointer {
        let base = if touchpad { self.touchpad } else { self.mouse };
        let its = self.devices.iter().filter(|(pattern, _)| crate::rules::glob(pattern, name));
        its.fold(base, |all, (_, p)| p.over(all))
    }

    /// The monitor that device `name` covers, if its settings say so.
    pub fn output_of(&self, name: &str) -> Option<&str> {
        let its = self.outputs.iter().rev().find(|(pattern, _)| crate::rules::glob(pattern, name));
        its.map(|(_, output)| output.as_str())
    }
}

/// `monitor "NAME" { mode W H [HZ]; scale S; transform "90" }`.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorConfig {
    pub name: String,
    pub mode: Option<(i32, i32, Option<f64>)>,
    pub scale: Option<f64>,
    pub transform: Option<smithay::utils::Transform>,
    /// The top-left corner in the global input space, logical px (else to the right of the others).
    pub position: Option<(i32, i32)>,
    pub off: bool,
    pub vrr: Vrr,
}

/// When a monitor uses a variable refresh rate (vrr.rs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Vrr {
    #[default]
    Off,
    On,
    /// While a fullscreen window is on it.
    Fullscreen,
}

impl Vrr {
    pub const WORDS: [(&'static str, Vrr); 3] = [("off", Vrr::Off), ("on", Vrr::On), ("fullscreen", Vrr::Fullscreen)];

    pub fn parse(word: &str) -> Option<Vrr> {
        Self::WORDS.iter().find(|(w, _)| *w == word).map(|(_, v)| *v)
    }

    pub fn word(self) -> &'static str {
        Self::WORDS.iter().find(|(_, v)| *v == self).map_or("", |(w, _)| w)
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub mod_key: ModKey,
    pub sloppy_focus: bool,
    pub warp_cursor: bool,
    pub root_color: Color,
    pub fullscreen_bg: Color,
    /// Window decoration: the options (rules override them per window).
    pub deco: crate::rules::Deco,
    /// `rule { }` sections, in file order.
    pub rules: Vec<crate::rules::Rule>,
    /// The `vars` of the file, so IPC `set` can use them too.
    pub vars: HashMap<String, String>,
    pub pan_step: f64,
    /// How long bars, launchers and notifications take to fade in and out.
    pub layer_ms: f64,
    /// How much windows that glide or grow swing past where they are going: 0 not at all, 1 a lot.
    pub bounce: f64,
    /// How long eased view moves (pan keys, centre, fit, bookmarks, home) take; 0 = jump.
    pub view_ms: f64,
    /// How long a view has to be still for `view-back` to return to it.
    pub view_history_ms: f64,
    pub pan_momentum_ms: f64,
    /// Screen px the view moves per unit of swipe-pan finger travel (the canvas follows the fingers).
    pub swipe_gain: f64,
    /// Finger travel (same units as the swipe deltas) before a directional swipe counts as that direction.
    pub swipe_threshold: f64,
    pub edge_pan_size: f64,
    pub hint_keys: String,
    /// The window switcher: which windows, how long it waits before it shows, how high the previews are.
    pub switcher_windows: crate::switcher::Offer,
    pub switcher_delay_ms: f64,
    pub switcher_preview_size: f64,
    pub tile_gap: i32,
    pub tile_inner_gap: i32,
    /// Canvas px between a maximized window and what it fills.
    pub maximize_gap: f64,
    pub tile_ratio: f64,
    pub tile_masters: u32,
    pub tile_row_width: f64,
    pub snap_distance: f64,
    pub snap_grid: f64,
    pub snap_color: Color,
    pub hint_scale: f64,
    /// Windows show their title below this zoom (0 = never), this many screen px per font px large.
    pub title_below_zoom: f64,
    pub title_scale: f64,
    pub focus_on_activation: crate::activation::FocusOn,
    /// Input turns the monitors on when all of them are off.
    pub wake_on_input: bool,
    pub offscreen_marks: crate::marks::Which,
    /// Screen px.
    pub offscreen_mark_size: f64,
    /// Screen px per font px of uwc's own messages (notice.rs).
    pub message_scale: f64,
    pub show_config_errors: bool,
    pub show_key_mode: bool,
    pub edge_pan_speed: f64,
    /// A new window fades in and grows from `open_scale` over this long (0 = appears at once).
    pub open_ms: f64,
    pub open_scale: f64,
    /// Windows moved by key or IPC glide for this long (dragging is always instant); 0 = jump.
    pub move_ms: f64,
    /// Windows that come into view with a tag switch fade in over this long; 0 = appear at once.
    pub tag_ms: f64,
    /// A closing window fades out (towards `open_scale`) over this long; 0 = vanishes at once.
    pub close_ms: f64,
    /// The focus look (border, shadow, dim) crossfades between windows over this long; 0 = jumps.
    pub focus_ms: f64,
    pub move_step: f64,
    /// Windows at most this far apart move together in a group.
    pub group_gap: f64,
    pub zoom_scroll: f64,
    /// Zoom is told to clients only after it stayed put this long.
    pub zoom_settle_ms: f64,
    /// Bounds of the zoom factor clients are asked to render for.
    pub zoom_render_scale_min: f64,
    pub zoom_render_scale_max: f64,
    pub new_window_placement: crate::placement::Placement,
    pub new_window_gap: f64,
    pub new_window_offset: i32,
    /// xcursor theme ("" = $XCURSOR_THEME, else "default") and size in px.
    pub cursor_theme: String,
    pub cursor_size: u32,
    /// Hide the pointer image while a client gets keys, and after this long without use (0 = never).
    pub cursor_hide_typing: bool,
    pub cursor_hide_ms: f64,
    /// Real session only: use the GPU's cursor plane for the pointer.
    pub hardware_cursor: bool,
    /// Real session only: let a fullscreen-sized client buffer go straight to the screen.
    pub direct_scanout: bool,
    /// Real session only: offer linux-drm-syncobj-v1 when the GPU supports it.
    pub explicit_sync: bool,
    /// Real session only: offer dmabuf buffers to output capture clients (wlr-screencopy, ext-image-copy-capture).
    pub capture_dmabuf: bool,
    /// A GLSL file drawing the background behind everything ("" = root-color).
    pub background_shader: String,
    /// A picture behind everything (picture.rs): the file, how it lies on the canvas, screen px per picture px at
    /// zoom 1, and how far it follows the view (1 = it is on the canvas, 0 = it stays put).
    pub background_image: String,
    pub background_image_mode: crate::picture::Mode,
    pub background_image_scale: f64,
    pub background_image_parallax: f64,
    /// Remember the canvas (views, window layouts) across restarts.
    pub session_restore: bool,
    /// Run Xwayland so X11 apps work (real sessions only).
    pub xwayland: bool,
    /// Where relative paths in the config (shaders) are resolved from.
    pub dir: PathBuf,
    pub keys: Vec<KeyBind>,
    pub mouse: Vec<MouseBind>,
    pub wheel: Vec<crate::wheel::WheelBind>,
    /// `mode "NAME" { }` sections.
    pub modes: Vec<(String, Vec<KeyBind>)>,
    /// All of them, to show.
    pub bind_lines: Vec<BindLine>,
    /// `gestures { }` entries; starts as the defaults and file entries replace per key.
    pub gestures: Vec<GestureEntry>,
    pub hooks: crate::hooks::Hooks,
    /// What to do once uwc is up.
    pub startup: Vec<Action>,
    /// Variables for the programs uwc starts; `None` takes one away.
    pub environment: Vec<(String, Option<String>)>,
    /// `hot-zones { top-left { action; } ... }`.
    pub hot_zones: Vec<(crate::hotzones::Zone, Action)>,
    pub hot_zone_size: f64,
    pub per_window_layout: bool,
    pub hot_zone_delay_ms: f64,
    /// `tag N { ... }`: what a tag looks like, over the global options (index = tag - 1).
    pub tag_looks: Vec<TagLook>,
    pub keyboard: Keyboard,
    pub pointers: Pointers,
    pub monitors: Vec<MonitorConfig>,
    /// Every file that went into this config (the main one and its includes), for watching.
    pub files: Vec<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Config::parse(DEFAULT_CONFIG, None).expect("built-in config.def.kdl must be valid")
    }
}

pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;
pub const BTN_SIDE: u32 = 0x113;
pub const BTN_EXTRA: u32 = 0x114;

pub fn config_path(arg: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = arg {
        return Some(p.into());
    }
    if let Some(p) = std::env::var_os("UWC_CONFIG") {
        return Some(p.into());
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".config")))?;
    Some(base.join("uwc/config.kdl"))
}

impl Config {
    /// Built-in defaults overlaid with the user's file (if it exists).
    pub fn load(path: Option<&Path>) -> Result<Config> {
        whole(Config::load_what_works(path))
    }

    /// The config file without the lines that are wrong, and what is wrong with them. A session starts with
    /// this: one typo must not lock anyone out.
    pub fn load_what_works(path: Option<&Path>) -> (Config, Vec<String>) {
        let Some(path) = path.filter(|p| p.exists()) else {
            return (Config::default(), Vec::new());
        };
        match std::fs::read_to_string(path) {
            Ok(text) => Config::parse_what_works(&text, Some(path)),
            Err(e) => (Config::defaults_for(Some(path)), vec![format!("reading {}: {e}", path.display())]),
        }
    }

    /// Parse `text` on top of the built-in defaults. `path` is where includes are resolved from.
    pub fn parse(text: &str, path: Option<&Path>) -> Result<Config> {
        whole(Config::parse_what_works(text, path))
    }

    /// The defaults in place of a file that cannot be read, which is watched all the same.
    fn defaults_for(path: Option<&Path>) -> Config {
        Config { files: path.iter().map(|p| p.to_path_buf()).collect(), ..Config::default() }
    }

    /// `parse`, going on after an error. A file that is not KDL at all gives the defaults.
    fn parse_what_works(text: &str, path: Option<&Path>) -> (Config, Vec<String>) {
        let mut doc = match kdl::parse(text) {
            Ok(d) => d,
            Err(e) => return (Config::defaults_for(path), vec![e.to_string()]),
        };
        let mut wrong = Problems::default();
        let mut files = Vec::new();
        let defaults = if path.is_some() {
            Some(kdl::parse(DEFAULT_CONFIG).expect("built-in config.def.kdl must be valid"))
        } else {
            None
        };
        if let Some(p) = path {
            files.push(p.to_path_buf());
            let dir = p.parent().unwrap_or(Path::new("."));
            let mut depth = 0;
            expand_includes(&mut doc, dir, &mut files, &mut depth, &mut wrong);
        }

        // The user's binds replace the default section as a whole, like in uwm, unless they say `defaults=true`;
        // options merge.
        let mut nodes: Vec<Node> = Vec::new();
        if let Some(d) = defaults {
            let has = |n: &Node| n.props.iter().any(|(k, v)| k == "defaults" && v.as_bool() == Some(true));
            let mut binds = doc.iter().filter(|n| n.name == "binds").peekable();
            let user_has_binds = binds.peek().is_some() && !binds.any(has);
            nodes.extend(d.into_iter().filter(|n| !(user_has_binds && n.name == "binds")));
        }
        let built_in = nodes.len();
        nodes.extend(doc);

        let mut vars = HashMap::new();
        for n in nodes.iter().filter(|n| n.name == "vars") {
            for v in &n.kids {
                let val =
                    v.arg_str(0).ok_or_else(|| anyhow!("vars: `{}` needs a color string (line {})", v.name, v.line));
                if let Some(val) = wrong.unless(val) {
                    vars.insert(v.name.clone(), val.to_string());
                }
            }
        }

        let mut cfg = Config {
            mod_key: ModKey::Super,
            sloppy_focus: true,
            warp_cursor: true,
            root_color: [0.133, 0.133, 0.133, 1.0],
            fullscreen_bg: [0.0, 0.0, 0.0, 1.0],
            deco: crate::rules::Deco::default(),
            rules: Vec::new(),
            vars: HashMap::new(),
            pan_step: 200.0,
            view_ms: 180.0,
            view_history_ms: 600.0,
            pan_momentum_ms: 600.0,
            swipe_gain: 2.0,
            swipe_threshold: 60.0,
            edge_pan_size: 12.0,
            hint_keys: "asdfghjkl".into(),
            switcher_windows: crate::switcher::Offer::All,
            switcher_delay_ms: 120.0,
            switcher_preview_size: 150.0,
            maximize_gap: 0.0,
            tile_gap: 12,
            tile_inner_gap: 12,
            tile_ratio: 0.55,
            tile_masters: 1,
            tile_row_width: 0.5,
            snap_distance: 8.0,
            snap_grid: 0.0,
            snap_color: [1.0, 0.416, 0.757, 1.0],
            hint_scale: 3.0,
            title_below_zoom: 0.4,
            title_scale: 2.0,
            focus_on_activation: crate::activation::FocusOn::Input,
            wake_on_input: true,
            offscreen_marks: crate::marks::Which::All,
            offscreen_mark_size: 4.0,
            message_scale: 2.0,
            show_config_errors: true,
            show_key_mode: true,
            edge_pan_speed: 900.0,
            open_ms: 160.0,
            open_scale: 0.92,
            bounce: 0.0,
            layer_ms: 120.0,
            move_ms: 140.0,
            tag_ms: 140.0,
            close_ms: 160.0,
            focus_ms: 0.0,
            move_step: 50.0,
            group_gap: 24.0,
            zoom_scroll: 1.1,
            zoom_settle_ms: 200.0,
            zoom_render_scale_min: 1.0,
            zoom_render_scale_max: 3.0,
            new_window_placement: crate::placement::Placement::Free,
            new_window_gap: 16.0,
            new_window_offset: 32,
            cursor_theme: String::new(),
            cursor_size: 24,
            cursor_hide_typing: false,
            cursor_hide_ms: 0.0,
            hardware_cursor: true,
            direct_scanout: true,
            explicit_sync: true,
            capture_dmabuf: false,
            background_shader: String::new(),
            background_image: String::new(),
            background_image_mode: crate::picture::Mode::Tile,
            background_image_scale: 1.0,
            background_image_parallax: 1.0,
            session_restore: true,
            xwayland: true,
            dir: path.and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default(),
            keys: Vec::new(),
            mouse: Vec::new(),
            wheel: Vec::new(),
            modes: Vec::new(),
            bind_lines: Vec::new(),
            gestures: default_gestures(),
            hooks: Default::default(),
            startup: Vec::new(),
            environment: Vec::new(),
            hot_zones: Vec::new(),
            hot_zone_size: 2.0,
            per_window_layout: false,
            hot_zone_delay_ms: 250.0,
            tag_looks: vec![TagLook::default(); crate::canvas::TAGCOUNT],
            keyboard: Keyboard::default(),
            pointers: Pointers::default(),
            monitors: Vec::new(),
            files,
        };
        cfg.vars = vars.clone();
        // Options first, so `mod-key` applies to every bind whatever the section order.
        for n in &nodes {
            match n.name.as_str() {
                "vars" | "include" | "binds" | "mode" => {}
                // uwm's `grid`, accepted at the top level too, ignored (see set_option).
                "grid" => {}
                "hot-zones" => {
                    for z in &n.kids {
                        let what = || format!("hot zone `{}` (line {})", z.name, z.line);
                        if let Some((zone, action)) = wrong.unless(parse_hot_zone(z).with_context(what)) {
                            cfg.hot_zones.retain(|(h, _)| *h != zone);
                            cfg.hot_zones.push((zone, action));
                        }
                    }
                }
                "tag" => {
                    let look = parse_tag_look(n, &vars).with_context(|| format!("tag (line {})", n.line));
                    if let Some((i, look)) = wrong.unless(look) {
                        cfg.tag_looks[i] = look;
                    }
                }
                "hooks" => {
                    let hooks = crate::hooks::Hooks::parse(n).with_context(|| format!("hooks (line {})", n.line));
                    cfg.hooks = wrong.unless(hooks).unwrap_or_default();
                }
                "startup" => {
                    for a in &n.kids {
                        let what = || format!("startup, `{}` (line {})", a.name, a.line);
                        cfg.startup.extend(wrong.unless(parse_action(a).with_context(what)));
                    }
                }
                "environment" => {
                    for v in &n.kids {
                        let what = || format!("environment, `{}` (line {})", v.name, v.line);
                        cfg.environment.extend(wrong.unless(parse_variable(v).with_context(what)));
                    }
                }
                "gestures" => {
                    for g in &n.kids {
                        let what = || format!("gesture `{}` (line {})", g.name, g.line);
                        wrong.unless(cfg.add_gesture(g).with_context(what));
                    }
                }
                "rule" => {
                    let r = crate::rules::Rule::parse(n, &vars).with_context(|| format!("rule (line {})", n.line));
                    cfg.rules.extend(wrong.unless(r));
                }
                "options" => {
                    for o in &n.kids {
                        let what = || format!("option `{}` (line {})", o.name, o.line);
                        wrong.unless(cfg.set_option(o, &vars).with_context(what));
                    }
                }
                "input" => {
                    for s in &n.kids {
                        let r = match s.name.as_str() {
                            // All or nothing: half a keymap may not compile.
                            "keyboard" => {
                                let mut k = cfg.keyboard.clone();
                                parse_keyboard(s, &mut k).map(|()| cfg.keyboard = k)
                            }
                            "touchpad" => parse_pointer(s, &mut cfg.pointers.touchpad),
                            "mouse" => parse_pointer(s, &mut cfg.pointers.mouse),
                            "device" => parse_device(s, &mut cfg.pointers),
                            _ => Err(anyhow!("unknown input section")),
                        };
                        wrong.unless(r.with_context(|| format!("input {} (line {})", s.name, s.line)));
                    }
                }
                "monitor" => {
                    let m = parse_monitor(n).with_context(|| format!("monitor (line {})", n.line));
                    if let Some(m) = wrong.unless(m) {
                        // A later section for the same output replaces the earlier one.
                        cfg.monitors.retain(|o| o.name != m.name);
                        cfg.monitors.push(m);
                    }
                }
                other => {
                    let known = [
                        "options",
                        "input",
                        "binds",
                        "mode",
                        "gestures",
                        "monitor",
                        "tag",
                        "rule",
                        "hooks",
                        "hot-zones",
                        "startup",
                        "environment",
                        "include",
                        "vars",
                    ];
                    wrong.add(format!(
                        "unknown section `{other}` (line {}){}",
                        n.line,
                        crate::completions::did_you_mean(other, known)
                    ))
                }
            }
        }
        // Shader files and pictures are watched like includes: saving one reloads the config, which reads it again.
        let mut shaders: Vec<String> = vec![cfg.background_shader.clone(), cfg.deco.border_shader.clone()];
        shaders.push(cfg.background_image.clone());
        shaders
            .extend(cfg.tag_looks.iter().flat_map(|l| [&l.background_shader, &l.background_image]).flatten().cloned());
        for n in nodes.iter().filter(|n| n.name == "rule") {
            shaders.extend(
                n.kids.iter().filter(|k| k.name == "border-shader").filter_map(|k| k.arg_str(0).map(str::to_string)),
            );
        }
        for s in shaders.into_iter().filter(|s| !s.is_empty()) {
            let p = resolve(&s, &cfg.dir);
            if !cfg.files.contains(&p) {
                cfg.files.push(p);
            }
        }
        for (i, n) in nodes.iter().enumerate().filter(|(_, n)| n.name == "binds") {
            if i >= built_in {
                // Yours go over the built-in ones. (Of two that come to the same key otherwise, such as Mod+1 and
                // Mod+Alt+1 where Mod is Alt, the first counts.)
                let yours = n.kids.iter().filter_map(|b| parse_bind(b, cfg.mod_key).ok());
                let yours: Vec<Trigger> = yours.map(|b| b.trigger()).collect();
                cfg.drop_binds(&yours);
            }
            for (p, _) in n.props.iter().filter(|(p, v)| p != "defaults" || v.as_bool().is_none()) {
                wrong.add(format!("`binds` takes defaults=true, not `{p}` like this (line {})", n.line));
            }
            for b in &n.kids {
                wrong.unless(cfg.add_bind(b).with_context(|| format!("bind `{}` (line {})", b.name, b.line)));
            }
        }
        for n in nodes.iter().filter(|n| n.name == "mode") {
            let Some(name) = n.arg_str(0) else {
                wrong.add(format!("mode needs a name (line {})", n.line));
                continue;
            };
            let mut keys = Vec::new();
            cfg.bind_lines.retain(|l| l.mode.as_deref() != Some(name));
            for b in &n.kids {
                let what = || format!("mode \"{name}\", bind `{}` (line {})", b.name, b.line);
                match wrong.unless(parse_bind(b, cfg.mod_key).with_context(what)) {
                    Some(Bind::Key(k)) => {
                        let trigger = Trigger::Key(k.mods, k.sym, k.on_release);
                        cfg.bind_lines.extend(BindLine::new(b, Some(name), cfg.mod_key, trigger));
                        keys.push(k);
                    }
                    Some(Bind::Mouse(_) | Bind::Wheel(_)) => {
                        wrong.add(format!("{}: only keys can be bound in a mode", what()))
                    }
                    None => {}
                }
            }
            // A later section replaces an earlier one of that name (the default's).
            cfg.modes.retain(|(m, _)| m != name);
            cfg.modes.push((name.to_string(), keys));
        }
        let binds = cfg.keys.iter().chain(cfg.modes.iter().flat_map(|(_, k)| k)).map(|b| &b.action);
        for action in binds.chain(cfg.mouse.iter().map(|b| &b.action)).chain(cfg.wheel.iter().map(|b| &b.action)) {
            if let Action::EnterMode(m) = action {
                if cfg.mode(m).is_none() {
                    wrong.add(format!("enter-mode \"{m}\": there is no `mode \"{m}\" {{ ... }}` section"));
                }
            }
        }
        (cfg, wrong.0)
    }

    /// The key binds of a mode.
    pub fn mode(&self, name: &str) -> Option<&[KeyBind]> {
        self.modes.iter().find(|(m, _)| m == name).map(|(_, keys)| keys.as_slice())
    }

    fn set_option(&mut self, n: &Node, vars: &HashMap<String, String>) -> Result<()> {
        use crate::{
            completions::did_you_mean,
            options::{set, DECO, GLOBAL},
        };
        if set(DECO, &mut self.deco, n, vars)? || set(GLOBAL, self, n, vars)? {
            return Ok(());
        }
        // uwm's `grid` (a grid drawn on the canvas): accepted so uwm themes load as a whole; uwc
        // draws the canvas grid with a background-shader (see shaders/) and snaps with snap-grid.
        if n.name == "grid" {
            tracing::debug!("ignoring uwm's `grid` option (line {}); use background-shader / snap-grid", n.line);
            return Ok(());
        }
        let names = DECO.iter().map(|o| o.name).chain(GLOBAL.iter().map(|o| o.name));
        bail!("unknown option `{}`{}", n.name, did_you_mean(&n.name, names))
    }

    /// IPC `set`: one line of the `options` block (`focus-color "#ff8800"`), applied to a copy so a
    /// bad value changes nothing. `mod-key` is refused: the binds were built with the old one.
    pub fn set_line(&self, line: &str) -> Result<Config> {
        let nodes = kdl::parse(line).map_err(|e| anyhow!("{e}"))?;
        let [n] = nodes.as_slice() else { bail!("expected one option") };
        if n.name == "mod-key" {
            bail!("mod-key can only be changed in the config file");
        }
        let mut c = self.clone();
        c.set_option(n, &self.vars).with_context(|| format!("option `{}`", n.name))?;
        Ok(c)
    }

    /// The binds there are make room for the ones that are to come.
    fn drop_binds(&mut self, for_these: &[Trigger]) {
        let stays = |t: Trigger| !for_these.contains(&t);
        self.keys.retain(|k| stays(Trigger::Key(k.mods, k.sym, k.on_release)));
        self.mouse.retain(|m| stays(Trigger::Mouse(m.mods, m.button)));
        self.wheel.retain(|w| stays(Trigger::Wheel(w.mods, w.dir)));
        self.bind_lines.retain(|l| stays(l.trigger));
    }

    fn add_bind(&mut self, n: &Node) -> Result<()> {
        let bind = parse_bind(n, self.mod_key)?;
        let trigger = bind.trigger();
        if *bind.action() == Action::None {
            return Ok(());
        }
        match bind {
            Bind::Key(k) => self.keys.push(k),
            Bind::Mouse(m) => self.mouse.push(m),
            Bind::Wheel(w) => self.wheel.push(w),
        }
        self.bind_lines.extend(BindLine::new(n, None, self.mod_key, trigger));
        Ok(())
    }

    /// One `gestures { }` line: `swipe 4 left { focus-direction left; }`, `pinch 2 { zoom; }`, ...
    fn add_gesture(&mut self, n: &Node) -> Result<()> {
        let kind = match n.name.as_str() {
            "swipe" => GestureKind::Swipe,
            "pinch" => GestureKind::Pinch,
            other => bail!("unknown gesture `{other}`; known: swipe, pinch"),
        };
        let fingers = n
            .args
            .first()
            .and_then(Val::as_num)
            .filter(|f| f.fract() == 0.0 && (1.0..=10.0).contains(f))
            .ok_or_else(|| anyhow!("`{}` needs a finger count from 1 to 10", n.name))? as u32;
        let dir = match n.args.get(1).and_then(Val::as_str) {
            None => None,
            Some("left") => Some(Dir::Left),
            Some("right") => Some(Dir::Right),
            Some("up") => Some(Dir::Up),
            Some("down") => Some(Dir::Down),
            Some(other) => bail!("unknown direction `{other}`; known: left, right, up, down"),
        };
        if kind == GestureKind::Pinch && dir.is_some() {
            bail!("a pinch has no direction");
        }
        if n.args.len() > 2 {
            bail!("`{} {fingers}` takes at most a direction, nothing more", n.name);
        }
        if n.kids.len() > 1 {
            bail!("`{} {fingers}` takes one handler, not {}", n.name, n.kids.len());
        }
        let act = n.kids.first().ok_or_else(|| anyhow!("`{} {fingers}` needs a handler in braces", n.name))?;
        if !act.kids.is_empty() {
            bail!("the handler of `{} {fingers}` takes no block", n.name);
        }
        let bind = match act.name.as_str() {
            "client" => GestureBind::Client,
            "pan" => {
                if kind == GestureKind::Pinch || dir.is_some() {
                    bail!("`pan` is a whole-swipe handler, not a pinch or direction one");
                }
                GestureBind::Pan
            }
            "zoom" => {
                if kind == GestureKind::Swipe || dir.is_some() {
                    bail!("`zoom` is a whole-pinch handler, not a swipe or direction one");
                }
                GestureBind::Zoom
            }
            "swipe" => {
                if kind == GestureKind::Swipe {
                    bail!("a swipe is already a swipe");
                }
                GestureBind::AsSwipe
            }
            _ => {
                // In a directional entry, `focus-direction` with no argument takes the entry's direction.
                let node = if act.name == "focus-direction" && act.args.is_empty() {
                    match dir {
                        Some(d) => Node {
                            args: vec![Val::Str(
                                match d {
                                    Dir::Left => "left",
                                    Dir::Right => "right",
                                    Dir::Up => "up",
                                    Dir::Down => "down",
                                }
                                .to_string(),
                            )],
                            ..act.clone()
                        },
                        None => act.clone(),
                    }
                } else {
                    act.clone()
                };
                GestureBind::Act(parse_action(&node)?)
            }
        };
        // A direction-less entry replaces every entry for the same kind and finger count, so
        // `swipe 4 { client; }` turns off all four 4-finger directions at once.
        match dir {
            Some(d) => self.gestures.retain(|g| !(g.kind == kind && g.fingers == fingers && g.dir == Some(d))),
            None => self.gestures.retain(|g| !(g.kind == kind && g.fingers == fingers)),
        }
        self.gestures.push(GestureEntry { kind, fingers, dir, bind });
        Ok(())
    }

    /// The plan for a swipe with `fingers` fingers; `None` = forward it to the client under the pointer.
    pub fn swipe_plan(&self, fingers: u32) -> Option<crate::state::Gesture> {
        let dirs: Vec<(Dir, Action)> = self
            .gestures
            .iter()
            .filter(|g| g.kind == GestureKind::Swipe && g.fingers == fingers && g.dir.is_some())
            .filter_map(|g| match &g.bind {
                GestureBind::Act(a) => g.dir.map(|d| (d, a.clone())),
                _ => None,
            })
            .collect();
        if !dirs.is_empty() {
            return Some(crate::state::Gesture::Dir { dirs, dx: 0.0, dy: 0.0 });
        }
        match self
            .gestures
            .iter()
            .find(|g| g.kind == GestureKind::Swipe && g.fingers == fingers && g.dir.is_none())
            .map(|g| &g.bind)
        {
            Some(GestureBind::Pan) => Some(crate::state::Gesture::Pan),
            Some(GestureBind::Act(a)) => Some(crate::state::Gesture::End(a.clone())),
            _ => None,
        }
    }

    /// The plan for a pinch with `fingers` fingers; `None` = forward it to the client. With no
    /// `pinch N` entry a pinch falls back to the `swipe N` plan: libinput reports 3/4-finger swipes
    /// as pinches on some trackpads (the Magic Trackpad does).
    pub fn pinch_plan(&self, fingers: u32) -> Option<crate::state::Gesture> {
        match self
            .gestures
            .iter()
            .find(|g| g.kind == GestureKind::Pinch && g.fingers == fingers && g.dir.is_none())
            .map(|g| &g.bind)
        {
            Some(GestureBind::AsSwipe) => self.swipe_plan(fingers),
            Some(GestureBind::Zoom) => Some(crate::state::Gesture::Zoom { last: 1.0 }),
            Some(GestureBind::Act(a)) => Some(crate::state::Gesture::End(a.clone())),
            // Client; Pan is rejected at parse time for a pinch but means the same here.
            Some(GestureBind::Client | GestureBind::Pan) => None,
            None => self.swipe_plan(fingers),
        }
    }
}

/// Binds match on the lowercase keysym, so `Mod+Shift+H` matches whatever Shift+H produces.
pub fn lower(sym: Keysym) -> Keysym {
    // Only the ASCII letters have case pairs that matter for binds.
    let r = sym.raw();
    if (0x41..=0x5a).contains(&r) {
        Keysym::from(r + 0x20)
    } else {
        sym
    }
}

pub(crate) fn range(v: f64, lo: f64, hi: f64) -> Result<f64> {
    if v.is_finite() && v >= lo && v <= hi {
        Ok(v)
    } else {
        bail!("{v} is out of range ({lo} to {hi})")
    }
}

fn parse_keyboard(n: &Node, k: &mut Keyboard) -> Result<()> {
    for f in &n.kids {
        let s = || f.arg_str(0).map(str::to_string).ok_or_else(|| anyhow!("`{}` needs a string", f.name));
        let num = || f.args.first().and_then(Val::as_num).ok_or_else(|| anyhow!("`{}` needs a number", f.name));
        match f.name.as_str() {
            "xkb-rules" => k.rules = s()?,
            "xkb-model" => k.model = s()?,
            "xkb-layout" => k.layout = s()?,
            "xkb-variant" => k.variant = s()?,
            "xkb-options" => k.options = Some(s()?),
            "repeat-rate" => k.repeat_rate = range(num()?, 0.0, 1000.0)? as i32,
            "repeat-delay" => k.repeat_delay = range(num()?, 0.0, 10000.0)? as i32,
            "numlock" => k.numlock = flag(f)?,
            other => bail!("unknown keyboard setting `{other}`"),
        }
    }
    // A layout that does not compile rejects the whole config.
    let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let keymap = xkb::Keymap::new_from_names(
        &ctx,
        &k.rules,
        &k.model,
        &k.layout,
        &k.variant,
        k.options.clone(),
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    );
    if keymap.is_none() {
        bail!(
            "the keymap (layout `{}`, variant `{}`, options `{:?}`) does not compile",
            k.layout,
            k.variant,
            k.options
        );
    }
    Ok(())
}

/// A flag: `tap` alone means true, `tap false` sets it off.
fn flag(f: &Node) -> Result<bool> {
    match f.args.first() {
        None => Ok(true),
        Some(Val::Bool(b)) => Ok(*b),
        _ => bail!("`{}` takes nothing, true or false", f.name),
    }
}

/// `device "NAME" { ... }`: the settings of a pointer section, for the devices with that name.
fn parse_device(n: &Node, all: &mut Pointers) -> Result<()> {
    let name = n.arg_str(0).ok_or_else(|| anyhow!("a device needs its name (`uwc msg inputs` lists them)"))?;
    let (output, rest): (Vec<Node>, Vec<Node>) = n.kids.iter().cloned().partition(|k| k.name == "output");
    let mut p = Pointer::default();
    parse_pointer(&Node { kids: rest, ..n.clone() }, &mut p)?;
    all.devices.push((name.to_string(), p));
    if let Some(o) = output.last() {
        let monitor = o.arg_str(0).ok_or_else(|| anyhow!("`output` needs the name of a monitor"))?;
        all.outputs.push((name.to_string(), monitor.to_string()));
    }
    Ok(())
}

fn parse_pointer(n: &Node, p: &mut Pointer) -> Result<()> {
    for f in &n.kids {
        let s = || f.arg_str(0).ok_or_else(|| anyhow!("`{}` needs a string", f.name));
        match f.name.as_str() {
            "tap" => p.tap = Some(flag(f)?),
            "tap-and-drag" => p.tap_and_drag = Some(flag(f)?),
            "drag-lock" => p.drag_lock = Some(flag(f)?),
            "natural-scroll" => p.natural_scroll = Some(flag(f)?),
            "disable-while-typing" => p.disable_while_typing = Some(flag(f)?),
            "left-handed" => p.left_handed = Some(flag(f)?),
            "middle-emulation" => p.middle_emulation = Some(flag(f)?),
            "scroll-method" => {
                p.scroll_method = Some(match s()? {
                    "none" => ScrollMethod::None,
                    "two-finger" => ScrollMethod::TwoFinger,
                    "edge" => ScrollMethod::Edge,
                    "on-button-down" => ScrollMethod::OnButtonDown,
                    o => bail!("unknown scroll-method `{o}` (none, two-finger, edge, on-button-down)"),
                })
            }
            "click-method" => {
                p.click_method = Some(match s()? {
                    "none" => ClickMethod::None,
                    "button-areas" => ClickMethod::ButtonAreas,
                    "clickfinger" => ClickMethod::Clickfinger,
                    o => bail!("unknown click-method `{o}` (none, button-areas, clickfinger)"),
                })
            }
            "accel-profile" => {
                p.accel_profile = Some(match s()? {
                    "flat" => AccelProfile::Flat,
                    "adaptive" => AccelProfile::Adaptive,
                    o => bail!("unknown accel-profile `{o}` (flat, adaptive)"),
                })
            }
            "accel-speed" => {
                let v = f.args.first().and_then(Val::as_num).ok_or_else(|| anyhow!("accel-speed needs a number"))?;
                p.accel_speed = Some(range(v, -1.0, 1.0)?);
            }
            "scroll-factor" => {
                let v = f.args.first().and_then(Val::as_num).ok_or_else(|| anyhow!("scroll-factor needs a number"))?;
                p.scroll_factor = Some(range(v, 0.01, 100.0)?);
            }
            "tap-button-map" => {
                p.tap_button_map_lrm = Some(match s()? {
                    "lrm" => true,
                    "lmr" => false,
                    o => bail!("unknown tap-button-map `{o}` (lrm, lmr)"),
                })
            }
            "send-events" => {
                p.send_events = Some(match s()? {
                    "enabled" => SendEvents::Enabled,
                    "disabled" => SendEvents::Disabled,
                    "disabled-on-external-mouse" => SendEvents::DisabledOnExternalMouse,
                    o => bail!("unknown send-events `{o}` (enabled, disabled, disabled-on-external-mouse)"),
                })
            }
            other => bail!("unknown pointer setting `{other}`"),
        }
    }
    Ok(())
}

fn parse_monitor(n: &Node) -> Result<MonitorConfig> {
    use smithay::utils::Transform;
    let name = n.arg_str(0).ok_or_else(|| anyhow!("monitor needs an output name, e.g. monitor \"eDP-1\""))?;
    let mut m = MonitorConfig {
        name: name.into(),
        mode: None,
        scale: None,
        transform: None,
        position: None,
        off: false,
        vrr: Vrr::Off,
    };
    for f in &n.kids {
        let num = |i: usize| f.args.get(i).and_then(Val::as_num);
        match f.name.as_str() {
            "mode" => {
                let (w, h) = (num(0), num(1));
                let (Some(w), Some(h)) = (w, h) else { bail!("mode needs a width and a height") };
                let hz = match num(2) {
                    Some(hz) => Some(range(hz, 1.0, 1000.0)?),
                    None => None,
                };
                m.mode = Some((range(w, 1.0, 16384.0)? as i32, range(h, 1.0, 16384.0)? as i32, hz));
            }
            "scale" => m.scale = Some(range(num(0).ok_or_else(|| anyhow!("scale needs a number"))?, 0.25, 10.0)?),
            "transform" => {
                m.transform = Some(match f.arg_str(0).unwrap_or("") {
                    "normal" => Transform::Normal,
                    "90" => Transform::_90,
                    "180" => Transform::_180,
                    "270" => Transform::_270,
                    "flipped" => Transform::Flipped,
                    "flipped-90" => Transform::Flipped90,
                    "flipped-180" => Transform::Flipped180,
                    "flipped-270" => Transform::Flipped270,
                    o => bail!("unknown transform `{o}`"),
                })
            }
            "off" => m.off = flag(f)?,
            "position" => {
                let (Some(x), Some(y)) = (num(0), num(1)) else { bail!("position needs an x and a y") };
                let far = crate::monitors::FAR as f64;
                m.position = Some((range(x, -far, far)? as i32, range(y, -far, far)? as i32));
            }
            "vrr" => {
                let word = f.arg_str(0).unwrap_or("");
                m.vrr = Vrr::parse(word).ok_or_else(|| anyhow!("unknown vrr `{word}` (off, on, fullscreen)"))?;
            }
            // uwm settings for its built-in wallpaper; accepted so uwm configs load.
            "wallpaper" | "wallpaper-fit" => {}
            other => bail!("unknown monitor setting `{other}`"),
        }
    }
    Ok(m)
}

/// A path from the config: "~/" is the home directory, a relative one is next to the config file.
pub fn resolve(file: &str, dir: &Path) -> PathBuf {
    if let Some(rest) = file.strip_prefix("~/") {
        Path::new(&std::env::var_os("HOME").unwrap_or_default()).join(rest)
    } else if Path::new(file).is_absolute() {
        file.into()
    } else {
        dir.join(file)
    }
}

fn expand_includes(doc: &mut Vec<Node>, dir: &Path, files: &mut Vec<PathBuf>, depth: &mut u32, wrong: &mut Problems) {
    *depth += 1;
    let mut out = Vec::new();
    for n in std::mem::take(doc) {
        if n.name != "include" {
            out.push(n);
            continue;
        }
        if *depth > 8 {
            wrong.add("include nested too deeply".into());
            break;
        }
        let Some(file) = n.arg_str(0) else {
            wrong.add(format!("include needs a file name (line {})", n.line));
            continue;
        };
        let path = resolve(file, dir);
        // Watched even when it cannot be read: making it reloads the config.
        files.push(path.clone());
        let optional = n.props.iter().any(|(k, v)| k == "optional" && v.as_bool() == Some(true));
        if optional && !path.exists() {
            continue;
        }
        let nodes = std::fs::read_to_string(&path)
            .with_context(|| format!("include {}", path.display()))
            .and_then(|text| kdl::parse(&text).map_err(|e| anyhow!("{}: {e}", path.display())));
        if let Some(mut inc) = wrong.unless(nodes) {
            expand_includes(&mut inc, path.parent().unwrap_or(dir), files, depth, wrong);
            out.extend(inc);
        }
    }
    *doc = out;
    *depth -= 1;
}

/// What is wrong with a config, one line each.
#[derive(Default)]
struct Problems(Vec<String>);

impl Problems {
    fn add(&mut self, what: String) {
        self.0.push(what);
    }

    /// The value, unless there is an error: then that is noted.
    fn unless<T>(&mut self, r: Result<T>) -> Option<T> {
        r.map_err(|e| self.add(format!("{e:#}"))).ok()
    }
}

/// All or nothing.
fn whole((cfg, wrong): (Config, Vec<String>)) -> Result<Config> {
    if wrong.is_empty() {
        Ok(cfg)
    } else {
        bail!("{}", wrong.join("\n"))
    }
}

fn parse_hot_zone(z: &Node) -> Result<(crate::hotzones::Zone, Action)> {
    let zone = crate::hotzones::Zone::parse(&z.name).ok_or_else(|| {
        anyhow!("unknown; known: top-left, top-right, bottom-left, bottom-right, top, bottom, left, right")
    })?;
    let act = z.kids.first().ok_or_else(|| anyhow!("needs an action in braces"))?;
    Ok((zone, parse_action(act)?))
}

pub fn parse_color(s: &str, vars: &HashMap<String, String>) -> Result<Color> {
    let s = match s.strip_prefix('$') {
        Some(name) => vars.get(name).ok_or_else(|| anyhow!("unknown variable ${name}"))?.as_str(),
        None => s,
    };
    let h = s.strip_prefix('#').ok_or_else(|| anyhow!("color `{s}` must look like #rrggbb or #rrggbbaa"))?;
    if !(h.len() == 6 || h.len() == 8) || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("color `{s}` must look like #rrggbb or #rrggbbaa");
    }
    let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap() as f32 / 255.0;
    Ok([b(0), b(2), b(4), if h.len() == 8 { b(6) } else { 1.0 }])
}

pub fn parse_combo(combo: &str, mod_key: ModKey) -> Result<(Mods, &str)> {
    let mut mods = Mods::default();
    let mut parts = combo.split('+').collect::<Vec<_>>();
    let key = parts.pop().filter(|k| !k.is_empty()).ok_or_else(|| anyhow!("empty key"))?;
    for m in parts {
        let m = if m == "Mod" { mod_key.name() } else { m };
        match m {
            "Super" | "Logo" | "Win" => mods.logo = true,
            "Alt" => mods.alt = true,
            "Ctrl" | "Control" => mods.ctrl = true,
            "Shift" => mods.shift = true,
            other => bail!("unknown modifier `{other}`"),
        }
    }
    Ok((mods, key))
}

enum Bind {
    Key(KeyBind),
    Mouse(MouseBind),
    Wheel(crate::wheel::WheelBind),
}

/// What sets a bind off: two binds with the same one are about the same key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Trigger {
    /// (Whether it is about letting go.)
    Key(Mods, Keysym, bool),
    Mouse(Mods, u32),
    Wheel(Mods, Dir),
}

impl Bind {
    fn trigger(&self) -> Trigger {
        match self {
            Bind::Key(k) => Trigger::Key(k.mods, k.sym, k.on_release),
            Bind::Mouse(m) => Trigger::Mouse(m.mods, m.button),
            Bind::Wheel(w) => Trigger::Wheel(w.mods, w.dir),
        }
    }

    fn action(&self) -> &Action {
        match self {
            Bind::Key(k) => &k.action,
            Bind::Mouse(m) => &m.action,
            Bind::Wheel(w) => &w.action,
        }
    }
}

/// One line of `environment { }`: `NAME "value"`, or `NAME null` to take a variable away.
fn parse_variable(n: &Node) -> Result<(String, Option<String>)> {
    if n.name.is_empty() || n.name.contains(['=', '\0']) {
        bail!("not a name for a variable");
    }
    let value = match n.args.as_slice() {
        [Val::Null] => None,
        [Val::Str(s)] if !s.contains('\0') => Some(s.clone()),
        [Val::Num(x)] => Some(x.to_string()),
        _ => bail!("needs one value in quotes, or null to take it away"),
    };
    Ok((n.name.clone(), value))
}

/// One line of `binds { }`: `Mod+T { spawn "foot"; }`, `XF86AudioMute allow-when-locked=true { ... }`.
fn parse_bind(n: &Node, mod_key: ModKey) -> Result<Bind> {
    let (mods, key) = parse_combo(&n.name, mod_key)?;
    let act = n.kids.first().ok_or_else(|| anyhow!("needs an action in braces"))?;
    if n.props.iter().any(|(p, v)| p == "title" && v.as_str().is_none()) {
        bail!("`title` must be a text in quotes");
    }
    let action = parse_action(act)?;
    let button = match key {
        "MouseLeft" => Some(BTN_LEFT),
        "MouseRight" => Some(BTN_RIGHT),
        "MouseMiddle" => Some(BTN_MIDDLE),
        // The two buttons at the side.
        "MouseBack" => Some(BTN_SIDE),
        "MouseForward" => Some(BTN_EXTRA),
        _ => None,
    };
    let wheel = match key {
        "WheelUp" => Some(Dir::Up),
        "WheelDown" => Some(Dir::Down),
        "WheelLeft" => Some(Dir::Left),
        "WheelRight" => Some(Dir::Right),
        _ => None,
    };
    if button.is_some() || wheel.is_some() {
        if let Some((p, _)) = n.props.iter().find(|(p, _)| p != "title") {
            bail!("`{p}` is for keys, not the mouse");
        }
    }
    if let Some(dir) = wheel {
        if matches!(action, Action::DragMove | Action::DragMoveGroup | Action::DragResize | Action::DragPan) {
            bail!("`{}` needs a mouse button to hold", act.name);
        }
        return Ok(Bind::Wheel(crate::wheel::WheelBind { mods, dir, action }));
    }
    if let Some(button) = button {
        return Ok(Bind::Mouse(MouseBind { mods, button, action }));
    }
    // A modifier by itself is a tap of that key, the left one.
    let tap = match if key == "Mod" { mod_key.name() } else { key } {
        "Super" | "Logo" | "Win" => Some("Super_L"),
        "Alt" => Some("Alt_L"),
        "Ctrl" | "Control" => Some("Control_L"),
        "Shift" => Some("Shift_L"),
        _ => None,
    };
    // (libxkbcommon takes a C string: no NUL in it.)
    let known = !key.contains('\0');
    let sym = if known { xkb::keysym_from_name(tap.unwrap_or(key), xkb::KEYSYM_CASE_INSENSITIVE) } else { 0.into() };
    if sym.raw() == 0 {
        bail!("unknown key `{key}`");
    }
    let on_release = tap.is_some();
    let mut bind = KeyBind { mods, sym: lower(sym), action, when_locked: false, repeat: None, on_release };
    for (p, v) in n.props.iter().filter(|(p, _)| p != "title") {
        let on = v.as_bool().ok_or_else(|| anyhow!("`{p}` must be true or false"))?;
        match p.as_str() {
            "allow-when-locked" => bind.when_locked = on,
            "repeat" => bind.repeat = Some(on),
            "on-release" => bind.on_release = on,
            other => bail!("unknown bind property `{other}`; known: allow-when-locked, on-release, repeat, title"),
        }
    }
    if bind.on_release && bind.repeat == Some(true) {
        bail!("a key that is let go cannot repeat");
    }
    // Whoever stands before a locked screen may not be you: nothing that touches your windows.
    let harmless =
        matches!(bind.action, Action::Spawn(_) | Action::SpawnSh(_) | Action::NextLayout | Action::PowerOffMonitors);
    if bind.when_locked && !harmless {
        bail!("allow-when-locked is for spawn, spawn-sh, next-layout and power-off-monitors");
    }
    Ok(Bind::Key(bind))
}

/// The names `parse_action` knows, for completions and hints.
pub const ACTIONS: &[&str] = &[
    "spawn",
    "spawn-sh",
    "close-window",
    "none",
    "quit",
    "view-tag",
    "toggle-view-tag",
    "send-to-tag",
    "view-all",
    "view-previous",
    "cycle-tag",
    "power-off-monitors",
    "view-back",
    "view-forward",
    "focus-next-window",
    "focus-previous-window",
    "switch-windows",
    "switch-windows-back",
    "focus-direction",
    "move-window",
    "move-group",
    "resize-window",
    "pan-view",
    "zoom",
    "zoom-reset",
    "center-window",
    "fit-window",
    "toggle-overview",
    "toggle-shortcuts-inhibit",
    "jump-hints",
    "next-layout",
    "show-binds",
    "toggle-app",
    "enter-mode",
    "leave-mode",
    "tile",
    "tile-once",
    "tile-off",
    "tile-promote",
    "tile-cycle",
    "tile-ratio",
    "tile-masters",
    "toggle-float",
    "toggle-fullscreen",
    "toggle-windowed-fullscreen",
    "toggle-maximize",
    "toggle-pin",
    "toggle-above",
    "minimize-window",
    "restore-window",
    "scale-window",
    "scale-window-reset",
    "bookmark-save",
    "bookmark-goto",
    "drag-move",
    "drag-move-group",
    "drag-resize",
    "drag-pan",
    "switch-vt",
];

fn parse_action(n: &Node) -> Result<Action> {
    let args: &Vec<Val> = &n.args;
    let strs = || -> Result<Vec<String>> {
        args.iter()
            .map(|v| v.as_str().map(str::to_string).ok_or_else(|| anyhow!("expected string arguments")))
            .collect()
    };
    let tag = || -> Result<usize> {
        let t = args.first().and_then(Val::as_num).ok_or_else(|| anyhow!("needs a tag number"))?;
        if t.fract() != 0.0 || t < 1.0 || t > crate::canvas::TAGCOUNT as f64 {
            bail!("tag must be 1 to {}", crate::canvas::TAGCOUNT);
        }
        Ok(t as usize - 1)
    };
    let dir = || -> Result<Dir> {
        match args.first().and_then(|v| v.as_str()) {
            Some("left") => Ok(Dir::Left),
            Some("right") => Ok(Dir::Right),
            Some("up") => Ok(Dir::Up),
            Some("down") => Ok(Dir::Down),
            _ => bail!("needs a direction: left, right, up or down"),
        }
    };
    Ok(match n.name.as_str() {
        "spawn" => {
            let s = strs()?;
            if s.is_empty() {
                bail!("spawn needs a command");
            }
            Action::Spawn(s)
        }
        "spawn-sh" => Action::SpawnSh(strs()?.into_iter().next().ok_or_else(|| anyhow!("spawn-sh needs a command"))?),
        "close-window" => Action::CloseWindow,
        "none" => Action::None,
        "quit" => Action::Quit,
        "view-tag" => Action::ViewTag(tag()?),
        "toggle-view-tag" => Action::ToggleViewTag(tag()?),
        "send-to-tag" => Action::SendToTag(tag()?),
        "view-all" => Action::ViewAll,
        "view-previous" => Action::ViewPrevious,
        "cycle-tag" => {
            let words = strs()?;
            let mut words = words.iter().map(String::as_str);
            let by = match words.next() {
                Some("next") => 1,
                Some("previous") => -1,
                _ => bail!("needs `next` or `previous`"),
            };
            let used = match words.next() {
                None => false,
                Some("used") => true,
                Some(other) => bail!("`{other}`: only `used` can follow, for the tags with windows"),
            };
            Action::CycleTag { by, used }
        }
        "power-off-monitors" => Action::PowerOffMonitors,
        "view-back" => Action::ViewHistory { back: true },
        "view-forward" => Action::ViewHistory { back: false },
        "focus-next-window" => Action::FocusNext,
        "focus-previous-window" => Action::FocusPrevious,
        "switch-windows" => Action::SwitchWindows(1),
        "switch-windows-back" => Action::SwitchWindows(-1),
        "focus-direction" => Action::FocusDirection(dir()?),
        "move-window" => Action::MoveWindow(dir()?),
        "move-group" => Action::MoveGroup(dir()?),
        "resize-window" => Action::ResizeWindow(dir()?),
        "pan-view" => Action::PanView(dir()?),
        "zoom" => {
            let z = args.first().and_then(Val::as_num).ok_or_else(|| anyhow!("zoom needs a factor"))?;
            Action::Zoom(range(z, 0.1, 10.0)?)
        }
        "zoom-reset" => Action::ZoomReset,
        "center-window" => Action::CenterWindow,
        "fit-window" => Action::FitWindow,
        "toggle-overview" => Action::ToggleOverview,
        "toggle-shortcuts-inhibit" => Action::ToggleShortcutsInhibit,
        "jump-hints" => Action::JumpHints,
        "next-layout" => Action::NextLayout,
        "show-binds" => Action::ShowBinds,
        "toggle-app" => {
            let mut words = strs()?.into_iter();
            let app_id = words.next().filter(|a| !a.is_empty());
            let app_id = app_id.ok_or_else(|| {
                anyhow!("toggle-app needs an app-id, and the command to start it with: toggle-app \"notes\" \"foot\" \"--app-id=notes\"")
            })?;
            Action::ToggleApp { app_id, command: words.collect() }
        }
        "enter-mode" => {
            Action::EnterMode(strs()?.into_iter().next().ok_or_else(|| anyhow!("enter-mode needs a mode's name"))?)
        }
        "leave-mode" => Action::LeaveMode,
        "tile" | "tile-once" => {
            let name = args.first().and_then(Val::as_str).unwrap_or("");
            let l = crate::layout::Layout::parse(name)
                .ok_or_else(|| anyhow!("{} needs a layout: {}", n.name, crate::layout::Layout::names()))?;
            if n.name == "tile" {
                Action::Tile(l)
            } else {
                Action::TileOnce(l)
            }
        }
        "tile-off" => Action::TileOff,
        "tile-promote" => Action::TilePromote,
        "tile-cycle" => {
            let one = |name: String| match crate::layout::Layout::parse(&name) {
                None if name != "off" => {
                    Err(anyhow!("tile-cycle takes layouts ({}) and off", crate::layout::Layout::names()))
                }
                l => Ok(l),
            };
            Action::TileCycle(strs()?.into_iter().map(one).collect::<Result<_>>()?)
        }
        "tile-ratio" => {
            let d =
                args.first().and_then(Val::as_num).ok_or_else(|| anyhow!("tile-ratio needs a change, e.g. 0.05"))?;
            Action::TileRatio(range(d, -0.8, 0.8)?)
        }
        "tile-masters" => {
            let d = args.first().and_then(Val::as_num).ok_or_else(|| anyhow!("tile-masters needs a change, e.g. 1"))?;
            Action::TileMasters(range(d.round(), -16.0, 16.0)? as i32)
        }
        "toggle-float" => Action::ToggleFloat,
        "toggle-fullscreen" => Action::ToggleFullscreen,
        "toggle-windowed-fullscreen" => Action::ToggleWindowedFullscreen,
        "toggle-maximize" => Action::ToggleMaximize,
        "toggle-pin" => Action::TogglePin,
        "toggle-above" => Action::ToggleAbove,
        "minimize-window" => Action::MinimizeWindow,
        "restore-window" => Action::RestoreWindow,
        "scale-window" => {
            let f = args.first().and_then(Val::as_num).ok_or_else(|| anyhow!("scale-window needs a factor"))?;
            Action::ScaleWindow(range(f, 0.1, 10.0)?)
        }
        "scale-window-reset" => Action::ScaleWindowReset,
        "bookmark-save" | "bookmark-goto" => {
            let b = args.first().and_then(Val::as_num).ok_or_else(|| anyhow!("needs a bookmark number 1 to 9"))?;
            if b.fract() != 0.0 || !(1.0..=9.0).contains(&b) {
                bail!("bookmarks are 1 to 9");
            }
            if n.name == "bookmark-save" {
                Action::BookmarkSave(b as usize - 1)
            } else {
                Action::BookmarkGoto(b as usize - 1)
            }
        }
        "drag-move" => Action::DragMove,
        "drag-move-group" => Action::DragMoveGroup,
        "drag-resize" => Action::DragResize,
        "drag-pan" => Action::DragPan,
        "switch-vt" => {
            let vt = args.first().and_then(Val::as_num).ok_or_else(|| anyhow!("switch-vt needs a number"))?;
            Action::SwitchVt(range(vt, 1.0, 63.0)? as i32)
        }
        other => bail!("unknown action `{other}`{}", crate::completions::did_you_mean(other, ACTIONS.iter().copied())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nul_in_a_key_is_an_unknown_key() {
        let e = Config::parse("binds { \"Mod+\0Return\" { none; } }", None).unwrap_err();
        assert!(format!("{e:#}").contains("unknown key"), "{e:#}");
    }

    #[test]
    fn builtin_default_is_valid() {
        let c = Config::default();
        assert!(c.keys.len() > 20, "default binds missing");
        assert!(c.mouse.iter().any(|m| m.action == Action::DragMove));
    }

    #[test]
    fn gesture_defaults_match_uwm() {
        let c = Config::default();
        // A 3-finger swipe pans, a 4-finger swipe focuses the neighbour that way, a 2-finger pinch zooms.
        assert_eq!(c.swipe_plan(3), Some(crate::state::Gesture::Pan));
        assert_eq!(
            c.swipe_plan(4),
            Some(crate::state::Gesture::Dir {
                // the canvas follows the fingers: a swipe left focuses what was to the right
                dirs: vec![
                    (Dir::Left, Action::FocusDirection(Dir::Right)),
                    (Dir::Right, Action::FocusDirection(Dir::Left)),
                    (Dir::Up, Action::FocusDirection(Dir::Down)),
                    (Dir::Down, Action::FocusDirection(Dir::Up)),
                ],
                dx: 0.0,
                dy: 0.0,
            })
        );
        assert_eq!(c.pinch_plan(2), Some(crate::state::Gesture::Zoom { last: 1.0 }));
        // libinput reports a 3/4-finger swipe as a pinch on some trackpads (the Magic Trackpad):
        // with no `pinch N` entry the pinch falls back to the swipe plan.
        assert_eq!(c.pinch_plan(3), Some(crate::state::Gesture::Pan));
        assert!(matches!(c.pinch_plan(4), Some(crate::state::Gesture::Dir { .. })));
        // Unbound finger counts go to the client.
        assert_eq!(c.swipe_plan(2), None);
        assert_eq!(c.pinch_plan(5), None);
    }

    #[test]
    fn gestures_section_parses_and_replaces() {
        let c = Config::parse(
            "gestures {\n  swipe 3 { client; }\n  swipe 4 left { toggle-overview; }\n  swipe 4 up { focus-direction; }\n  pinch 2 { client; }\n  pinch 3 { zoom; }\n}",
            None,
        )
        .unwrap();
        // `swipe 3 { client; }` replaced the default pan; `pinch 3 { zoom; }` now wins over the fallback.
        assert_eq!(c.swipe_plan(3), None);
        assert_eq!(c.pinch_plan(3), Some(crate::state::Gesture::Zoom { last: 1.0 }));
        // A directional entry replaces only that direction; `focus-direction` with no argument
        // takes the entry's direction.
        assert_eq!(
            c.swipe_plan(4),
            Some(crate::state::Gesture::Dir {
                dirs: vec![
                    (Dir::Right, Action::FocusDirection(Dir::Left)),
                    (Dir::Down, Action::FocusDirection(Dir::Up)),
                    (Dir::Left, Action::ToggleOverview),
                    (Dir::Up, Action::FocusDirection(Dir::Up)),
                ],
                dx: 0.0,
                dy: 0.0,
            })
        );
        assert_eq!(c.pinch_plan(2), None, "pinch 2 client forwards two-finger pinches to the app");
        // A direction-less entry replaces every entry for that kind and finger count.
        let c = Config::parse("gestures { swipe 4 { client; } }", None).unwrap();
        assert_eq!(c.swipe_plan(4), None, "swipe 4 client turns off all four 4-finger directions");
        // Bad entries are errors, not panics.
        assert!(Config::parse("gestures { swipe { pan; } }", None).is_err());
        assert!(Config::parse("gestures { swipe 0 { pan; } }", None).is_err());
        assert!(Config::parse("gestures { swipe 3 sideways { pan; } }", None).is_err());
        assert!(Config::parse("gestures { pinch 3 left { zoom; } }", None).is_err());
        assert!(Config::parse("gestures { swipe 3 { zoom; } }", None).is_err());
        assert!(Config::parse("gestures { pinch 2 { pan; } }", None).is_err());
        assert!(Config::parse("gestures { tap 3 { pan; } }", None).is_err());
        // Extra arguments or handlers are errors, not silently ignored.
        assert!(Config::parse("gestures { swipe 3 left extra { pan; } }", None).is_err());
        assert!(Config::parse("gestures { swipe 3 { pan; zoom; } }", None).is_err());
        assert!(Config::parse("gestures { swipe 3 { pan { deep; } } }", None).is_err());
    }

    #[test]
    fn swipe_direction_needs_the_threshold() {
        assert_eq!(swipe_direction(-100.0, 10.0, 60.0), Some(Dir::Left));
        assert_eq!(swipe_direction(100.0, -10.0, 60.0), Some(Dir::Right));
        assert_eq!(swipe_direction(5.0, -80.0, 60.0), Some(Dir::Up));
        assert_eq!(swipe_direction(5.0, 80.0, 60.0), Some(Dir::Down));
        assert_eq!(swipe_direction(-59.9, 0.0, 60.0), None, "not far enough: the swipe bounces back");
        assert_eq!(swipe_direction(0.0, 0.0, 60.0), None);
        // Diagonal: the dominant axis wins.
        assert_eq!(swipe_direction(-70.0, 69.0, 60.0), Some(Dir::Left));
        assert_eq!(swipe_direction(10.0, 100.0, 60.0), Some(Dir::Down));
    }

    #[test]
    fn options_and_vars() {
        let c = Config::parse(
            "vars { accent \"#ff8800\" }\noptions { focus-color \"$accent\"\n sloppy-focus false\n border-width 3 }",
            Some(Path::new("/nonexistent/x.kdl")),
        )
        .unwrap();
        assert_eq!(c.deco.border_width, 3);
        assert!(!c.sloppy_focus);
        assert!((c.deco.focus_color[0] - 1.0).abs() < 1e-6 && (c.deco.focus_color[1] - 0.533).abs() < 1e-3);
    }

    /// Garbage must be an error, never a panic or a stack overflow: configs come from files a user pastes
    /// from the internet, and `rule { }` lines arrive over the control socket.
    #[test]
    fn random_text_never_crashes_the_parsers() {
        let tokens = [
            "options",
            "binds",
            "rule",
            "match",
            "open",
            "tag",
            "hot-zones",
            "hooks",
            "input",
            "keyboard",
            "gestures",
            "swipe",
            "pinch",
            "left",
            "pan",
            "client",
            "monitor",
            "include",
            "vars",
            "{",
            "}",
            "{",
            "}",
            ";",
            "\n",
            " ",
            "\"",
            "\"x\"",
            "\\",
            "//",
            "/*",
            "*/",
            "1",
            "-1",
            "1e999",
            "nan",
            "0x10",
            "#ff0000",
            "\"#zzzz\"",
            "Mod+Q",
            "Mod+",
            "spawn",
            "zoom",
            "app-id=",
            "title=\"*\"",
            "corner-radius",
            "border-width",
            "99999999999",
            "\u{0}",
            "\u{1F600}",
            "$accent",
            "=",
            "r#\"raw\"#",
        ];
        let mut x: u64 = 0x2545F4914F6CDD1D;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..3000 {
            let n = (next() % 40) as usize;
            let text: String = (0..n).map(|_| tokens[(next() % tokens.len() as u64) as usize]).collect();
            if let Ok(nodes) = kdl::parse(&text) {
                for n in &nodes {
                    let _ = crate::rules::Rule::parse(n, &HashMap::new());
                }
            }
            let _ = Config::parse(&text, Some(Path::new("/x/c.kdl")));
        }
        // Deep nesting is refused, not recursed into until the stack is gone.
        for depth in [100, 10_000, 200_000] {
            let deep = format!("{}{}", "a {".repeat(depth), "}".repeat(depth));
            let _ = kdl::parse(&deep);
        }
    }

    #[test]
    fn the_shipped_themes_are_valid_configs() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("themes");
        let mut n = 0;
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            let text = std::fs::read_to_string(&p).unwrap();
            let c = Config::parse(&text, Some(&p)).unwrap_or_else(|e| panic!("{}: {e:#}", p.display()));
            assert!(c.deco.focus_gradient.is_some(), "{} sets a focus gradient", p.display());
            n += 1;
        }
        assert!(n >= 4, "themes are shipped");
        // And they work through `include`, under the user's own options.
        let tmp = std::env::temp_dir().join(format!("uwc-theme-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let inc = format!("include \"{}/nord.kdl\"\noptions {{ corner-radius 3 }}", dir.display());
        let c = Config::parse(&inc, Some(&tmp.join("c.kdl"))).unwrap();
        assert_eq!(c.deco.corner_radius, 3.0);
        assert!(c.deco.focus_gradient.is_some());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn tags_can_have_their_own_look() {
        let p = Some(Path::new("/x/c.kdl"));
        let c = Config::parse(
            "options { root-color \"#112233\" }\ntag 2 { root-color \"#445566\"\n background-shader \"w.glsl\" }",
            p,
        )
        .unwrap();
        assert_eq!(c.tag_looks[1].background_shader.as_deref(), Some("w.glsl"));
        assert!((c.tag_looks[1].root_color.unwrap()[0] - 0x44 as f32 / 255.0).abs() < 1e-3);
        assert_eq!(c.tag_looks[0], TagLook::default(), "other tags use the global options");
        assert!(c.files.iter().any(|f| f.ends_with("w.glsl")), "its shader is watched for changes");
        for bad in ["tag 0 { }", "tag 10 { }", "tag { }", "tag 1 { sparkle \"x\" }", "tag 1 { root-color \"red\" }"] {
            assert!(Config::parse(bad, p).is_err(), "{bad}");
        }
    }

    #[test]
    fn uwm_grid_is_accepted_and_ignored() {
        let p = Some(Path::new("/x/c.kdl"));
        // In the options block and at the top level, with uwm's arguments: a theme that sets it
        // loads as a whole instead of being rejected.
        let c = Config::parse("options { grid 32 \"#1a1b26\"; border-width 2 }", p).unwrap();
        assert_eq!(c.deco.border_width, 2);
        let c = Config::parse("grid 32 \"#1a1b26\"\noptions { corner-radius 3 }", p).unwrap();
        assert_eq!(c.deco.corner_radius, 3.0);
        // A made-up option is still rejected.
        assert!(Config::parse("options { sparkle 1 }", p).is_err());
    }

    #[test]
    fn binds_go_over_the_default_ones_when_asked() {
        let p = Some(Path::new("/x/c.kdl"));
        let plain = Config::defaults_for(p);
        // One replaced (its modifiers in another order), two taken away, one new.
        let c = Config::parse(
            "binds defaults=true { Shift+Mod+Q { spawn \"bye\"; }\n Mod+G { none; }\n Mod+Shift+WheelUp { none; }\n \
             Mod+F12 { quit; } }",
            p,
        )
        .unwrap();
        assert_eq!((c.keys.len(), c.wheel.len()), (plain.keys.len(), plain.wheel.len() - 1));
        assert_eq!(c.bind_lines.len(), plain.bind_lines.len() - 1);
        let does = |keys: &str| -> Vec<&str> {
            c.bind_lines.iter().filter(|l| l.keys == keys).map(|l| l.action.as_str()).collect()
        };
        assert_eq!(does("Shift+Super+Q"), ["spawn bye"]);
        assert_eq!((does("Super+Shift+Q").len(), does("Super+G").len()), (0, 0));
        assert_eq!((does("Super+F12"), does("Super+Shift+G")), (vec!["quit"], vec!["toggle-float"]));
        for bad in ["binds default=true { }", "binds defaults=1 { }"] {
            assert!(Config::parse(bad, p).is_err(), "{bad}");
        }
    }

    #[test]
    fn user_binds_replace_defaults() {
        let c = Config::parse("binds { Mod+T { spawn \"foot\"; } }", Some(Path::new("/x/c.kdl"))).unwrap();
        assert_eq!(c.keys.len(), 1);
        assert_eq!(c.keys[0].action, Action::Spawn(vec!["foot".into()]));
    }

    #[test]
    fn every_action_is_in_the_list() {
        // The list is what `parse_action` matches on, word for word.
        let source = include_str!("config.rs");
        let from = source.find("\nfn parse_action(").unwrap();
        let body = &source[from..from + source[from..].find("\n}\n").unwrap()];
        let arms = body.lines().filter(|l| l.starts_with("        \"") && l.contains("=>"));
        let known: Vec<&str> = arms.flat_map(|l| l.split("=>").next().unwrap().split('"').skip(1).step_by(2)).collect();
        assert_eq!(known, ACTIONS);
        let e = Config::parse("binds { Mod+T { focus-dirction \"left\"; } }", None).unwrap_err();
        assert!(format!("{e:#}").contains("did you mean `focus-direction`?"), "{e:#}");
        let e = Config::parse("options { boarder-width 2 }", None).unwrap_err();
        assert!(format!("{e:#}").contains("did you mean `border-width`?"), "{e:#}");
    }

    #[test]
    fn rejects_bad_input() {
        let p = Some(Path::new("/x/c.kdl"));
        for bad in [
            "options { nonsense 1 }",
            "options { border-width 9999 }",
            "options { root-color \"red\" }",
            "options { focus-color \"$nope\" }",
            "binds { Mod+T { frobnicate; } }",
            "binds { Hyper+T { quit; } }",
            "binds { Mod+NoSuchKey { quit; } }",
            "binds { Mod+T repeat=3 { quit; } }",
            "binds { Mod+T when=true { quit; } }",
            "binds { Mod+T on-release=true repeat=true { quit; } }",
            "binds { Mod+T allow-when-locked=true { quit; } }",
            "binds { Mod+MouseLeft repeat=true { drag-move; } }",
            "binds { Mod+T { enter-mode \"nope\"; } }",
            "mode \"m\" { MouseLeft { drag-move; } }",
            "mode { A { quit; } }",
            "binds { Mod+1 { view-tag 10; } }",
            "tag 2 { layout \"heap\" }",
            "wat { }",
            "options {",
        ] {
            assert!(Config::parse(bad, p).is_err(), "should reject: {bad}");
        }
    }

    #[test]
    fn input_and_monitor_sections() {
        let c = Config::parse(
            "input {\n keyboard { xkb-layout \"de\"; xkb-options \"ctrl:nocaps\"; repeat-rate 40 }\n touchpad { tap; natural-scroll false; scroll-method \"edge\"; accel-speed 0.5 }\n mouse { accel-profile \"flat\" }\n device \"*Track*\" { accel-speed 0.1; scroll-factor 0.5 }\n device \"Apple Trackpad\" { tap false }\n device \"Wacom*\" { output \"eDP-1\"; left-handed }\n}\nmonitor \"eDP-1\" { mode 1920 1080 60; scale 1.5; transform \"90\"; position -1920 40 }",
            Some(Path::new("/x/c.kdl")),
        )
        .unwrap();
        assert_eq!(c.keyboard.layout, "de");
        assert_eq!(c.keyboard.repeat_rate, 40);
        let p = &c.pointers;
        assert_eq!(p.touchpad.tap, Some(true));
        assert_eq!(p.touchpad.natural_scroll, Some(false));
        assert_eq!(p.touchpad.scroll_method, Some(ScrollMethod::Edge));
        assert_eq!(p.mouse.accel_profile, Some(AccelProfile::Flat));
        // A device takes what its kind says, and what is said for its name over that.
        let of = |name, touchpad| {
            let d = p.of(name, touchpad);
            (d.tap, d.accel_speed, d.scroll_factor, d.accel_profile)
        };
        assert_eq!(of("Synaptics", true), (Some(true), Some(0.5), None, None));
        assert_eq!(of("Apple Trackpad", true), (Some(false), Some(0.1), Some(0.5), None));
        assert_eq!(of("Trackball", false), (None, Some(0.1), Some(0.5), Some(AccelProfile::Flat)));
        assert_eq!((p.output_of("Wacom One Pen"), p.output_of("Synaptics")), (Some("eDP-1"), None));
        assert_eq!(p.of("Wacom One Pen", false).left_handed, Some(true));
        let m = &c.monitors[0];
        assert_eq!((m.name.as_str(), m.mode, m.scale), ("eDP-1", Some((1920, 1080, Some(60.0))), Some(1.5)));
        assert_eq!(m.transform, Some(smithay::utils::Transform::_90));
        assert_eq!(m.position, Some((-1920, 40)));
    }

    #[test]
    fn bad_input_sections_are_rejected() {
        let p = Some(Path::new("/x/c.kdl"));
        for bad in [
            "input { keyboard { xkb-layout \"no-such-layout\" } }",
            "input { touchpad { tap 3 } }",
            "input { touchpad { accel-speed 2 } }",
            "input { device { tap } }",
            "input { device \"a\" { scroll-factor 0 } }",
            "input { device \"a\" { output } }",
            "input { mouse { output \"a\" } }",
            "input { touchpad { scroll-method \"sideways\" } }",
            "input { joystick { } }",
            "monitor { scale 2 }",
            "monitor \"X\" { scale 0 }",
            "monitor \"X\" { mode 1920 }",
            "binds { Ctrl+Alt+F1 { switch-vt 0; } }",
        ] {
            assert!(Config::parse(bad, p).is_err(), "should reject: {bad}");
        }
    }

    #[test]
    fn decoration_options() {
        let c = Config::parse(
            "vars { a \"#ff0000\"; b \"#0000ff\" }\noptions { corner-radius 12; shadow-size 30; focus-gradient \"$a\" \"$b\" angle=45; inactive-opacity 0.9; inactive-dim 0.2; focus-shadow-size -5 }",
            Some(Path::new("/x/c.kdl")),
        )
        .unwrap();
        assert_eq!(
            (c.deco.corner_radius, c.deco.shadow_size, c.deco.inactive_opacity, c.deco.inactive_dim),
            (12.0, 30.0, 0.9, 0.2)
        );
        let g = c.deco.focus_gradient.as_ref().unwrap();
        assert_eq!((g.colors.len(), g.angle), (2, 45.0));
        assert_eq!(c.deco.focus_shadow_size, None, "any negative size means 'same as shadow-size'");
        // An empty gradient turns it off.
        let c2 = Config::parse("options { focus-gradient }", Some(Path::new("/x/c.kdl"))).unwrap();
        assert!(c2.deco.focus_gradient.is_none());
        for bad in [
            "options { focus-gradient \"#fff\" }",
            "options { focus-gradient \"#fff\" \"#000\" spin=1 }",
            "options { opacity 1.5 }",
            "options { corner-radius -1 }",
        ] {
            assert!(Config::parse(bad, Some(Path::new("/x/c.kdl"))).is_err(), "should reject: {bad}");
        }
    }

    #[test]
    fn set_line_validates_and_uses_vars() {
        let c = Config::parse("vars { accent \"#00ff00\" }", Some(Path::new("/x/c.kdl"))).unwrap();
        let c2 = c.set_line("focus-color \"$accent\"").unwrap();
        assert_eq!(c2.deco.focus_color, [0.0, 1.0, 0.0, 1.0]);
        let c3 = c.set_line("border-gradient \"#ff0000\" \"#0000ff\" angle=10").unwrap();
        assert_eq!(c3.deco.border_gradient.unwrap().angle, 10.0);
        assert!(c.set_line("mod-key \"Alt\"").is_err());
        assert!(c.set_line("opacity 7").is_err());
        assert!(c.set_line("nonsense 1").is_err());
        assert!(c.set_line("a 1; b 2").is_err());
    }

    #[test]
    fn mod_key_option_changes_mod() {
        let c = Config::parse("options { mod-key \"Alt\" }\nbinds { Mod+T { quit; } }", Some(Path::new("/x/c.kdl")))
            .unwrap();
        assert!(c.keys[0].mods.alt && !c.keys[0].mods.logo);
    }
}
