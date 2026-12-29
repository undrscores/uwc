//! Touchpad gestures: `gestures { }`.

use anyhow::{anyhow, bail, Result};

use super::{actions::parse_action, Action, Config, Dir};
use crate::kdl::{Node, Val};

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

impl Config {
    /// One `gestures { }` line: `swipe 4 left { focus-direction left; }`, `pinch 2 { zoom; }`, ...
    pub(super) fn add_gesture(&mut self, n: &Node) -> Result<()> {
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
    pub fn swipe_plan(&self, fingers: u32) -> Option<Gesture> {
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
            return Some(Gesture::Dir { dirs, dx: 0.0, dy: 0.0 });
        }
        match self
            .gestures
            .iter()
            .find(|g| g.kind == GestureKind::Swipe && g.fingers == fingers && g.dir.is_none())
            .map(|g| &g.bind)
        {
            Some(GestureBind::Pan) => Some(Gesture::Pan),
            Some(GestureBind::Act(a)) => Some(Gesture::End(a.clone())),
            _ => None,
        }
    }

    /// The plan for a pinch with `fingers` fingers; `None` = forward it to the client. With no
    /// `pinch N` entry a pinch falls back to the `swipe N` plan: libinput reports 3/4-finger swipes
    /// as pinches on some trackpads (the Magic Trackpad does).
    pub fn pinch_plan(&self, fingers: u32) -> Option<Gesture> {
        match self
            .gestures
            .iter()
            .find(|g| g.kind == GestureKind::Pinch && g.fingers == fingers && g.dir.is_none())
            .map(|g| &g.bind)
        {
            Some(GestureBind::AsSwipe) | None => self.swipe_plan(fingers),
            Some(GestureBind::Zoom) => Some(Gesture::Zoom { last: 1.0 }),
            Some(GestureBind::Act(a)) => Some(Gesture::End(a.clone())),
            // Client; Pan is rejected at parse time for a pinch but means the same here.
            Some(GestureBind::Client | GestureBind::Pan) => None,
        }
    }
}
