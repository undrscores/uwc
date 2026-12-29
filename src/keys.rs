//! The keyboard: key binds, their repeat while the key is held, and key modes (`mode "NAME" { }`, where
//! plain keys are commands until Escape or `leave-mode`).

use std::time::Duration;

use smithay::{
    backend::input::{KeyState, Keycode},
    input::keyboard::{FilterResult, Keysym, KeysymHandle, ModifiersState},
    reexports::calloop::{
        timer::{TimeoutAction, Timer},
        RegistrationToken,
    },
    utils::SERIAL_COUNTER,
};

use crate::{
    config::{Action, KeyBind, Mods},
    hints::HintKey,
    shortcuts::By,
    state::Uwc,
    switcher::SwitchKey,
};

pub fn mods_of(m: &ModifiersState) -> Mods {
    Mods { logo: m.logo, alt: m.alt, ctrl: m.ctrl, shift: m.shift }
}

/// Whether a key bind may run now. While the session is locked, or a client holds the shortcuts (a
/// VM, a remote desktop), only the ways out do: switching VT (so a lock client that died, or took the
/// lock without meaning well, cannot trap you) and, for inhibited shortcuts, taking them back. A bind
/// marked `allow-when-locked` (volume, brightness) works on a locked screen too.
pub fn bind_runs(bind: &KeyBind, locked: bool, inhibited: bool) -> bool {
    match bind.action {
        Action::SwitchVt(_) => true,
        Action::ToggleShortcutsInhibit => !locked,
        _ if locked => bind.when_locked,
        _ => !inhibited,
    }
}

/// `mods` as they are without modifier key `sym`.
fn without(mods: Mods, sym: Keysym) -> Mods {
    use Keysym as K;
    match sym {
        K::Super_L | K::Super_R => Mods { logo: false, ..mods },
        K::Alt_L | K::Alt_R | K::Meta_L | K::Meta_R => Mods { alt: false, ..mods },
        K::Control_L | K::Control_R => Mods { ctrl: false, ..mods },
        K::Shift_L | K::Shift_R => Mods { shift: false, ..mods },
        _ => mods,
    }
}

/// What becomes of a key press.
enum Take {
    Run(KeyBind),
    Hint(HintKey),
    Switch(SwitchKey),
    LeaveMode,
    /// Not for the client, and nothing to do.
    Swallow,
}

#[derive(Default)]
pub struct Keys {
    /// Keys whose press uwc took. Their release is not for the client either; every other release is,
    /// whatever is going on by then, or the client would think the key is still down.
    taken: Vec<Keycode>,
    repeat: Option<Repeat>,
    /// Keys that are down and have a bind for when they are let go.
    releases: Vec<(Keycode, KeyBind)>,
    /// The key mode in use.
    pub mode: Option<String>,
}

/// The bind whose key is held down.
struct Repeat {
    code: Keycode,
    mods: Mods,
    timer: RegistrationToken,
}

