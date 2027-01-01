//! The control socket's protocol, typed. Requests are text lines (easy from a shell, and `set` /
//! `rule` carry KDL), parsed into `Request`; everything sent back is one of the serde types below,
//! one JSON object per line. `uwc msg` and the compositor share this module.

use serde::Serialize;
use serde_json::{Map, Value};

use crate::{canvas::TAGCOUNT, config::Vrr};

/// `tile ...`: the tiling of the tag in use (tiling.rs).
#[derive(Debug, Clone, PartialEq)]
pub enum TileCmd {
    /// Tile with this layout and keep doing so.
    Set(crate::layout::Layout),
    /// Arrange once.
    Once(crate::layout::Layout),
    Off,
    Cycle,
    Ratio(f64),
    Masters(usize),
}

/// `touch ...`: one finger; screen px.
#[derive(Debug, Clone, PartialEq)]
pub enum TouchCmd {
    Down(f64, f64),
    Move(f64, f64),
    Up,
}

/// A command, as understood by the compositor.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    State,
    Subscribe,
    /// Until uwc is gone, however that went: there is no answer, the connection ends.
    Wait,
    Get(Option<String>),
    /// One line of the options block, e.g. `focus-color "#ff8800"`.
    Set(String),
    /// The whole line, which is KDL: `rule { ... }` or `rule clear`.
    Rule(String),
    Rules,
    /// What a key bind can do.
    Action(crate::config::Action),
    GetWindow(u32),
    PickWindow,
    /// Over this window; None: no longer.
    PickButton(Option<u32>),
    Inputs,
    Describe,
    Pan(f64, f64),
    /// And zoomed like this, if that is said.
    PanTo(f64, f64, Option<f64>),
    Tile(TileCmd),
    /// Keep a window out of the tiling layouts / let it be tiled.
    Float(u32, bool),
    /// Switch the keyboard layout: `next` or an index.
    Layout(Option<usize>),
    /// Panic inside the compositor, to test that it survives (only with UWC_DEBUG_PANIC=1).
    Crash,
    /// The window whose app-id and title best match this text (`#12` = window 12), brought into view.
    Jump(String),
    /// Start a glide at this velocity in screen px/s (what letting go of a touchpad swipe does).
    Fling(f64, f64),
    /// Simulate a touchpad gesture (tests; no backend in CI produces them):
    /// `swipe-begin N`, `swipe-update DX DY`, `swipe-end [CANCELLED]`,
    /// `pinch-begin N`, `pinch-update DX DY SCALE`, `pinch-end [CANCELLED]`.
    SwipeBegin(u32),
    SwipeUpdate(f64, f64),
    SwipeEnd(bool),
    PinchBegin(u32),
    PinchUpdate(f64, f64, f64),
    PinchEnd(bool),
    /// Simulate a drawing tablet's pen or a touchscreen's finger (tests, as above).
    Pen(crate::tablet::PenCmd),
    Touch(i32, TouchCmd),
    /// A key by its evdev code: down or up.
    Key(u32, bool),
    /// `switch lid|tablet-mode on|off`.
    Switch(crate::hooks::Switch, bool),
    Zoom(f64, Option<(f64, f64)>),
    View(usize),
    ToggleView(usize),
    Focus(u32),
    /// `summon ID`: bring it here (summon.rs).
    Summon(u32),
    /// `tag-picture TAG FILE`: behind one tag while uwc runs; None: no longer.
    TagPicture(usize, Option<String>),
    /// `send ID TAG`.
    Send(u32, usize),
    Close(u32),
    Move(u32, f64, f64),
    Resize(u32, i32, i32),
    Pin(u32, bool),
    Above(u32, bool),
    Minimize(u32, bool),
    Fullscreen(u32, bool),
    WindowedFullscreen(u32),
    Maximize(u32, bool),
    Urgent(u32, bool),
    WindowScale(u32, f64),
    /// `tab-into ID OTHER`, `tab-out ID`: into the frame of another window, and out of it (tabs.rs).
    TabInto(u32, u32),
    TabOut(u32),
    Bookmark {
        save: bool,
        n: usize,
    },
    /// `bookmark set TAG N X Y ZOOM`: what one shows, wherever the view is now.
    BookmarkSet {
        tag: usize,
        n: usize,
        view: crate::canvas::Viewport,
    },
    /// The view goes to a window; with `true`, to it and all that hangs together with it (group.rs).
    Fit(u32, bool),
    /// `zone save|goto|remove NAME`, `zone set TAG X Y W H NAME`.
    Zone(ZoneCmd),
    /// `session save` (write it now) / `session forget` (drop what is remembered).
    Session {
        save: bool,
    },
    Overview,
    Home,
    /// To the view before (or after) this one.
    History {
        back: bool,
    },
    /// `dpms on|off [OUTPUT]`: blank or wake an output (all of them without a name).
    Dpms(Option<String>, bool),
    /// `mode OUTPUT W H [HZ]`: a video mode (the fastest of that size without HZ).
    Mode(String, i32, i32, Option<f64>),
    /// `scale OUTPUT S`: an output's scale.
    Scale(String, f64),
    /// `position OUTPUT X Y`: where an output sits next to the others (logical px).
    Position(String, i32, i32),
    /// `mirror OUTPUT OTHER|off`: an output shows what another one shows.
    Mirror(String, Option<String>),
    /// `vrr OUTPUT off|on|fullscreen`: when an output has a variable refresh rate.
    Vrr(String, Vrr),
    /// `hdr OUTPUT on|off`: an output in HDR mode.
    Hdr(String, bool),
    /// `hdr-white OUTPUT CD`: how bright white is in it, in cd/m².
    HdrWhite(String, f64),
    /// Per-tag canvas bounds and windows (ids for previews, rects, icons) plus each monitor's view
    /// per tag: everything an overview strip / minimap needs, in canvas px.
    Minimap,
    /// Every key and mouse bind.
    Binds,
    /// `shortcuts`: what programs offer to do for a bind with `global-shortcut`.
    Shortcuts,
    Timing,
    Reload,
    Quit,
}

