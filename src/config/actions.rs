//! What a bind, a gesture or the IPC can do: the actions and how they are written.

use anyhow::{anyhow, bail, Result};

use super::range;
use crate::kdl::{self, Node, Val};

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
    /// Whichever terminal there is (terminal.rs).
    SpawnTerminal,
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
    /// What a program in the background offers to do (shortcuts.rs); both may be patterns.
    GlobalShortcut {
        app_id: String,
        id: String,
    },
    /// A key for a program that does not have the keyboard.
    SendKey {
        mods: super::Mods,
        sym: smithay::input::keyboard::Keysym,
        to: String,
    },
    /// All other monitors show the current one, or are their own again.
    MirrorMonitors,
    ToggleHdr,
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
    ResizeGroup(Dir),
    PanView(Dir),
    Zoom(f64),
    ZoomReset,
    /// Turn the option `zoom` off and on.
    ToggleZoom,
    CenterWindow,
    FitWindow,
    /// With the windows next to it (group.rs).
    FitGroup,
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
    /// Into the frame of the window on that side (tabs.rs).
    TabInto(Dir),
    TabOut,
    /// 1 or -1.
    TabStep(i32),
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
    ZoneSave(String),
    ZoneGoto(String),
    DragMove,
    /// With the windows next to it (group.rs).
    DragMoveGroup,
    DragResize,
    DragResizeGroup,
    DragPan,
    SwitchVt(i32),
}

impl Action {
    /// It goes on for as long as a mouse button is down.
    pub fn is_drag(&self) -> bool {
        use Action as A;
        matches!(self, A::DragMove | A::DragMoveGroup | A::DragResize | A::DragResizeGroup | A::DragPan)
    }

    /// One written on a line, as in a bind: `focus-direction "left"`. For the control socket, so not the ones that run
    /// a program or type into one (docs/SECURITY.md), or need a mouse button.
    pub fn from_line(line: &str) -> Result<Action> {
        let nodes = kdl::parse(line).map_err(|e| anyhow!("{e}"))?;
        let [n] = nodes.as_slice() else { bail!("expected one action") };
        if !n.kids.is_empty() || !n.props.is_empty() {
            bail!("an action is a name and what it takes, as in `focus-direction \"left\"`");
        }
        let action = parse_action(n)?;
        match &action {
            Action::Spawn(_) | Action::SpawnSh(_) | Action::SpawnTerminal | Action::SendKey { .. } => {
                bail!("`{}` is for the config file only", n.name)
            }
            Action::ToggleApp { command, .. } if !command.is_empty() => {
                bail!("`toggle-app` takes no command here, only the app-id: programs are started from the config")
            }
            a if a.is_drag() => {
                bail!("`{}` needs a mouse button", n.name)
            }
            _ => Ok(action),
        }
    }
}

/// The names `parse_action` knows, for completions and hints.
pub const ACTIONS: &[&str] = &[
    "spawn",
    "spawn-sh",
    "spawn-terminal",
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
    "global-shortcut",
    "send-key",
    "mirror-monitors",
    "toggle-hdr",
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
    "resize-group",
    "pan-view",
    "zoom",
    "zoom-reset",
    "toggle-zoom",
    "center-window",
    "fit-window",
    "fit-group",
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
    "tab-into",
    "tab-out",
    "tab-next",
    "tab-previous",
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
    "zone-save",
    "zone-goto",
    "drag-move",
    "drag-move-group",
    "drag-resize",
    "drag-resize-group",
    "drag-pan",
    "switch-vt",
];

pub(super) fn parse_action(n: &Node) -> Result<Action> {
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
        "spawn-terminal" => Action::SpawnTerminal,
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
        "global-shortcut" => match <[String; 2]>::try_from(strs()?) {
            Ok([app_id, id]) => Action::GlobalShortcut { app_id, id },
            Err(_) => bail!("global-shortcut needs an app-id and a shortcut (`uwc msg shortcuts` lists them)"),
        },
        "send-key" => match <[String; 2]>::try_from(strs()?) {
            Ok([key, to]) => {
                let (mods, sym) = super::binds::parse_key(&key)?;
                Action::SendKey { mods, sym, to }
            }
            Err(_) => bail!("send-key needs a key and an app-id, for example send-key \"Ctrl+F9\" \"discord\""),
        },
        "mirror-monitors" => Action::MirrorMonitors,
        "toggle-hdr" => Action::ToggleHdr,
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
        "resize-group" => Action::ResizeGroup(dir()?),
        "pan-view" => Action::PanView(dir()?),
        "zoom" => {
            let z = args.first().and_then(Val::as_num).ok_or_else(|| anyhow!("zoom needs a factor"))?;
            Action::Zoom(range(z, 0.1, 10.0)?)
        }
        "zoom-reset" => Action::ZoomReset,
        "toggle-zoom" => Action::ToggleZoom,
        "center-window" => Action::CenterWindow,
        "fit-window" => Action::FitWindow,
        "fit-group" => Action::FitGroup,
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
        "tab-into" => Action::TabInto(dir()?),
        "tab-out" => Action::TabOut,
        "tab-next" => Action::TabStep(1),
        "tab-previous" => Action::TabStep(-1),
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
        "zone-save" | "zone-goto" => {
            let name = strs()?.into_iter().next().filter(|s| !s.trim().is_empty());
            let name = name.ok_or_else(|| anyhow!("{} needs the name of a zone", n.name))?;
            if n.name == "zone-save" {
                Action::ZoneSave(name)
            } else {
                Action::ZoneGoto(name)
            }
        }
        "drag-move" => Action::DragMove,
        "drag-move-group" => Action::DragMoveGroup,
        "drag-resize" => Action::DragResize,
        "drag-resize-group" => Action::DragResizeGroup,
        "drag-pan" => Action::DragPan,
        "switch-vt" => {
            let vt = args.first().and_then(Val::as_num).ok_or_else(|| anyhow!("switch-vt needs a number"))?;
            Action::SwitchVt(range(vt, 1.0, 63.0)? as i32)
        }
        other => bail!("unknown action `{other}`{}", crate::completions::did_you_mean(other, ACTIONS.iter().copied())),
    })
}