impl Uwc {
    /// A key went down or up.
    pub fn key(&mut self, code: Keycode, state: KeyState, time: u32) {
        let pressed = state == KeyState::Pressed;
        let mut released = None;
        if !pressed {
            self.shortcut_release(By::Key(code));
        }
        if pressed {
            self.not_a_tap();
        } else if let Some(i) = self.keys.releases.iter().position(|(c, _)| *c == code) {
            released = Some(self.keys.releases.remove(i).1);
        }
        let kb = self.keyboard();
        let before = kb.modifier_state();
        let mut typed = false;
        let take = kb.input::<Take, _>(self, code, state, SERIAL_COUNTER.next_serial(), time, |state, mods, key| {
            if !pressed {
                let taken = state.keys.taken.contains(&code);
                state.keys.taken.retain(|c| *c != code);
                return if taken { FilterResult::Intercept(Take::Swallow) } else { FilterResult::Forward };
            }
            if key.modified_sym() == Keysym::Escape && state.pick_cancel("nothing was picked") {
                state.keys.taken.push(code);
                return FilterResult::Intercept(Take::Swallow);
            }
            let take = state.key_taken(mods_of(mods), code, &key);
            // Any key puts the list of binds away, and still does what it does. Escape only does that.
            let sym = key.modified_sym();
            let again = matches!(&take, Some(Take::Run(b)) if b.action == Action::ShowBinds);
            let hide = !sym.is_modifier_key() && !again && state.notices.hide_binds();
            if hide {
                state.damage();
            }
            let take = if hide { take.or((sym == Keysym::Escape).then_some(Take::Swallow)) } else { take };
            match take {
                Some(take) => {
                    state.keys.taken.push(code);
                    FilterResult::Intercept(take)
                }
                None => {
                    typed = !key.modified_sym().is_modifier_key();
                    FilterResult::Forward
                }
            }
        });
        if typed && self.config.cursor_hide_typing {
            self.cursor_hide();
        }
        // (No new frame: only IPC tells it.)
        self.ipc.dirty |= self.mod_held(&before) != self.mod_held(&kb.modifier_state());
        // Letting go of the key, or changing the modifiers, ends its repeat; so does another bind.
        let mods = mods_of(&kb.modifier_state());
        let ended = |r: &Repeat| (r.code == code && !pressed) || r.mods != mods || matches!(take, Some(Take::Run(_)));
        if self.keys.repeat.as_ref().is_some_and(ended) {
            self.key_repeat_stop();
        }
        match take {
            Some(Take::Run(bind)) => {
                if bind.repeats() {
                    self.key_repeat_start(code, mods, bind.clone());
                }
                match bind.action {
                    // Up for as long as the modifiers of the bind are held.
                    Action::SwitchWindows(by) => self.switch_windows(by, Some(bind.mods)),
                    // For as long as the key is.
                    Action::GlobalShortcut { .. } | Action::SendKey { .. } => {
                        self.shortcut_press(By::Key(code), &bind.action);
                    }
                    _ => self.run_action(&bind.action),
                }
            }
            Some(Take::Switch(k)) => self.switch_key(k),
            Some(Take::Hint(k)) => self.hint_key(k),
            Some(Take::LeaveMode) => self.set_key_mode(None),
            Some(Take::Swallow) | None => {}
        }
        self.switch_held(mods);
        // (Something may have locked the screen since the key went down.)
        if let Some(b) = released.filter(|b| bind_runs(b, self.is_locked(), self.shortcuts_inhibited())) {
            self.run_action(&b.action);
        }
        // A layout key (grp:alt_shift_toggle and friends) may have switched the layout.
        self.refresh_layout();
    }

    /// Something else happens while keys are down: a modifier key among them is being held for that, not tapped.
    pub fn not_a_tap(&mut self) {
        self.keys.releases.retain(|(_, b)| !b.sym.is_modifier_key());
    }

    /// What uwc does with a key press; None = it is the client's.
    fn key_taken(&mut self, mods: Mods, code: Keycode, key: &KeysymHandle<'_>) -> Option<Take> {
        let (locked, inhibited) = (self.is_locked(), self.shortcuts_inhibited());
        let sym = key.modified_sym();
        let modifier = sym.is_modifier_key();
        // Hint mode takes every key away from binds and clients. (Not the modifiers: the client has to
        // know which are down when it gets the keyboard back.)
        if self.hints_active() && !locked {
            return Some(Take::Hint(match sym {
                _ if modifier => return None,
                Keysym::Escape => HintKey::Cancel,
                Keysym::BackSpace => HintKey::Backspace,
                _ => match char::from_u32(smithay::input::keyboard::xkb::keysym_to_utf32(sym)) {
                    Some(c) if c.is_ascii_alphanumeric() => HintKey::Char(c),
                    _ => HintKey::Ignore,
                },
            }));
        }
        // What is on the key, and then what it is with the modifiers held: XF86Switch_VT_3 is on F3 only with
        // Ctrl+Alt, KP_1 only with Num Lock.
        let mut syms: Vec<Keysym> = key.raw_syms().iter().map(|&s| crate::config::lower(s)).collect();
        syms.push(crate::config::lower(sym));
        let find = |binds: &[KeyBind]| {
            let fits = |b: &&KeyBind| !b.on_release && bind_runs(b, locked, inhibited) && b.mods == mods;
            let on = |s: &Keysym| binds.iter().filter(fits).find(|b| b.sym == *s);
            syms.iter().find_map(on).map(|b| Take::Run(b.clone()))
        };
        // The switcher has every key too. Its own binds step; with only one, Shift turns it around.
        if self.switcher.is_some() && !locked {
            let bare = Mods { shift: false, ..mods };
            let steps = |m: Mods| {
                let b = self.config.keys.iter().find(|b| b.mods == m && syms.contains(&b.sym));
                b.and_then(|b| if let Action::SwitchWindows(by) = b.action { Some((by, b.clone())) } else { None })
            };
            return match (steps(mods), steps(bare)) {
                (Some((_, bind)), _) => Some(Take::Run(bind)),
                (None, Some((by, _))) => Some(Take::Switch(SwitchKey::Step(-by))),
                _ => Some(Take::Switch(match sym {
                    _ if modifier => return None,
                    Keysym::Escape => SwitchKey::Cancel,
                    Keysym::Return | Keysym::KP_Enter => SwitchKey::Go,
                    Keysym::Left | Keysym::Up => SwitchKey::Step(-1),
                    Keysym::Right | Keysym::Down => SwitchKey::Step(1),
                    _ => return Some(Take::Swallow),
                })),
            };
        }
        if locked || inhibited {
            self.set_key_mode(None);
        }
        // One for when it is let go. (Pressing a modifier key changes the modifiers, which is not what is meant.)
        let others = without(mods, sym);
        let on_release = |binds: &[KeyBind]| {
            let fits = |b: &&KeyBind| b.on_release && b.mods == others && syms.contains(&b.sym);
            binds.iter().find(|b| fits(b) && bind_runs(b, locked, inhibited)).cloned()
        };
        let mode = self.keys.mode.as_ref().and_then(|m| self.config.mode(m));
        let release = mode.and_then(on_release).or_else(|| on_release(&self.config.keys));
        // The client has to know about modifiers, always.
        let hold = release.as_ref().filter(|_| !modifier).map(|_| Take::Swallow);
        self.keys.releases.extend(release.map(|b| (code, b)));
        // A mode's own keys come first, then the binds that always work; no other key reaches a client.
        if let Some(mode) = self.keys.mode.as_ref().and_then(|m| self.config.mode(m)) {
            return find(mode).or_else(|| find(&self.config.keys)).or(hold).or(match sym {
                _ if modifier => None,
                Keysym::Escape => Some(Take::LeaveMode),
                _ => Some(Take::Swallow),
            });
        }
        find(&self.config.keys).or(hold)
    }

