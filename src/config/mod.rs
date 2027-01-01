//! The config: a KDL file (`config.def.kdl` is the built-in default and the documentation) with `include`, `vars`,
//! `options`, `binds` and more; a user file only needs what it changes.
//!
//! The syntax is the one uwm uses (KDL v1, so `true`/`false` are bare). What is wrong in it is noted per line: at the
//! start the rest counts all the same, a reload with a mistake changes nothing.

mod actions;
mod binds;
mod devices;
mod gestures;
mod screens;
#[cfg(test)]
mod tests;
mod watch;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use anyhow::{anyhow, bail, Context, Result};

use crate::{
    bindlist::BindLine,
    kdl::{self, Node, Val},
};

pub use actions::*;
pub use binds::*;
pub use devices::*;
pub use gestures::*;
pub use screens::*;

/// The config as a file, and what was added to it since it was read.
pub struct ConfigFile {
    pub path: Option<PathBuf>,
    /// What is wrong with the file as it is now, if it was not taken.
    pub error: Option<String>,
    /// How often a config was applied.
    pub rev: u32,
    /// Rules added over IPC (`rule { ... }`), until the next reload.
    pub ipc_rules: Vec<crate::rules::Rule>,
    /// The monitors as the file has them, whatever was changed over IPC since.
    pub monitors: Vec<MonitorConfig>,
    pub watch: watch::Watch,
    /// Whether the timer for rules about windows that are not used runs.
    pub unused_timer: bool,
}

pub const DEFAULT_CONFIG: &str = include_str!("../../config.def.kdl");

pub type Color = [f32; 4];

/// A gradient: 2 to 6 colors along `angle` (CSS degrees: 0 = first color at the bottom, 90 = at the left).
#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    pub colors: Vec<Color>,
    pub angle: f64,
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

#[derive(Debug, Clone)]
pub struct Config {
    pub mod_key: ModKey,
    pub sloppy_focus: bool,
    /// The keyboard goes to a window that shows when the view leaves the one that has it.
    pub focus_in_view: bool,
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
    /// `None`: that of the window's border.
    pub offscreen_mark_color: Option<Color>,
    pub zone_below_zoom: f64,
    pub zone_color: Color,
    pub fit_margin: f64,
    pub fit_zoom_max: f64,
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
    /// Whether views zoom at all; without it only the overview does.
    pub zoom: bool,
    pub zoom_scroll: f64,
    /// Zoom is told to clients only after it stayed put this long.
    pub zoom_settle_ms: f64,
    /// A zoom that comes to rest this near 1 (a fraction of it) goes to 1.
    pub zoom_snap: f64,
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
    /// The video card that draws, or "" for the first with a monitor.
    pub render_device: String,
    /// Real session only: offer linux-drm-syncobj-v1 when the GPU supports it.
    pub explicit_sync: bool,
    /// Real session only: offer dmabuf buffers to output capture clients (wlr-screencopy, ext-image-copy-capture).
    pub capture_dmabuf: crate::capture::Dmabufs,
    /// A GLSL file drawing the background behind everything ("" = root-color).
    pub background_shader: String,
    /// A picture behind everything (picture.rs): the file, how it lies on the canvas, screen px per picture px at
    /// zoom 1, and how far it follows the view (1 = it is on the canvas, 0 = it stays put).
    pub background_image: String,
    pub background_image_mode: crate::picture::Mode,
    pub background_image_scale: f64,
    pub background_image_parallax: f64,
    pub background_grid: crate::backdrop::Grid,
    pub background_grid_size: f64,
    pub background_grid_color: Color,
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
    pub zones: Vec<crate::zones::Zone>,
    pub hot_zone_size: f64,
    pub per_window_layout: bool,
    pub hot_zone_delay_ms: f64,
    /// `tag N { ... }`: what a tag looks like, over the global options (index = tag - 1).
    pub tag_looks: Vec<TagLook>,
    pub keyboard: Keyboard,
    pub pointers: Pointers,
    pub monitors: Monitors,
    /// Every file that went into this config (the main one and its includes), for watching.
    pub files: Vec<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Config::parse(DEFAULT_CONFIG, None).expect("built-in config.def.kdl must be valid")
    }
}

impl Config {
    /// Built-in defaults overlaid with the user's file (if it exists).
    pub fn load(path: Option<&Path>) -> Result<Config> {
        whole(Config::load_what_works(path))
    }

