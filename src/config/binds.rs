//! Keys, mouse buttons and the wheel: `binds { }` and `mode "NAME" { }`.

use anyhow::{anyhow, bail, Context, Result};
use smithay::input::keyboard::{xkb, Keysym};

use super::{actions::parse_action, Action, Config, Dir, Problems};
use crate::{bindlist::BindLine, kdl::Node};

pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;
pub const BTN_SIDE: u32 = 0x113;
pub const BTN_EXTRA: u32 = 0x114;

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

/// A key with its modifiers, for a program: not `Mod`, which means nothing to it.
pub(super) fn parse_key(combo: &str) -> Result<(Mods, Keysym)> {
    if combo.starts_with("Mod+") {
        bail!("`{combo}`: name the modifier itself (Ctrl, Shift, Alt or Super)");
    }
    let (mods, key) = parse_combo(combo, ModKey::Super)?;
    match xkb::keysym_from_name(key, xkb::KEYSYM_CASE_INSENSITIVE) {
        s if s.raw() == 0 => bail!("unknown key `{key}`"),
        s => Ok((mods, lower(s))),
    }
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
        matches!(bind.action, Action::Spawn(_) | Action::SpawnSh(_) | Action::NextLayout | Action::PowerOffMonitors)
            || matches!(bind.action, Action::GlobalShortcut { .. });
    if bind.when_locked && !harmless {
        bail!("allow-when-locked is for spawn, spawn-sh, next-layout, power-off-monitors and global-shortcut");
    }
    Ok(Bind::Key(bind))
}

impl Config {
    /// The key binds of a mode.
    pub fn mode(&self, name: &str) -> Option<&[KeyBind]> {
        self.modes.iter().find(|(m, _)| m == name).map(|(_, keys)| keys.as_slice())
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

    /// A `binds { }` section. Its binds go over the ones there are if it is the user's (`over`).
    pub(super) fn take_binds(&mut self, n: &Node, over: bool, wrong: &mut Problems) {
        if over {
            // Of two that come to the same key otherwise, such as Mod+1 and Mod+Alt+1 where Mod is Alt, the first
            // counts.
            let yours = n.kids.iter().filter_map(|b| parse_bind(b, self.mod_key).ok());
            let yours: Vec<Trigger> = yours.map(|b| b.trigger()).collect();
            self.drop_binds(&yours);
        }
        for (p, _) in n.props.iter().filter(|(p, v)| p != "defaults" || v.as_bool().is_none()) {
            wrong.add(format!("`binds` takes defaults=true, not `{p}` like this (line {})", n.line));
        }
        for b in &n.kids {
            wrong.unless(self.add_bind(b).with_context(|| format!("bind `{}` (line {})", b.name, b.line)));
        }
    }

    /// A `mode "NAME" { }` section. It replaces an earlier one of that name (the default's).
    pub(super) fn take_mode(&mut self, n: &Node, wrong: &mut Problems) {
        let Some(name) = n.arg_str(0) else {
            wrong.add(format!("mode needs a name (line {})", n.line));
            return;
        };
        let mut keys = Vec::new();
        self.bind_lines.retain(|l| l.mode.as_deref() != Some(name));
        for b in &n.kids {
            let what = || format!("mode \"{name}\", bind `{}` (line {})", b.name, b.line);
            match wrong.unless(parse_bind(b, self.mod_key).with_context(what)) {
                Some(Bind::Key(k)) => {
                    let trigger = Trigger::Key(k.mods, k.sym, k.on_release);
                    self.bind_lines.extend(BindLine::new(b, Some(name), self.mod_key, trigger));
                    keys.push(k);
                }
                Some(Bind::Mouse(_) | Bind::Wheel(_)) => {
                    wrong.add(format!("{}: only keys can be bound in a mode", what()));
                }
                None => {}
            }
        }
        self.modes.retain(|(m, _)| m != name);
        self.modes.push((name.to_string(), keys));
    }

    /// Every mode that a bind enters must be there.
    pub(super) fn check_modes(&self, wrong: &mut Problems) {
        let keys = self.keys.iter().chain(self.modes.iter().flat_map(|(_, k)| k)).map(|b| &b.action);
        let mouse = self.mouse.iter().map(|b| &b.action).chain(self.wheel.iter().map(|b| &b.action));
        for action in keys.chain(mouse) {
            if let Action::EnterMode(m) = action {
                if self.mode(m).is_none() {
                    wrong.add(format!("enter-mode \"{m}\": there is no `mode \"{m}\" {{ ... }}` section"));
                }
            }
        }
    }
}