/// What `state` reports as `protocol`. It goes up by one whenever a program that reads the state or sends commands
/// could tell the difference: a new command or field, or one that changed. A bar can then say what it needs.
/// - 1: `protocol` itself, `zones` and `zone`, `fit`, `fit-group`
/// - 2: `describe`
/// - 3: `watched`
/// - 4: `lines` in the answer to `binds`
/// - 5: `tab` of a window, `tab-into`, `tab-out`
/// - 6: `shown` and `missed` in the answer to `timing`
/// - 7: `binds` in the answer to `binds`
/// - 8: `tag-picture`
/// - 9: `bookmark set`, a zoom for `panto`, and `pick-button`
pub const PROTOCOL: u32 = 9;

#[derive(Debug, Clone, PartialEq)]
pub enum ZoneCmd {
    Save(String),
    Goto(String),
    Remove(String),
    Set(crate::zones::Zone),
}

/// Every command with its arguments, for `uwc msg --help` and error messages.
pub const COMMANDS: &[(&str, &str)] = &[
    ("state", "one snapshot of monitors, tags, windows, layers, focus"),
    ("subscribe", "a snapshot now and one after every change"),
    ("wait", "nothing, until uwc has ended: for what a script does after it"),
    ("get [OPTION]", "current option values"),
    ("describe", "every option: its value, what it can be, what it does; and where the config is"),
    ("set OPTION VALUE", "change an option until the next reload, e.g. set focus-color \"#ff8800\""),
    (
        "tag-picture TAG FILE|off",
        "the background-image of one tag from now on, until uwc ends, unless its `tag N { }` in the config has one / no longer",
    ),
    ("rule { ... } | rule clear", "add a window rule until the next reload / remove those"),
    ("rules", "how many rules are in effect"),
    ("get-window ID", "a window's decoration with its rules applied"),
    ("inputs", "the input devices and what they are, for `device` sections (none when nested or headless)"),
    ("pick-window", "click a window or a bar: answers with its details and what to match it with in a rule"),
    ("pick-button", "ID | off: the next button or notch of the wheel over that window, with a modifier, does nothing but answer what it is"),
    ("pan DX DY", "move the view by canvas px"),
    (
        "tile LAYOUT|off|cycle|once LAYOUT|ratio R|masters N",
        "tile the tag in use: LAYOUT is master-stack, dwindle, spiral, columns, row or monocle; once arranges one time; ratio (0.1-0.9; in a row the width of the focused window, up to 1) and masters (1-16) change the layout",
    ),
    (
        "action NAME [ARGUMENT]...",
        "do what a key bind can (see `binds { }` in config.def.kdl), e.g. action focus-direction left; not spawn, nor on a locked screen",
    ),
    ("float ID | unfloat ID", "keep a window out of the tiling layouts / let it be tiled"),
    ("layout next|N", "switch the keyboard layout (0 is the first of input { keyboard { xkb-layout \"us,de\" } })"),
    ("crash", "panic on purpose to test recovery (only when UWC_DEBUG_PANIC=1 is set in uwc's environment)"),
    (
        "jump QUERY",
        "focus and reveal the window whose app-id and title best match (fuzzy), on any tag; #ID for a window id",
    ),
    ("fling VX VY", "glide the view like a released swipe: screen px/s, slowing down over pan-momentum-ms"),
    (
        "swipe-begin N | swipe-update DX DY | swipe-end [CANCELLED] | pinch-begin N | pinch-update DX DY SCALE | pinch-end [CANCELLED]",
        "simulate a touchpad gesture (no test backend produces them); what they do is bound in gestures { }",
    ),
    (
        crate::tablet::PenCmd::USAGE,
        "simulate a drawing tablet's pen at a screen point; the axes as tablet-v2 has them, pressure and distance 0 to 1",
    ),
    ("touch down|move N X Y | touch up N", "simulate finger N on a touchscreen, at a screen point"),
    ("key down|up CODE", "simulate a key by its evdev code (key, pen and touch only when UWC_DEBUG_INPUT=1 is set in uwc's environment)"),
    ("switch lid|tablet-mode on|off", "act as if the laptop was closed / opened, or folded into a tablet / back (also only with UWC_DEBUG_INPUT=1)"),
    ("panto X Y [ZOOM]", "put canvas point X,Y at the top-left of the screen, zoomed like this"),
    ("zoom Z [X Y]", "set the zoom, keeping screen point X,Y (default: the centre) fixed"),
    ("view TAG | toggleview TAG", "show only TAG / show or hide TAG as well"),
    ("summon ID", "bring a window here: this tag, this monitor, into view, focused"),
    ("send ID TAG", "put a window on one tag"),
    ("focus ID | close ID", "go to a window (its tag, its place on the canvas) and focus it / ask it to close"),
    ("move ID X Y | resize ID W H", "canvas px"),
    ("pin ID | unpin ID", "keep a window on screen while the view moves"),
    ("above ID | unabove ID", "keep a window over the others, whichever is used"),
    ("tab-into ID OTHER | tab-out ID", "put a window into the frame of another, as a tab / take it out"),
    ("minimize ID | restore ID", "hide a window / bring it back where you are"),
    ("fullscreen ID | unfullscreen ID", ""),
    ("windowed-fullscreen ID", "the program thinks it is fullscreen, its window stays as it is (unfullscreen ends it)"),
    ("urgent ID | not-urgent ID", "a window wants attention (a script's own way to say so) / no longer"),
    ("maximize ID | unmaximize ID", "fill what the screen shows now, minus bars / back to where it was"),
    ("window-scale ID S", "a window's own scale on the canvas (0.1-4), around its centre"),
    ("bookmark save N | bookmark goto N", "remember / return to a view of the tag in use (1-9)"),
    ("bookmark set TAG N X Y ZOOM", "say what a bookmark shows: this canvas point at the top-left, zoomed like this"),
    ("fit ID | fit-group ID", "go to a window (and those next to it), as large as the screen has room for"),
    (
        "zone save|goto|remove NAME | zone set TAG X Y W H NAME",
        "named places on the canvas: what the screen shows now, go to one, forget it, or say where it is (canvas px)",
    ),
    ("session save | session forget", "write the remembered canvas now / forget it"),
    ("back | forward", "the view (and tags) before the last move / after it"),
    ("overview | home", "fit all windows / back to the origin at zoom 1"),
    ("dpms on|off [OUTPUT]", "blank or wake an output (all of them without a name)"),
    ("mode OUTPUT W H [HZ]", "change an output's video mode (the fastest refresh rate of that size without HZ; real session only)"),
    ("scale OUTPUT S", "change an output's scale (0.1-10)"),
    ("position OUTPUT X Y", "place an output next to the others (its top-left corner, logical px)"),
    ("mirror OUTPUT OTHER|off", "have an output show what another one shows, or be a monitor of its own again"),
    ("hdr OUTPUT on|off", "put an output in HDR mode, or take it out (real session only)"),
    ("hdr-white OUTPUT LIGHT", "how bright white is on an output in HDR mode, in cd/m² (40-10000)"),
    ("vrr OUTPUT off|on|fullscreen", "variable refresh rate: never, always, or while a fullscreen window is on it"),
    ("minimap", "per-tag canvas bounds and windows (ids, rects, icons) and each monitor's view per tag, for an overview strip"),
    ("shortcuts", "what programs in the background offer to do when a key is pressed (the action `global-shortcut`)"),
    ("binds", "every key and mouse bind: its mode, keys, action and title, and how it is written in the config"),
    ("timing", "how long uwc took over frames and turns of its event loop, and which came too late, since this was last asked"),
    ("reload | quit", ""),
];

