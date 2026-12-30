//! The key and mouse binds as people read them: for the list on the screen (`show-binds`, drawn by notice.rs) and
//! for `uwc msg binds`. Binds that belong together (a key for each tag, a key for each direction) share a line.

use crate::{
    config::{ModKey, Trigger},
    kdl::{Node, Val},
};

/// One bind of the config.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct BindLine {
    /// The key mode it is in; null for the ones that always work.
    pub mode: Option<String>,
    /// The keys, with the modifier `Mod` stands for.
    pub keys: String,
    /// The same as they are called on a keyboard: `Super+[`.
    pub shown: String,
    /// When the key is let go, rather than pressed.
    pub on_release: bool,
    /// The action with its arguments, as in the config.
    pub action: String,
    /// What the config calls it (`title="..."`); "" keeps it off the screen.
    pub title: Option<String>,
    /// The title, or the action in words.
    pub what: String,
    /// What it is about, as in the lists of keys.
    pub group: &'static str,
    /// The whole bind as it could be in a config: for a program that writes it there with another key.
    pub config: String,
    #[serde(skip)]
    pub trigger: Trigger,
}

/// Binds that belong together, as one line of a list.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Line {
    pub mode: Option<String>,
    /// As they are called on a keyboard: `Super+1-9`, `Super+H/L/arrows`.
    pub keys: String,
    /// The title, or the action in words.
    pub what: String,
    pub group: &'static str,
    /// Of the first of them.
    pub action: String,
}

/// What an action is about: Canvas, Windows, Tiling, Tags, Programs or System.
pub fn group(action: &str) -> &'static str {
    let name = action.split(' ').next().unwrap_or("");
    match name {
        "view-tag" | "toggle-view-tag" | "send-to-tag" | "view-all" | "view-previous" | "cycle-tag" => "Tags",
        "toggle-float" => "Tiling",
        "fit-window" | "fit-group" | "center-window" | "jump-hints" | "toggle-overview" | "toggle-zoom"
        | "drag-pan" => "Canvas",
        "toggle-app" | "global-shortcut" | "send-key" => "Programs",
        "toggle-shortcuts-inhibit" | "toggle-hdr" | "switch-vt" => "System",
        _ if name.starts_with("spawn") => "Programs",
        _ if name.starts_with("tile") => "Tiling",
        _ if ["view-", "pan-", "zoom", "bookmark-", "zone-"].iter().any(|p| name.starts_with(p)) => "Canvas",
        _ if name.starts_with("tab-") => "Windows",
        _ if name.ends_with("-window") || name.ends_with("-group") => "Windows",
        _ if ["toggle-", "focus-", "switch-", "drag-", "scale-"].iter().any(|p| name.starts_with(p)) => "Windows",
        _ => "System",
    }
}

fn arg(v: &Val) -> String {
    match v {
        Val::Str(s) => s.clone(),
        Val::Num(n) => n.to_string(),
        Val::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

impl BindLine {
    pub fn new(n: &Node, mode: Option<&str>, mod_key: ModKey, trigger: Trigger) -> Option<BindLine> {
        let act = n.kids.first()?;
        let name = mod_key.name();
        let mut keys: Vec<&str> = n.name.split('+').map(|p| if p == "Mod" { name } else { p }).collect();
        // Mod may be one that is there already.
        let mut seen: Vec<&str> = Vec::new();
        keys.retain(|k| {
            !seen.contains(k) && {
                seen.push(k);
                true
            }
        });
        let on_release = match n.props.iter().find(|(k, _)| k == "on-release") {
            Some((_, v)) => v.as_bool() == Some(true),
            None => is_modifier(keys.last()?),
        };
        let action: Vec<String> = std::iter::once(act.name.clone()).chain(act.args.iter().map(arg)).collect();
        let action = action.join(" ");
        let title = n.props.iter().find(|(k, _)| k == "title").map(|(_, v)| arg(v));
        let mut bind = BindLine {
            mode: mode.map(str::to_string),
            keys: keys.join("+"),
            shown: String::new(),
            on_release,
            what: title.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| words(&action)),
            group: group(&action),
            config: n.to_string(),
            action,
            title,
            trigger,
        };
        bind.shown = format!("{}{}", bind.split().0, keys_of(&bind));
        Some(bind)
    }

    /// The modifiers with their `+`, and the key.
    fn split(&self) -> (&str, &str) {
        self.keys.split_at(self.keys.rfind('+').map_or(0, |i| i + 1))
    }
}

/// What an action does, in words.
fn words(action: &str) -> String {
    let (name, args) = action.split_once(' ').unwrap_or((action, ""));
    match name {
        // The command says it all.
        "spawn" | "spawn-sh" => args.to_string(),
        _ => format!("{} {args}", name.replace('-', " ")).trim_end().to_string(),
    }
}

/// `Mod { ... }`: the modifier by itself.
fn is_modifier(k: &str) -> bool {
    matches!(k, "Super" | "Logo" | "Win" | "Alt" | "Ctrl" | "Control" | "Shift")
}

/// How a key is called on the keyboard.
fn key_name(k: &str) -> String {
    let short = match k.to_ascii_lowercase().as_str() {
        "slash" => "/",
        "backslash" => "\\",
        "bracketleft" => "[",
        "bracketright" => "]",
        "comma" => ",",
        "period" => ".",
        "minus" => "-",
        "equal" => "=",
        "plus" => "+",
        "semicolon" => ";",
        "apostrophe" => "'",
        "grave" => "`",
        "return" => "Enter",
        "escape" => "Esc",
        "mouseleft" => "left button",
        "mousemiddle" => "middle button",
        "mouseright" => "right button",
        "mouseback" => "back button",
        "mouseforward" => "forward button",
        "wheelup" => "scroll up",
        "wheeldown" => "scroll down",
        "wheelleft" => "scroll left",
        "wheelright" => "scroll right",
        _ => {
            let k = k.strip_prefix("XF86").unwrap_or(k);
            return if let Some(n) = k.strip_prefix("Switch_VT_") { format!("F{n}") } else { k.to_string() };
        }
    };
    short.to_string()
}

/// Which binds share a line: the ones that differ only in a number or a direction, which the key has too.
#[derive(PartialEq)]
enum Series {
    Number(u32),
    Direction,
}

fn series(b: &BindLine) -> Option<Series> {
    let last = b.action.rsplit(' ').next()?;
    if matches!(last, "left" | "right" | "up" | "down") {
        return Some(Series::Direction);
    }
    let key = b.split().1;
    let digits = &key[key.rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| i + 1)..];
    let n = digits.parse().ok()?;
    (last == digits).then_some(Series::Number(n))
}