    /// The config file without the lines that are wrong, and what is wrong with them. A session starts with
    /// this: one typo must not lock anyone out.
    pub fn load_what_works(path: Option<&Path>) -> (Config, Vec<String>) {
        let Some(path) = path else {
            return (Config::default(), Vec::new());
        };
        // If there is none yet, or it cannot be read: as if it were empty, so that it is watched and works from when it is
        // made.
        let (text, wrong) = match std::fs::read_to_string(path) {
            Ok(text) => (text, None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (String::new(), None),
            Err(e) => (String::new(), Some(format!("reading {}: {e}", path.display()))),
        };
        let (cfg, more) = Config::parse_what_works(&text, Some(path));
        (cfg, wrong.into_iter().chain(more).collect())
    }

    /// Parse `text` on top of the built-in defaults. `path` is where includes are resolved from.
    pub fn parse(text: &str, path: Option<&Path>) -> Result<Config> {
        whole(Config::parse_what_works(text, path))
    }

    /// As if there were nothing in the file `path`: what the system has, on top of the defaults.
    pub fn under(path: Option<&Path>) -> Config {
        Config::parse_what_works("", path).0
    }

    /// `parse`, going on after an error. A file that is not KDL at all is as good as empty.
    fn parse_what_works(text: &str, path: Option<&Path>) -> (Config, Vec<String>) {
        Config::parse_over(text, path, path.and_then(system_config).as_deref())
    }

    /// The file without the `binds { }` and the modes in it, though with those of the files it includes: what its own ones go over.
    pub fn without_its_binds(path: Option<&Path>) -> Config {
        let text = path.and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        let mut doc = kdl::parse(&text).unwrap_or_default();
        doc.retain(|n| n.name != "binds" && n.name != "mode");
        Config::from_nodes(doc, path, path.and_then(system_config).as_deref(), Problems::default()).0
    }

    /// `system` is a file that goes between the built-in defaults and `text`, if it is there.
    fn parse_over(text: &str, path: Option<&Path>, system: Option<&Path>) -> (Config, Vec<String>) {
        let mut wrong = Problems::default();
        let doc = kdl::parse(text).unwrap_or_else(|e| {
            wrong.add(e);
            Vec::new()
        });
        Config::from_nodes(doc, path, system, wrong)
    }

    fn from_nodes(
        mut doc: Vec<Node>,
        path: Option<&Path>,
        system: Option<&Path>,
        mut wrong: Problems,
    ) -> (Config, Vec<String>) {
        let mut files = Vec::new();
        let mut nodes = Vec::new();
        if let Some(p) = path {
            files.push(p.to_path_buf());
            expand_includes(&mut doc, p.parent().unwrap_or(Path::new(".")), &mut files, &mut 0, &mut wrong);
            nodes = kdl::parse(DEFAULT_CONFIG).expect("built-in config.def.kdl must be valid");
        }
        let mut under: Vec<Node> = system.map(include_if_there).into_iter().collect();
        expand_includes(&mut under, Path::new("/"), &mut files, &mut 0, &mut wrong);
        make_room(&mut nodes, &under);
        make_room(&mut nodes, &doc);
        make_room(&mut under, &doc);
        let built_in = nodes.len();
        nodes.extend(under);
        nodes.extend(doc);

        let vars = parse_vars(&nodes, &mut wrong);
        let mut cfg = Config { vars: vars.clone(), ..Config::bare(path, files) };
        for n in &nodes {
            cfg.take_section(n, &vars, &mut wrong);
        }
        cfg.watch_looks(&nodes);
        for (i, n) in nodes.iter().enumerate().filter(|(_, n)| n.name == "binds") {
            cfg.take_binds(n, i >= built_in, &mut wrong);
        }
        for n in nodes.iter().filter(|n| n.name == "mode") {
            cfg.take_mode(n, &mut wrong);
        }
        cfg.check_modes(&mut wrong);
        (cfg, wrong.0)
    }

    /// The options before any file is read, the built-in one included, and nothing else.
    fn bare(path: Option<&Path>, files: Vec<PathBuf>) -> Config {
        Config {
            mod_key: ModKey::Super,
            sloppy_focus: true,
            focus_in_view: true,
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
            offscreen_mark_color: None,
            zone_below_zoom: 0.4,
            zone_color: [1.0, 1.0, 1.0, 0.25],
            fit_margin: 40.0,
            fit_zoom_max: crate::canvas::ZOOM_MAX,
            message_scale: 2.0,
            show_config_errors: true,
            show_key_mode: true,
            edge_pan_speed: 900.0,
            open_ms: 160.0,
            open_scale: 0.92,
            bounce: 0.0,
            move_ms: 140.0,
            tag_ms: 140.0,
            close_ms: 160.0,
            focus_ms: 0.0,
            move_step: 50.0,
            group_gap: 24.0,
            zoom: true,
            zoom_scroll: 1.1,
            zoom_settle_ms: 200.0,
            zoom_snap: 0.05,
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
            render_device: String::new(),
            explicit_sync: true,
            capture_dmabuf: crate::capture::Dmabufs::Auto,
            background_shader: String::new(),
            background_image: String::new(),
            background_image_mode: crate::picture::Mode::Tile,
            background_image_scale: 1.0,
            background_image_parallax: 1.0,
            background_grid: crate::backdrop::Grid::None,
            background_grid_size: 64.0,
            background_grid_color: [1.0, 1.0, 1.0, 0.125],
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
            zones: Vec::new(),
            hot_zone_size: 2.0,
            per_window_layout: false,
            hot_zone_delay_ms: 250.0,
            tag_looks: vec![TagLook::default(); crate::canvas::TAGCOUNT],
            keyboard: Keyboard::default(),
            pointers: Pointers::default(),
            monitors: Monitors::default(),
            files,
        }
    }

    /// One section of the file. The binds come later: the options count for them, whatever the order.
    fn take_section(&mut self, n: &Node, vars: &HashMap<String, String>, wrong: &mut Problems) {
        match n.name.as_str() {
            // (uwm's `grid` is accepted at the top level too, and ignored: see set_option.)
            "vars" | "include" | "binds" | "mode" | "grid" => {}
            "hot-zones" => {
                for z in &n.kids {
                    let what = || format!("hot zone `{}` (line {})", z.name, z.line);
                    if let Some((zone, action)) = wrong.unless(parse_hot_zone(z).with_context(what)) {
                        self.hot_zones.retain(|(h, _)| *h != zone);
                        self.hot_zones.push((zone, action));
                    }
                }
            }
            "zone" => {
                let zone = crate::zones::Zone::parse(n).with_context(|| format!("zone (line {})", n.line));
                if let Some(zone) = wrong.unless(zone) {
                    self.zones.retain(|z| z.name != zone.name);
                    self.zones.push(zone);
                }
            }
            "tag" => {
                let look = parse_tag_look(n, vars).with_context(|| format!("tag (line {})", n.line));
                if let Some((i, look)) = wrong.unless(look) {
                    self.tag_looks[i] = look;
                }
            }
            "hooks" => {
                let hooks = crate::hooks::Hooks::parse(n).with_context(|| format!("hooks (line {})", n.line));
                self.hooks = wrong.unless(hooks).unwrap_or_default();
            }
            "startup" => {
                for a in &n.kids {
                    let what = || format!("startup, `{}` (line {})", a.name, a.line);
                    self.startup.extend(wrong.unless(parse_action(a).with_context(what)));
                }
            }
            "environment" => {
                for v in &n.kids {
                    let what = || format!("environment, `{}` (line {})", v.name, v.line);
                    self.environment.extend(wrong.unless(parse_variable(v).with_context(what)));
                }
            }
            "gestures" => {
                for g in &n.kids {
                    let what = || format!("gesture `{}` (line {})", g.name, g.line);
                    wrong.unless(self.add_gesture(g).with_context(what));
                }
            }
            "rule" => {
                let r = crate::rules::Rule::parse(n, vars).with_context(|| format!("rule (line {})", n.line));
                self.rules.extend(wrong.unless(r));
            }
            "options" => {
                for o in &n.kids {
                    let what = || format!("option `{}` (line {})", o.name, o.line);
                    wrong.unless(self.set_option(o, vars).with_context(what));
                }
            }
            "input" => {
                for s in &n.kids {
                    let r = match s.name.as_str() {
                        // All or nothing: half a keymap may not compile.
                        "keyboard" => {
                            let mut k = self.keyboard.clone();
                            parse_keyboard(s, &mut k).map(|()| self.keyboard = k)
                        }
                        "touchpad" => parse_pointer(s, &mut self.pointers.touchpad),
                        "mouse" => parse_pointer(s, &mut self.pointers.mouse),
                        "device" => parse_device(s, &mut self.pointers),
                        _ => Err(anyhow!("unknown input section")),
                    };
                    wrong.unless(r.with_context(|| format!("input {} (line {})", s.name, s.line)));
                }
            }
            "monitor" => {
                let m = parse_monitor(n).with_context(|| format!("monitor (line {})", n.line));
                if let Some(m) = wrong.unless(m) {
                    // A later section for the same output replaces the earlier one.
                    self.monitors.list.retain(|o| o.name != m.name);
                    self.monitors.list.push(m);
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
                    "zone",
                    "startup",
                    "environment",
                    "include",
                    "vars",
                ];
                wrong.add(format!(
                    "unknown section `{other}` (line {}){}",
                    n.line,
                    crate::completions::did_you_mean(other, known)
                ));
            }
        }
    }

    /// Shader files, pictures and ICC profiles are watched like includes: saving one reloads the config, which reads it again.
    fn watch_looks(&mut self, nodes: &[Node]) {
        let global = [&self.background_shader, &self.background_image, &self.deco.border_shader];
        let tags = self.tag_looks.iter().flat_map(|l| [&l.background_shader, &l.background_image]).flatten();
        let rules = nodes.iter().filter(|n| n.name == "rule").flat_map(|n| &n.kids);
        let rules = rules.filter(|k| k.name == "border-shader").filter_map(|k| k.arg_str(0));
        let global = global.into_iter().chain(self.monitors.list.iter().filter_map(|m| m.icc.as_ref()));
        let all = global.chain(tags).map(String::as_str).chain(rules).filter(|s| !s.is_empty());
        for p in all.map(|s| resolve(s, &self.dir)).collect::<Vec<_>>() {
            if !self.files.contains(&p) {
                self.files.push(p);
            }
        }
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
        // draws one with background-grid and snaps with snap-grid.
        if n.name == "grid" {
            tracing::debug!("ignoring uwm's `grid` option (line {}); use background-grid / snap-grid", n.line);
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
}

/// A plain `binds { }` in `doc` takes the place of those in the files under it; one with `defaults=true` goes over them.
fn make_room(under: &mut Vec<Node>, doc: &[Node]) {
    let has = |n: &Node| n.props.iter().any(|(k, v)| k == "defaults" && v.as_bool() == Some(true));
    let mut binds = doc.iter().filter(|n| n.name == "binds").peekable();
    if binds.peek().is_some() && !binds.any(has) {
        under.retain(|n| n.name != "binds");
    }
}

fn parse_vars(nodes: &[Node], wrong: &mut Problems) -> HashMap<String, String> {
    let mut vars = HashMap::new();
    for v in nodes.iter().filter(|n| n.name == "vars").flat_map(|n| &n.kids) {
        let val = v.arg_str(0).ok_or_else(|| anyhow!("vars: `{}` needs a color string (line {})", v.name, v.line));
        if let Some(val) = wrong.unless(val) {
            vars.insert(v.name.clone(), val.to_string());
        }
    }
    vars
}

pub fn config_path(arg: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = arg {
        return Some(p.into());
    }
    if let Some(p) = std::env::var_os("UWC_CONFIG") {
        return Some(p.into());
    }
    own_config()
}

fn own_config() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".config")))?;
    Some(base.join("uwc/config.kdl"))
}