impl Request {
    /// The window it is about, which must be there.
    pub fn window(&self) -> Option<u32> {
        use Request as R;
        match self {
            R::GetWindow(w) | R::Focus(w) | R::Summon(w) | R::Send(w, _) | R::Close(w) => Some(*w),
            R::Move(w, ..) | R::Resize(w, ..) | R::Float(w, _) | R::Pin(w, _) | R::Above(w, _) => Some(*w),
            R::Minimize(w, _) | R::Fullscreen(w, _) | R::WindowedFullscreen(w) | R::Maximize(w, _) => Some(*w),
            R::Urgent(w, _) | R::WindowScale(w, _) | R::Fit(w, _) => Some(*w),
            R::TabInto(w, _) | R::TabOut(w) => Some(*w),
            _ => None,
        }
    }

    pub fn parse(line: &str) -> Result<Request, String> {
        let line = line.trim();
        let mut it = line.split_whitespace();
        let cmd = it.next().ok_or("empty command")?;
        let args: Vec<&str> = it.collect();
        let rest = || line[cmd.len()..].trim().to_string();
        let num = |i: usize| -> Result<f64, String> {
            let a = args.get(i).ok_or_else(|| format!("`{cmd}` needs more arguments"))?;
            let v: f64 = a.parse().map_err(|_| format!("`{a}` is not a number"))?;
            // Far beyond any canvas, and small enough that arithmetic on it cannot overflow to infinity.
            if v.is_finite() && v.abs() <= 1e9 {
                Ok(v)
            } else {
                Err(format!("`{a}` is not a number between -1000000000 and 1000000000"))
            }
        };
        let id = |i: usize| -> Result<u32, String> {
            let v = num(i)?;
            if v.fract() == 0.0 && v >= 0.0 && v <= u32::MAX as f64 {
                Ok(v as u32)
            } else {
                Err("a window id is a whole number".into())
            }
        };
        let flag = |i: usize| -> Result<bool, String> {
            match args.get(i).copied() {
                None | Some("0" | "false") => Ok(false),
                Some("1" | "true") => Ok(true),
                Some(a) => Err(format!("`{cmd}` takes 0 or 1 here, got `{a}`")),
            }
        };
        let tag = |i: usize| -> Result<usize, String> {
            let t = num(i)?;
            if t.fract() == 0.0 && (1.0..=TAGCOUNT as f64).contains(&t) {
                Ok(t as usize - 1)
            } else {
                Err(format!("tag must be 1 to {TAGCOUNT}"))
            }
        };
        let none = |r: Request| if args.is_empty() { Ok(r) } else { Err(format!("`{cmd}` takes no arguments")) };
        Ok(match cmd {
            "state" => none(Request::State)?,
            "subscribe" => none(Request::Subscribe)?,
            "wait" => none(Request::Wait)?,
            "get" => Request::Get(args.first().map(ToString::to_string)),
            "set" => {
                if args.len() < 2 {
                    return Err("set needs an option and a value, e.g. set focus-color \"#ff8800\"".into());
                }
                Request::Set(rest())
            }
            "rule" => Request::Rule(line.to_string()),
            "rules" => none(Request::Rules)?,
            "action" => Request::Action(crate::config::Action::from_line(&rest()).map_err(|e| format!("{e:#}"))?),
            "get-window" => Request::GetWindow(id(0)?),
            "pick-window" => Request::PickWindow,
            "pick-button" if args == ["off"] => Request::PickButton(None),
            "pick-button" => Request::PickButton(Some(id(0)?)),
            "inputs" => Request::Inputs,
            "describe" => Request::Describe,
            "pan" => Request::Pan(num(0)?, num(1)?),
            "panto" => {
                let zoom = if args.len() > 2 { Some(num(2)?) } else { None };
                if zoom.is_some_and(|z| z <= 0.0) {
                    return Err("zoom must be positive".into());
                }
                Request::PanTo(num(0)?, num(1)?, zoom)
            }
            "fling" => Request::Fling(num(0)?, num(1)?),
            "swipe-begin" => Request::SwipeBegin(id(0)?),
            "swipe-update" => Request::SwipeUpdate(num(0)?, num(1)?),
            "swipe-end" => Request::SwipeEnd(flag(0)?),
            "pinch-begin" => Request::PinchBegin(id(0)?),
            "pinch-update" => Request::PinchUpdate(num(0)?, num(1)?, num(2)?),
            "pinch-end" => Request::PinchEnd(flag(0)?),
            "key" => match (args.first().copied(), args.len()) {
                (Some("down"), 2) => Request::Key(id(1)?.min(0x2ff), true),
                (Some("up"), 2) => Request::Key(id(1)?.min(0x2ff), false),
                _ => return Err("key down|up CODE".into()),
            },
            "switch" => match args.as_slice() {
                [which @ ("lid" | "tablet-mode"), on @ ("on" | "off")] => {
                    use crate::hooks::Switch;
                    Request::Switch(if *which == "lid" { Switch::Lid } else { Switch::TabletMode }, *on == "on")
                }
                _ => return Err("switch lid|tablet-mode on|off".into()),
            },
            "pen" => Request::Pen(crate::tablet::PenCmd::parse(&args)?),
            "touch" => {
                let act = match (args.first().copied(), args.len()) {
                    (Some("down"), 4) => TouchCmd::Down(num(2)?, num(3)?),
                    (Some("move"), 4) => TouchCmd::Move(num(2)?, num(3)?),
                    (Some("up"), 2) => TouchCmd::Up,
                    _ => return Err("touch down|move N X Y, touch up N (N is the finger, from 0)".into()),
                };
                Request::Touch(id(1)?.min(99) as i32, act)
            }
            "crash" => none(Request::Crash)?,
            "layout" => match args.first().copied() {
                Some("next") => Request::Layout(None),
                Some(n) => {
                    Request::Layout(Some(n.parse().map_err(|_| "layout takes `next` or a layout number".to_string())?))
                }
                None => return Err("layout takes `next` or a layout number (0 is the first)".into()),
            },
            "tile" => {
                use crate::layout::Layout;
                let layout = |s: Option<&&str>| {
                    s.and_then(|s| Layout::parse(s)).ok_or_else(|| format!("a layout is one of: {}", Layout::names()))
                };
                Request::Tile(match args.first().copied() {
                    Some("off") if args.len() == 1 => TileCmd::Off,
                    Some("cycle") if args.len() == 1 => TileCmd::Cycle,
                    Some("once") => TileCmd::Once(layout(args.get(1))?),
                    Some("ratio") => {
                        let r = num(1)?;
                        if !(0.1..=1.0).contains(&r) {
                            return Err("a tile ratio is 0.1 to 0.9, or to 1 in a row".into());
                        }
                        TileCmd::Ratio(r)
                    }
                    Some("masters") => {
                        let n = num(1)?;
                        if n.fract() != 0.0 || !(1.0..=16.0).contains(&n) {
                            return Err("masters is 1 to 16".into());
                        }
                        TileCmd::Masters(n as usize)
                    }
                    Some(_) if args.len() == 1 => TileCmd::Set(layout(args.first())?),
                    _ => return Err("tile LAYOUT, off, cycle, once LAYOUT, ratio R or masters N".into()),
                })
            }
            "float" | "unfloat" => Request::Float(id(0)?, cmd == "float"),
            "jump" => {
                if args.is_empty() {
                    return Err("jump needs some text to match, e.g. jump firefox (or #12 for a window id)".into());
                }
                Request::Jump(rest())
            }
            "zoom" => {
                let z = num(0)?;
                if z <= 0.0 {
                    return Err("zoom must be positive".into());
                }
                let at = if args.len() >= 3 { Some((num(1)?, num(2)?)) } else { None };
                Request::Zoom(z, at)
            }
            "view" => Request::View(tag(0)?),
            "toggleview" => Request::ToggleView(tag(0)?),
            "focus" => Request::Focus(id(0)?),
            "summon" => Request::Summon(id(0)?),
            "tag-picture" => {
                let n = tag(0)?;
                // (A path may have spaces in it: all of the rest is its name.)
                match rest().split_once(char::is_whitespace).map(|r| r.1.trim()) {
                    None | Some("") => return Err("tag-picture TAG FILE, or tag-picture TAG off".into()),
                    Some("off") => Request::TagPicture(n, None),
                    Some(file) => Request::TagPicture(n, Some(file.into())),
                }
            }
            "send" => Request::Send(id(0)?, tag(1)?),
            "close" => Request::Close(id(0)?),
            "move" => Request::Move(id(0)?, num(1)?, num(2)?),
            "resize" => {
                let (w, h) = (num(1)?, num(2)?);
                if !(1.0..=1e5).contains(&w) || !(1.0..=1e5).contains(&h) {
                    return Err("size out of range".into());
                }
                Request::Resize(id(0)?, w as i32, h as i32)
            }
            "pin" | "unpin" => Request::Pin(id(0)?, cmd == "pin"),
            "above" | "unabove" => Request::Above(id(0)?, cmd == "above"),
            "minimize" | "restore" => Request::Minimize(id(0)?, cmd == "minimize"),
            "tab-into" => Request::TabInto(id(0)?, id(1)?),
            "tab-out" => Request::TabOut(id(0)?),
            "urgent" | "not-urgent" => Request::Urgent(id(0)?, cmd == "urgent"),
            "maximize" | "unmaximize" => Request::Maximize(id(0)?, cmd == "maximize"),
            "fullscreen" | "unfullscreen" => Request::Fullscreen(id(0)?, cmd == "fullscreen"),
            "windowed-fullscreen" => Request::WindowedFullscreen(id(0)?),
            "window-scale" => {
                let s = num(1)?;
                if !(0.1..=4.0).contains(&s) {
                    return Err("a window scale is 0.1 to 4".into());
                }
                Request::WindowScale(id(0)?, s)
            }
            "bookmark" if args.first() == Some(&"set") => {
                let n = num(2)?;
                let view = crate::canvas::Viewport { x: num(3)?, y: num(4)?, zoom: num(5)? };
                if n.fract() != 0.0 || !(1.0..=9.0).contains(&n) || view.zoom <= 0.0 {
                    return Err("bookmark set TAG N X Y ZOOM: bookmarks are 1 to 9, and zoom is positive".into());
                }
                Request::BookmarkSet { tag: tag(1)?, n: n as usize - 1, view }
            }
            "bookmark" => {
                let save = match args.first().copied() {
                    Some("save") => true,
                    Some("goto") => false,
                    _ => return Err("bookmark save|goto N, or bookmark set TAG N X Y ZOOM".into()),
                };
                let n = num(1)?;
                if n.fract() != 0.0 || !(1.0..=9.0).contains(&n) {
                    return Err("bookmarks are 1 to 9".into());
                }
                Request::Bookmark { save, n: n as usize - 1 }
            }
            "fit" | "fit-group" => Request::Fit(id(0)?, cmd == "fit-group"),
            "zone" => {
                // The name is last, and may have spaces in it.
                let what = args.first().copied().unwrap_or("");
                let name = rest()[what.len()..].trim().to_string();
                if name.is_empty() {
                    return Err("zone save|goto|remove NAME, or zone set TAG X Y W H NAME".into());
                }
                Request::Zone(match what {
                    "save" => ZoneCmd::Save(name),
                    "goto" => ZoneCmd::Goto(name),
                    "remove" => ZoneCmd::Remove(name),
                    "set" => {
                        let (tag, at, size) = (num(1)?, (num(2)?, num(3)?), (num(4)?, num(5)?));
                        let name = args[6..].join(" ");
                        let tag = if tag.fract() == 0.0 && tag > 0.0 { tag as usize } else { 0 };
                        ZoneCmd::Set(crate::zones::Zone::new(&name, tag, at, size).map_err(|e| e.to_string())?)
                    }
                    _ => return Err("zone save|goto|remove NAME, or zone set TAG X Y W H NAME".into()),
                })
            }
            "session" => match (args.first().copied(), args.len()) {
                (Some("save"), 1) => Request::Session { save: true },
                (Some("forget"), 1) => Request::Session { save: false },
                _ => return Err("session save|forget".into()),
            },
            "overview" => none(Request::Overview)?,
            "home" => none(Request::Home)?,
            "back" | "forward" => none(Request::History { back: cmd == "back" })?,
            "minimap" => none(Request::Minimap)?,
            "binds" => none(Request::Binds)?,
            "shortcuts" => none(Request::Shortcuts)?,
            "timing" => none(Request::Timing)?,
            "dpms" => {
                let on = match args.first().copied() {
                    Some("on") => true,
                    Some("off") => false,
                    _ => return Err("dpms on|off [OUTPUT]".into()),
                };
                Request::Dpms(args.get(1).map(ToString::to_string), on)
            }
            "mode" => {
                let name = args.first().ok_or("mode OUTPUT W H [HZ]")?.to_string();
                let (w, h) = (num(1)?, num(2)?);
                if w.fract() != 0.0
                    || h.fract() != 0.0
                    || !(1.0..=16384.0).contains(&w)
                    || !(1.0..=16384.0).contains(&h)
                {
                    return Err("a mode is a whole width and height of 1 to 16384".into());
                }
                let hz = if args.len() > 3 { Some(num(3)?) } else { None };
                if hz.is_some_and(|r| !(1.0..=1000.0).contains(&r)) {
                    return Err("a refresh rate is 1 to 1000 Hz".into());
                }
                Request::Mode(name, w as i32, h as i32, hz)
            }
            "scale" => {
                let name = args.first().ok_or("scale OUTPUT S")?.to_string();
                let s = num(1)?;
                if !(0.1..=10.0).contains(&s) {
                    return Err("a scale is 0.1 to 10".into());
                }
                Request::Scale(name, s)
            }
            "position" => {
                let name = args.first().ok_or("position OUTPUT X Y")?.to_string();
                let (x, y) = (num(1)?, num(2)?);
                let far = crate::monitors::FAR as f64;
                if !(-far..=far).contains(&x) || !(-far..=far).contains(&y) {
                    return Err(format!("a position is within {far} px of the origin"));
                }
                Request::Position(name, x as i32, y as i32)
            }
            "mirror" => match args[..] {
                [name, "off"] => Request::Mirror(name.to_string(), None),
                [name, of] => Request::Mirror(name.to_string(), Some(of.to_string())),
                _ => return Err("mirror OUTPUT OTHER|off".into()),
            },
            "hdr" => match args[..] {
                [name, "on"] => Request::Hdr(name.to_string(), true),
                [name, "off"] => Request::Hdr(name.to_string(), false),
                _ => return Err("hdr OUTPUT on|off".into()),
            },
            "hdr-white" => match args[..] {
                [name, light] => match light.parse() {
                    Ok(light) if (40.0..=10000.0).contains(&light) => Request::HdrWhite(name.to_string(), light),
                    _ => return Err("white is from 40 to 10000 cd/m²".into()),
                },
                _ => return Err("hdr-white OUTPUT LIGHT".into()),
            },
            "vrr" => match (args.first(), args.get(1).and_then(|w| Vrr::parse(w)), args.len()) {
                (Some(name), Some(vrr), 2) => Request::Vrr(name.to_string(), vrr),
                _ => return Err("vrr OUTPUT off|on|fullscreen".into()),
            },
            "reload" => none(Request::Reload)?,
            "quit" => none(Request::Quit)?,
            other => {
                let near =
                    crate::completions::did_you_mean(other, crate::completions::commands().iter().map(|(n, _)| *n));
                return Err(format!("unknown command `{other}`{near} (`uwc msg --help` lists them)"));
            }
        })
    }
}