/// Those of every mode; first the binds that always work.
pub fn all_lines(binds: &[BindLine]) -> Vec<Line> {
    let mut modes = vec![None];
    for b in binds {
        if !modes.contains(&b.mode.as_deref()) {
            modes.push(b.mode.as_deref());
        }
    }
    modes.into_iter().flat_map(|m| lines(binds, m)).filter(|l| l.action != "none").collect()
}

/// The lines for one mode (None: the binds that always work).
pub fn lines(binds: &[BindLine], mode: Option<&str>) -> Vec<Line> {
    let mut seen: Vec<(&str, bool)> = Vec::new();
    // Of binds with the same keys the first one works.
    let mine: Vec<&BindLine> = binds
        .iter()
        .filter(|b| b.mode.as_deref() == mode)
        .filter(|b| {
            !seen.contains(&(b.keys.as_str(), b.on_release)) && {
                seen.push((&b.keys, b.on_release));
                true
            }
        })
        .filter(|b| b.title.as_deref() != Some(""))
        .collect();
    let name = |b: &BindLine| b.action.split(' ').next().unwrap_or("").to_string();
    let same = |a: &BindLine, b: &BindLine| {
        let kind = |b: &BindLine| if b.title.is_some() { None } else { series(b).map(|s| s == Series::Direction) };
        kind(a).is_some()
            && kind(a) == kind(b)
            && name(a) == name(b)
            && a.split().0 == b.split().0
            && a.on_release == b.on_release
    };
    let mut out = Vec::new();
    for (i, b) in mine.iter().enumerate() {
        if mine[..i].iter().any(|o| same(o, b)) {
            continue;
        }
        let together: Vec<&BindLine> =
            mine[i..].iter().copied().filter(|o| std::ptr::eq(*o, *b) || same(o, b)).collect();
        let mods = b.split().0;
        let keys: Vec<String> = together.iter().map(|o| keys_of(o)).collect();
        let what = b.what.clone();
        let mut line = |(keys, what): (String, String)| {
            let action = b.action.clone();
            out.push(Line { mode: b.mode.clone(), keys, what, group: group(&action), action });
        };
        line(match series(b) {
            Some(Series::Number(first)) if together.len() > 2 && b.title.is_none() => {
                let last = together.iter().filter_map(|o| series(o)).filter_map(|s| match s {
                    Series::Number(n) => Some(n),
                    _ => None,
                });
                let last = last.max().unwrap_or(first);
                (format!("{mods}{}-{last}", keys[0]), format!("{} {first}-{last}", name(b).replace('-', " ")))
            }
            Some(Series::Direction) if together.len() > 1 => {
                let arrows = ["Left", "Right", "Up", "Down"];
                let (arrow, letters): (Vec<String>, Vec<String>) =
                    keys.into_iter().partition(|k| arrows.contains(&k.as_str()));
                let mut all = letters.join("/");
                if arrow.len() == arrows.len() {
                    all = format!("{all}{}arrows", if all.is_empty() { "" } else { "/" });
                } else if !arrow.is_empty() {
                    all = format!("{all}{}{}", if all.is_empty() { "" } else { "/" }, arrow.join("/"));
                }
                (format!("{mods}{all}"), name(b).replace('-', " "))
            }
            _ => (format!("{mods}{}", keys[0]), what),
        });
        // A pair of numbers is two lines.
        if matches!(series(b), Some(Series::Number(_))) && together.len() == 2 {
            line((format!("{mods}{}", keys_of(together[1])), words(&together[1].action)));
        }
    }
    out
}

