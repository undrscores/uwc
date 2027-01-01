//! Scrolling that uwc keeps for itself: `Mod+WheelUp { ... }` lines in `binds { }`, and zooming with Mod held.
//! Real scrolling and that of virtual pointers both come through here first; what is left goes to the app.

use smithay::backend::input::AxisSource;

use crate::{
    config::{Action, Dir, Mods},
    keys::mods_of,
    state::Uwc,
};

/// A scrolling `binds { }` line: which way, with which modifiers.
#[derive(Debug, Clone, PartialEq)]
pub struct WheelBind {
    pub mods: Mods,
    pub dir: Dir,
    pub action: Action,
}

/// What one click of a wheel is in libinput's px, and how far two fingers go on a touchpad for the same.
const NOTCH: f64 = 15.0;
const FINGER_NOTCH: f64 = 50.0;
/// Scrolling that stops this long starts over, so half a notch now is not finished an hour later.
const PAUSE_MS: u32 = 400;

/// Scrolling on its way to the next notch.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Scrolled {
    /// Notches, horizontal and vertical.
    by: [f64; 2],
    at: u32,
    /// What comes until it stops is no longer for anybody: it was picked.
    done: bool,
}

impl Scrolled {
    /// Add `by` notches at `time`; how many whole ones that makes, per axis.
    pub fn add(&mut self, by: [f64; 2], time: u32) -> [i32; 2] {
        if time.saturating_sub(self.at) > PAUSE_MS {
            self.by = [0.0; 2];
        }
        self.at = time;
        let mut whole = [0; 2];
        for i in 0..2 {
            // Turning back does not first have to undo what was left over.
            if by[i] * self.by[i] < 0.0 {
                self.by[i] = 0.0;
            }
            self.by[i] += by[i];
            // A wheel reports a notch as a fraction that may come out just under one.
            let n = (self.by[i].abs() + 0.01).floor().min(5.0);
            whole[i] = (n * self.by[i].signum()) as i32;
            self.by[i] =
                if n > 0.0 { (self.by[i].abs() - n).clamp(0.0, 1.0) * self.by[i].signum() } else { self.by[i] };
        }
        whole
    }
}

impl Uwc {
    /// Scrolling by `px` (horizontal, vertical; down and right are positive). True if it was for uwc.
    pub fn wheel(&mut self, px: [f64; 2], source: Option<AxisSource>, time: u32) -> bool {
        self.not_a_tap();
        if self.is_locked() {
            return false;
        }
        let held = self.keyboard().modifier_state();
        let mods = mods_of(&held);
        if self.scrolled.done && time.saturating_sub(self.scrolled.at) <= PAUSE_MS {
            self.scrolled.at = time;
            return true;
        }
        self.scrolled.done = false;
        if self.picking_button.is_some() && mods != Mods::default() {
            let way = match px {
                [x, y] if x.abs() > y.abs() => [Dir::Left, Dir::Right][usize::from(x > 0.0)],
                [_, y] => [Dir::Up, Dir::Down][usize::from(y > 0.0)],
            };
            if px != [0.0; 2] && self.pick_wheel(way, mods) {
                self.scrolled = Scrolled { at: time, done: true, ..Scrolled::default() };
                return true;
            }
        }
        if self.config.wheel.iter().any(|b| b.mods == mods) {
            let notch = if source == Some(AxisSource::Finger) { FINGER_NOTCH } else { NOTCH };
            let bound = |d: Dir| self.config.wheel.iter().find(|b| b.mods == mods && b.dir == d);
            let ways = [(Dir::Left, Dir::Right), (Dir::Up, Dir::Down)];
            // Fingers never go exactly straight: only the way they mostly go counts.
            let mostly = usize::from(px[1].abs() >= px[0].abs());
            if bound(ways[mostly].0).is_some() || bound(ways[mostly].1).is_some() {
                let mut by = [0.0; 2];
                by[mostly] = px[mostly] / notch;
                let n = self.scrolled.add(by, time)[mostly];
                let way = if n < 0 { ways[mostly].0 } else { ways[mostly].1 };
                if let Some(action) = bound(way).filter(|_| n != 0).map(|b| b.action.clone()) {
                    for _ in 0..n.abs() {
                        self.run_action(&action);
                    }
                }
                return true;
            }
        }
        if !self.mod_held(&held) {
            let Some(crate::layer::Under::Tab { idx, .. }) = self.under(self.cursor) else { return false };
            let notch = if source == Some(AxisSource::Finger) { FINGER_NOTCH } else { NOTCH };
            let n = self.scrolled.add([0.0, px[1] / notch], time)[1];
            self.tab_step(self.clients[idx].id, n);
            return true;
        }
        if px[1] != 0.0 {
            // Scrolling up (negative) zooms in. With Ctrl too, only the window under the pointer.
            let f = self.config.zoom_scroll.powf(-(px[1] / NOTCH).clamp(-5.0, 5.0));
            let under = self.under(self.cursor).and_then(|u| u.window()).map(|i| self.clients[i].id);
            match under {
                Some(id) if held.ctrl => self.scale_window(id, f, Some(self.cursor)),
                _ => self.zoom_by(f),
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolling_adds_up_to_notches() {
        let mut s = Scrolled::default();
        assert_eq!(s.add([0.0, 1.0], 1000), [0, 1], "a plain wheel: a notch at a time");
        assert_eq!(s.add([0.0, -3.0], 1010), [0, -3]);
        // A fine wheel or a touchpad: parts of one.
        let mut s = Scrolled::default();
        let steps: Vec<i32> = (0..10).map(|k| s.add([0.0, 0.25], 1000 + k * 10)[1]).collect();
        assert_eq!(steps, [0, 0, 0, 1, 0, 0, 0, 1, 0, 0]);
        // The half that is left is forgotten when turning back, and after a pause.
        assert_eq!(s.add([0.0, -0.9], 1110), [0, 0]);
        assert_eq!(s.add([0.0, -0.2], 1120), [0, -1]);
        assert_eq!(s.add([0.9, 0.0], 1130), [0, 0]);
        assert_eq!(s.add([0.2, 0.0], 9000), [0, 0]);
        assert_eq!(s.add([1e9, 0.0], 9001)[0], 5, "never a flood");
        assert_eq!(s.add([0.0, 0.0], 9002), [1, 0]);
    }
}