// ---- replies --------------------------------------------------------------------------------

#[derive(Serialize)]
pub struct Ok {
    pub ok: bool,
}

#[derive(Serialize)]
pub struct Error {
    pub error: String,
}

#[derive(Serialize, Clone, Copy)]
pub struct Rect {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

#[derive(Serialize, Clone, Copy)]
pub struct View {
    pub x: i64,
    pub y: i64,
    pub zoom: f64,
}

#[derive(Serialize)]
pub struct Bookmark {
    pub n: usize,
    #[serde(flatten)]
    pub view: View,
}

#[derive(Serialize)]
pub struct Tag {
    pub n: usize,
    /// What the config calls it, if it does.
    pub name: Option<String>,
    pub active: bool,
    pub occupied: bool,
    pub urgent: bool,
    pub viewport: View,
    pub bookmarks: Vec<Bookmark>,
    /// The layout windows on this tag are tiled with, if any.
    pub tiling: Option<Tiling>,
}

/// A named place on a tag's canvas (zones.rs).
#[derive(Serialize)]
pub struct Zone {
    #[serde(flatten)]
    pub zone: crate::zones::Zone,
    /// Saved while running, not from the config: `zone remove` can take it away.
    pub saved: bool,
}

#[derive(Serialize)]
pub struct Tiling {
    pub layout: &'static str,
    pub ratio: f64,
    pub masters: usize,
    /// The canvas rect the windows are laid out in.
    #[serde(flatten)]
    pub area: Rect,
}

#[derive(Serialize)]
pub struct Layer {
    pub namespace: String,
    pub layer: &'static str,
    #[serde(flatten)]
    pub rect: Rect,
    pub keyboard: bool,
}

/// A video mode of a monitor; `refresh` is in Hz.
#[derive(Serialize)]
pub struct Mode {
    pub width: i64,
    pub height: i64,
    pub refresh: f64,
    pub current: bool,
    pub preferred: bool,
}

/// Something a program offers to do when a key is pressed (shortcuts.rs).
#[derive(Serialize)]
pub struct Shortcut {
    pub app_id: String,
    pub id: String,
    pub description: String,
    /// The key the program has in mind.
    pub trigger: String,
    /// Whether a bind sets it off.
    pub bound: bool,
}

#[derive(Serialize)]
pub struct Monitor {
    pub name: String,
    /// What the monitor itself is called ("DEL AW2725D 5X"), also in the config, whatever port it is at. Null when it
    /// does not say, or when another one says the same.
    pub id: Option<String>,
    pub focused: bool,
    pub layout: &'static str,
    #[serde(flatten)]
    pub rect: Rect,
    pub scale: f64,
    /// Whether the output is lit (`dpms`).
    pub powered: bool,
    /// Variable refresh rate: the setting (off, on, fullscreen), and whether it is on now.
    pub vrr: &'static str,
    pub vrr_active: bool,
    /// The light it gives in HDR mode, in cd/m²: that of white and the most there is. Null when it is not in it.
    pub hdr: Option<Hdr>,
    /// Whether `hdr OUTPUT on` can work.
    pub hdr_capable: bool,
    /// The file of the ICC profile it is shown with.
    pub icc: Option<String>,
    /// Its frames do not wait for its refresh now: a fullscreen window is on it that `tearing` lets do so.
    pub tearing: bool,
    /// What it shows now is the picture of a fullscreen program itself, without any drawing (real session only).
    pub direct: bool,
    /// The outputs that show the same (`mirror`).
    pub mirrors: Vec<String>,
    /// The white a night light made of it: how much red, green and blue is left (0-1). Null without one.
    pub white_point: Option<[f64; 3]>,
    pub modes: Vec<Mode>,
    pub viewport: View,
    pub work_area: Rect,
    /// An eased view move is still under way (`viewport` already shows where it ends).
    pub view_moving: bool,
    /// Anything is still easing: the view, or a window opening, gliding or fading in.
    pub animating: bool,
    pub layers: Vec<Layer>,
    pub tags: Vec<Tag>,
}

#[derive(Serialize)]
pub struct Hdr {
    pub white: f64,
    pub peak: f64,
}

#[derive(Serialize)]
pub struct KeyboardLayout {
    pub index: usize,
    pub name: String,
    pub count: usize,
    pub caps_lock: bool,
    pub num_lock: bool,
}

/// An option, for programs that offer to change it.
#[derive(Serialize)]
pub struct Described {
    pub name: &'static str,
    /// flag, number, whole (a number without a fraction), color, gradient, text or words.
    pub kind: &'static str,
    /// What it can be, if it is one of a few words.
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    pub words: &'static [&'static str],
    /// The least and the most, of a number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<(f64, f64)>,
    pub value: Value,
    pub default: Value,
    /// What `config.def.kdl` says next to it, and above it.
    pub about: String,
    pub more: String,
}