fn keys_of(b: &BindLine) -> String {
    let key = b.split().1;
    let how = match b.on_release {
        true if is_modifier(key) || key.ends_with("_L") || key.ends_with("_R") => " (tap)",
        true => " (let go)",
        false => "",
    };
    key_name(key.trim_end_matches("_L")) + how
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(binds: &[BindLine], mode: Option<&str>) -> Vec<(String, String)> {
        lines(binds, mode).into_iter().map(|l| (l.keys, l.what)).collect()
    }

    #[test]
    fn what_actions_are_about() {
        let of = |g: &str| crate::config::ACTIONS.iter().copied().filter(|a| group(a) == g).collect::<Vec<_>>();
        assert_eq!(
            of("System"),
            [
                "none",
                "quit",
                "power-off-monitors",
                "mirror-monitors",
                "toggle-hdr",
                "toggle-shortcuts-inhibit",
                "next-layout",
                "show-binds",
                "enter-mode",
                "leave-mode",
                "switch-vt"
            ],
            "a new action: does it belong there?"
        );
        assert_eq!((of("Tags").len(), of("Programs").len(), group("spawn foot -e tile")), (6, 6, "Programs"));
        assert_eq!(
            (group("drag-pan"), group("drag-move"), group("resize-group left")),
            ("Canvas", "Windows", "Windows")
        );
    }

    fn list(src: &str, mode: Option<&str>) -> Vec<BindLine> {
        let nodes = crate::kdl::parse(src).unwrap();
        nodes
            .iter()
            .filter_map(|n| BindLine::new(n, mode, ModKey::Super, Trigger::Mouse(Default::default(), 0)))
            .collect()
    }

    #[test]
    fn binds_that_belong_together_share_a_line() {
        let binds = list(
            r#"
            Mod+T title="Terminal" { spawn "foot"; }
            Mod+D { spawn "fuzzel" "--show"; }
            Mod+1 { view-tag 1; }
            Mod+Shift+1 { send-to-tag 1; }
            Mod+2 { view-tag 2; }
            Mod+Shift+2 { send-to-tag 2; }
            Mod+3 { view-tag 3; }
            Mod+H { focus-direction "left"; }
            Mod+L { focus-direction "right"; }
            Mod+Left { focus-direction "left"; }
            Mod+Right { focus-direction "right"; }
            Mod+Up { focus-direction "up"; }
            Mod+Down { focus-direction "down"; }
            Mod+bracketleft { view-back; }
            Mod+T { close-window; }
            Mod+X title="" { quit; }
            Mod+0 { zoom-reset; }
            Ctrl+Alt+XF86Switch_VT_1 { switch-vt 1; }
            Ctrl+Alt+XF86Switch_VT_2 { switch-vt 2; }
            Ctrl+Alt+XF86Switch_VT_12 { switch-vt 12; }
            Mod+equal { zoom 1.25; }
            Mod+MouseLeft { drag-move; }
            Mod+WheelUp { zoom 1.1; }
            Mod title="Menu" { spawn "fuzzel"; }
            F13 title="Talk" { spawn "unmute"; }
            F13 on-release=true { spawn "mute"; }
            "#,
            None,
        );
        let got = rows(&binds, None);
        let got: Vec<(&str, &str)> = got.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert_eq!(
            got,
            [
                ("Super+T", "Terminal"),
                ("Super+D", "fuzzel --show"),
                ("Super+1-3", "view tag 1-3"),
                ("Super+Shift+1", "send to tag 1"),
                ("Super+Shift+2", "send to tag 2"),
                ("Super+H/L/arrows", "focus direction"),
                ("Super+[", "view back"),
                ("Super+0", "zoom reset"),
                ("Ctrl+Alt+F1-12", "switch vt 1-12"),
                ("Super+=", "zoom 1.25"),
                ("Super+left button", "drag move"),
                ("Super+scroll up", "zoom 1.1"),
                ("Super (tap)", "Menu"),
                ("F13", "Talk"),
                ("F13 (let go)", "mute"),
            ]
        );
        assert!(rows(&binds, Some("resize")).is_empty());
        let mode = list("H { resize-window \"left\"; }\nReturn { leave-mode; }", Some("resize"));
        assert_eq!(
            rows(&mode, Some("resize")),
            [("H".into(), "resize window left".into()), ("Enter".into(), "leave mode".into())]
        );
    }
}