/// The config for everybody who uses the computer, which is under yours. (Not under another one that was asked for.)
pub fn system_config(path: &Path) -> Option<PathBuf> {
    let own = own_config()?;
    // (Or under what is about to take its place: a settings window writes that beside it, and has it checked.)
    let next = || path == std::fs::canonicalize(&own).unwrap_or(own.clone()).with_extension("kdl-new");
    if path != own && !next() {
        return None;
    }
    let dirs = std::env::var("XDG_CONFIG_DIRS").unwrap_or_default();
    let dirs = dirs.split(':').filter(|d| d.starts_with('/')).chain(["/etc/xdg"]);
    let mut all = dirs.map(|d| Path::new(d).join("uwc/config.kdl")).peekable();
    let first = all.peek().cloned(); // (Where it would be, if there is none yet.)
    all.find(|f| f.exists()).or(first)
}

/// `include "FILE" optional=true`
fn include_if_there(file: &Path) -> Node {
    Node {
        name: "include".into(),
        line: 0,
        args: vec![Val::Str(file.to_string_lossy().into_owned())],
        props: vec![("optional".into(), Val::Bool(true))],
        kids: Vec::new(),
    }
}

/// What tells whether a file is another one than before. (Its time alone does not: everything in the Nix store has the
/// same, and a new config there is a link to another file.)
pub type Stamp = (u64, u64, i64, i64, u64);

pub fn stamp(file: &Path) -> Option<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(file).ok()?;
    Some((m.dev(), m.ino(), m.mtime(), m.mtime_nsec(), m.size()))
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

fn parse_hot_zone(z: &Node) -> Result<(crate::hotzones::Zone, Action)> {
    let zone = crate::hotzones::Zone::parse(&z.name).ok_or_else(|| {
        anyhow!("unknown; known: top-left, top-right, bottom-left, bottom-right, top, bottom, left, right")
    })?;
    let act = z.kids.first().ok_or_else(|| anyhow!("needs an action in braces"))?;
    Ok((zone, parse_action(act)?))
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

pub(crate) fn range(v: f64, lo: f64, hi: f64) -> Result<f64> {
    if v.is_finite() && v >= lo && v <= hi {
        Ok(v)
    } else {
        bail!("{v} is out of range ({lo} to {hi})")
    }
}