/// An input device, as a `device` section of the config names it.
#[derive(Serialize)]
pub struct Input {
    pub name: String,
    pub kinds: Vec<&'static str>,
}

#[derive(Serialize)]
pub struct Window {
    pub id: u32,
    pub title: String,
    pub app_id: String,
    pub monitor: String,
    pub tags: u32,
    pub focused: bool,
    pub floating: bool,
    pub fullscreen: bool,
    /// It thinks it is, but its window is as it was.
    pub windowed_fullscreen: bool,
    pub maximized: bool,
    /// Kept over the other windows.
    pub above: bool,
    /// Lies on the canvas under the other windows, and never has the keyboard.
    pub widget: bool,
    pub urgent: bool,
    /// Canvas px (where a pinned window's screen spot is over the canvas now).
    #[serde(flatten)]
    pub rect: Rect,
    pub pinned: bool,
    pub minimized: bool,
    /// It is a terminal, minimized because this window has its place until it closes.
    pub swallowed_by: Option<u32>,
    /// It shares a frame with others: only one of them shows, the others are behind it.
    pub tab: Option<crate::tabs::SavedTab>,
    /// The window's own scale on the canvas (1 = normal).
    pub scale: f64,
    /// The icon the client set (xdg-toplevel-icon-v1): a PAM file under the cache dir, if it sent
    /// pixels, and/or a stock icon name.
    pub icon: Option<String>,
    pub icon_name: Option<String>,
}