    /// `enter-mode` / `leave-mode`.
    pub fn set_key_mode(&mut self, mode: Option<String>) {
        if self.keys.mode != mode {
            self.keys.mode = mode;
            self.damage();
        }
    }

    pub fn key_repeat_stop(&mut self) {
        if let Some(r) = self.keys.repeat.take() {
            self.loop_handle.remove(r.timer);
        }
    }

    /// Run `bind` again and again while its key stays down, at the rate clients repeat keys.
    fn key_repeat_start(&mut self, code: Keycode, mods: Mods, bind: KeyBind) {
        let k = &self.config.keyboard;
        if k.repeat_rate <= 0 {
            return;
        }
        let every = Duration::from_secs_f64(1.0 / k.repeat_rate as f64);
        let first = Timer::from_duration(Duration::from_millis(k.repeat_delay.max(0) as u64));
        let timer = self.loop_handle.insert_source(first, move |_, _, state| {
            if !bind_runs(&bind, state.is_locked(), state.shortcuts_inhibited()) {
                state.keys.repeat = None;
                return TimeoutAction::Drop;
            }
            state.run_action(&bind.action);
            TimeoutAction::ToDuration(every)
        });
        self.keys.repeat = timer.ok().map(|timer| Repeat { code, mods, timer });
    }

    /// Drop what a panic may have left half done.
    pub fn keys_reset(&mut self) {
        self.key_repeat_stop();
        self.keys.releases.clear();
        self.shortcuts_reset();
        self.set_key_mode(None);
        self.switch_key(SwitchKey::Cancel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_ways_out_run_while_locked_or_inhibited() {
        let (mods, sym) = (Mods::default(), Keysym::a);
        let bind = |action| KeyBind { mods, sym, action, when_locked: false, repeat: None, on_release: false };
        let (vt, quit) = (bind(Action::SwitchVt(2)), bind(Action::Quit));
        let esc = bind(Action::ToggleShortcutsInhibit);
        let volume = KeyBind { when_locked: true, ..bind(Action::SpawnSh("true".into())) };
        assert!(bind_runs(&quit, false, false));
        assert!(!bind_runs(&quit, true, false), "no binds on a locked screen");
        assert!(!bind_runs(&quit, false, true), "nor while a client holds the shortcuts");
        assert!(bind_runs(&vt, true, false), "but you can always leave for another VT");
        assert!(bind_runs(&vt, false, true));
        assert!(bind_runs(&esc, false, true), "and take the shortcuts back");
        assert!(!bind_runs(&esc, true, true), "nothing else unlocks a lock");
        assert!(bind_runs(&volume, true, false), "unless the bind says so");
        assert!(!bind_runs(&volume, false, true), "a VM still gets every key it asked for");
    }
}