#[derive(Serialize)]
pub struct Cursor {
    pub x: i64,
    pub y: i64,
    pub hidden: bool,
    /// The cursor shape shown, by its CSS name (`default`, `grabbing`); absent when a client draws it or it
    /// is hidden.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shape: Option<&'static str>,
    /// What takes a click here: `window:ID`, `layer:NAMESPACE`, or absent over empty canvas.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub under: Option<String>,
}

#[derive(Serialize)]
pub struct Switcher {
    pub windows: Vec<u32>,
    pub selected: u32,
}

/// A program that keeps taking pictures of a monitor or a window: it shares the screen, or makes a film of it.
#[derive(Serialize, Clone, PartialEq)]
pub struct Watcher {
    pub program: String,
    pub pid: i32,
    pub monitor: Option<String>,
    pub window: Option<u32>,
}

/// Where the seat's keyboard is.
#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyboardFocus {
    Window(u32),
    Layer(String),
    Other(bool),
}

#[derive(Serialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
#[allow(clippy::large_enum_variant)] // made, written out and dropped one at a time
pub enum Event {
    State {
        protocol: u32,
        selmon: String,
        config_error: Option<String>,
        /// What uwc says at the top of the screen right now: that the program of a key is not installed.
        notice: Option<String>,
        config_rev: u32,
        /// User shader files that did not compile (or load), by the path in the config.
        shader_errors: std::collections::BTreeMap<String, String>,
        /// Of the uwc that runs: after an update that is not the installed one until the next login.
        version: String,
        backend: &'static str,
        /// `DISPLAY` of uwc's Xwayland, null without one.
        x11_display: Option<String>,
        keyboard_focus: Option<KeyboardFocus>,
        keyboard_layout: KeyboardLayout,
        /// Hint mode (`jump-hints`) is up: every key goes to it.
        hints: bool,
        /// The key mode in use (`enter-mode`).
        key_mode: Option<String>,
        /// The key of `mod` is down: a bar can show for as long as it is.
        mod_held: bool,
        /// The window switcher while it is up: its windows, last used first, and the one it would go to.
        switcher: Option<Switcher>,
        /// Something in view keeps the screen on (a video, a window with `inhibit-idle`).
        idle_inhibited: bool,
        /// The program with the keyboard gets the keys of the binds too (a remote desktop asked for that).
        shortcuts_inhibited: bool,
        /// (A shared screen is watched by the portal, not by the browser that wanted it.)
        watched: Vec<Watcher>,
        monitors: Vec<Monitor>,
        zones: Vec<Zone>,
        cursor: Cursor,
        windows: Vec<Window>,
    },
    Options {
        options: Map<String, Value>,
    },
    Option {
        name: String,
        value: Value,
    },
    WindowOptions {
        id: u32,
        options: Map<String, Value>,
    },
    /// What was clicked after `pick-window`: a window, a layer surface, or neither.
    Picked {
        window: Option<Window>,
        layer: Option<Layer>,
        /// The properties for `match` in a rule for just this one.
        #[serde(rename = "match")]
        matches: Option<String>,
    },
    /// The button or the wheel that was used after `pick-button`, as `binds { }` has it: "Super+MouseLeft".
    PickedButton {
        button: String,
    },
    Described {
        /// The file that the user writes, if there is one.
        config: Option<std::path::PathBuf>,
        options: Vec<Described>,
    },
    Inputs {
        inputs: Vec<Input>,
    },
    Shortcuts {
        shortcuts: Vec<Shortcut>,
    },
    Binds {
        binds: Vec<crate::bindlist::BindLine>,
        /// What there would be without the `binds { }` in the config file itself.
        under: Vec<crate::bindlist::BindLine>,
        /// What `Mod` stands for.
        mod_key: &'static str,
        /// The same for people to read: those that belong together are one line.
        lines: Vec<crate::bindlist::Line>,
    },
    Timing {
        scene: crate::timing::Took,
        draw: crate::timing::Took,
        turn: crate::timing::Took,
        shown: crate::timing::Took,
        missed: u32,
    },
    Rules {
        file: usize,
        ipc: usize,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands() {
        assert_eq!(Request::parse("state"), Ok(Request::State));
        assert_eq!(Request::parse("minimap"), Ok(Request::Minimap));
        assert_eq!(Request::parse("  pan 10 -2.5 "), Ok(Request::Pan(10.0, -2.5)));
        assert_eq!(Request::parse("zoom 2"), Ok(Request::Zoom(2.0, None)));
        assert_eq!(Request::parse("dpms off"), Ok(Request::Dpms(None, false)));
        assert_eq!(Request::parse("dpms on DP-1"), Ok(Request::Dpms(Some("DP-1".into()), true)));
        assert_eq!(Request::parse("mode DP-1 1920 1080"), Ok(Request::Mode("DP-1".into(), 1920, 1080, None)));
        assert_eq!(
            Request::parse("mode DP-1 1920 1080 144"),
            Ok(Request::Mode("DP-1".into(), 1920, 1080, Some(144.0)))
        );
        assert_eq!(Request::parse("scale DP-1 1.5"), Ok(Request::Scale("DP-1".into(), 1.5)));
        assert_eq!(Request::parse("position DP-1 -1920 0"), Ok(Request::Position("DP-1".into(), -1920, 0)));
        for bad in ["position", "position DP-1", "position DP-1 5", "position DP-1 1e9 0", "position DP-1 x y"] {
            assert!(Request::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(Request::parse("vrr DP-1 fullscreen"), Ok(Request::Vrr("DP-1".into(), Vrr::Fullscreen)));
        for bad in ["vrr", "vrr DP-1", "vrr DP-1 maybe", "vrr DP-1 on now"] {
            assert!(Request::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(Request::parse("zoom 2 10 20"), Ok(Request::Zoom(2.0, Some((10.0, 20.0)))));
        assert_eq!(Request::parse("view 3"), Ok(Request::View(2)));
        assert_eq!(Request::parse("tag-picture 2 off"), Ok(Request::TagPicture(1, None)));
        assert_eq!(Request::parse("tag-picture 2 /a b.png"), Ok(Request::TagPicture(1, Some("/a b.png".into()))));
        for bad in ["tag-picture", "tag-picture 2", "tag-picture 0 /a.png", "tag-picture /a.png"] {
            assert!(Request::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(Request::parse("unpin 4"), Ok(Request::Pin(4, false)));
        assert_eq!(Request::parse("panto 10 -20"), Ok(Request::PanTo(10.0, -20.0, None)));
        assert_eq!(Request::parse("panto 10 -20 0.5"), Ok(Request::PanTo(10.0, -20.0, Some(0.5))));
        let view = crate::canvas::Viewport { x: 10.0, y: -20.0, zoom: 0.5 };
        assert_eq!(Request::parse("bookmark set 2 3 10 -20 0.5"), Ok(Request::BookmarkSet { tag: 1, n: 2, view }));
        assert_eq!(Request::parse("bookmark goto 9"), Ok(Request::Bookmark { save: false, n: 8 }));
        assert_eq!(Request::parse("set focus-color \"#ff8800\""), Ok(Request::Set("focus-color \"#ff8800\"".into())));
        assert_eq!(Request::parse("rule clear"), Ok(Request::Rule("rule clear".into())));
        assert_eq!(Request::parse("swipe-begin 3"), Ok(Request::SwipeBegin(3)));
        assert_eq!(Request::parse("swipe-update -1.5 2"), Ok(Request::SwipeUpdate(-1.5, 2.0)));
        assert_eq!(Request::parse("swipe-end"), Ok(Request::SwipeEnd(false)));
        assert_eq!(Request::parse("swipe-end 1"), Ok(Request::SwipeEnd(true)));
        assert_eq!(Request::parse("swipe-end 0"), Ok(Request::SwipeEnd(false)));
        assert_eq!(Request::parse("pinch-begin 2"), Ok(Request::PinchBegin(2)));
        assert_eq!(Request::parse("hdr DP-1 on"), Ok(Request::Hdr("DP-1".into(), true)));
        assert_eq!(Request::parse("hdr-white DP-1 250"), Ok(Request::HdrWhite("DP-1".into(), 250.0)));
        for bad in ["hdr-white DP-1", "hdr-white DP-1 NaN", "hdr-white DP-1 5", "hdr-white DP-1 250 1"] {
            assert!(Request::parse(bad).is_err(), "{bad}");
        }
        assert!(Request::parse("hdr DP-1").is_err() && Request::parse("hdr DP-1 maybe").is_err());
        assert_eq!(Request::parse("pinch-update 0 0 1.5"), Ok(Request::PinchUpdate(0.0, 0.0, 1.5)));
        assert_eq!(Request::parse("pinch-end true"), Ok(Request::PinchEnd(true)));
        assert_eq!(Request::parse("touch down 1 20 30.5"), Ok(Request::Touch(1, TouchCmd::Down(20.0, 30.5))));
        assert_eq!(Request::parse("key down 30"), Ok(Request::Key(30, true)));
        assert!(Request::parse("key 30").is_err());
        assert_eq!(Request::parse("touch up 0"), Ok(Request::Touch(0, TouchCmd::Up)));
        assert!(matches!(Request::parse("pen down pressure=0.5"), Ok(Request::Pen(_))));
    }

    #[test]
    fn rejects_bad_commands() {
        for bad in [
            "",
            "bogus",
            "pan x y",
            "pan 1",
            "zoom 0",
            "zoom nan",
            "view 0",
            "view 10",
            "focus -1",
            "focus 1.5",
            "resize 1 0 10",
            "bookmark jump 1",
            "bookmark set 1 2 3",
            "bookmark set 0 1 0 0 1",
            "bookmark set 1 1 0 0 0",
            "panto 1 1 0",
            "bookmark save 10",
            "state now",
            "set",
            "set opacity",
            "dpms",
            "dpms maybe",
            "mode DP-1 1920",
            "mode DP-1 0 1080",
            "scale DP-1 0",
            "swipe-begin",
            "swipe-begin x",
            "swipe-update 1",
            "swipe-end 2",
            "swipe-end maybe",
            "pinch-begin -1",
            "pinch-update 0 0",
            "pinch-end 2",
            "touch",
            "touch down 0",
            "touch up",
            "pen",
            "pen down hard",
        ] {
            assert!(Request::parse(bad).is_err(), "should reject: {bad:?}");
        }
    }

    #[test]
    fn every_command_is_listed_in_the_help() {
        let help: String = COMMANDS.iter().map(|(c, _)| *c).collect::<Vec<_>>().join(" ");
        for cmd in [
            "state",
            "subscribe",
            "get",
            "set",
            "rule",
            "rules",
            "action",
            "get-window",
            "pan",
            "panto",
            "fling",
            "swipe-begin",
            "swipe-update",
            "swipe-end",
            "pinch-begin",
            "pinch-update",
            "pinch-end",
            "pen",
            "touch",
            "key",
            "jump",
            "crash",
            "layout",
            "tile",
            "float",
            "unfloat",
            "zoom",
            "view",
            "toggleview",
            "switch",
            "focus",
            "summon",
            "tag-picture",
            "send",
            "close",
            "move",
            "resize",
            "pin",
            "above",
            "unpin",
            "minimize",
            "restore",
            "fullscreen",
            "unfullscreen",
            "urgent",
            "not-urgent",
            "maximize",
            "unmaximize",
            "window-scale",
            "tab-into",
            "tab-out",
            "bookmark",
            "session",
            "overview",
            "home",
            "back",
            "forward",
            "dpms",
            "mode",
            "scale",
            "position",
            "vrr",
            "minimap",
            "binds",
            "reload",
            "quit",
        ] {
            assert!(help.split(|c: char| !c.is_alphanumeric() && c != '-').any(|w| w == cmd), "{cmd} not in help");
        }
    }

    #[test]
    fn events_have_the_wire_shape() {
        let e = serde_json::to_value(Event::Rules { file: 1, ipc: 2 }).unwrap();
        assert_eq!(e, serde_json::json!({"event": "rules", "file": 1, "ipc": 2}));
        let e = serde_json::to_value(Event::WindowOptions { id: 3, options: Map::new() }).unwrap();
        assert_eq!(e["event"], "window-options");
        let k = serde_json::to_value(KeyboardFocus::Window(5)).unwrap();
        assert_eq!(k, serde_json::json!({"window": 5}));
    }
}
