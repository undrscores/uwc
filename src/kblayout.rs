//! The keyboard layout in use, Caps Lock and Num Lock, and what the config says about the keyboard.

use smithay::input::keyboard::{LedState, ModifiersState, XkbConfig};

use crate::state::Uwc;

pub struct KbLayout {
    /// The active keyboard layout: (index, name, count).
    pub layout: (usize, String, usize),
    /// The layout each window last had (`per-window-layout`).
    pub of_windows: std::collections::HashMap<u32, usize>,
    /// Caps Lock and Num Lock as IPC last heard, and the keyboard lights as they were last set.
    pub locks: ModifiersState,
    leds: LedState,
}

impl Default for KbLayout {
    fn default() -> Self {
        let layout = (0, String::new(), 1);
        KbLayout { layout, of_windows: Default::default(), locks: Default::default(), leds: Default::default() }
    }
}

impl Uwc {
    /// Read the keyboard layout in use from xkb into the cache IPC reports: (index, name, how many).
    /// Called after anything that can change it (a key, `set_layout`, a new keymap).
    pub fn refresh_layout(&mut self) {
        let kb = self.keyboard();
        let info = kb.with_xkb_state(self, |ctx| {
            let xkb = ctx.xkb().lock().unwrap();
            let i = xkb.active_layout();
            (i.0 as usize, xkb.layout_name(i).to_string(), xkb.layouts().count())
        });
        if info != self.kb.layout {
            self.kb.layout = info;
            self.ipc.dirty = true;
        }
        let locks = kb.modifier_state();
        if (locks.caps_lock, locks.num_lock) != (self.kb.locks.caps_lock, self.kb.locks.num_lock) {
            self.ipc.dirty = true;
        }
        self.kb.locks = locks;
        let leds = kb.led_state();
        if leds != self.kb.leds {
            self.kb.leds = leds;
            self.backend.set_leds(leds);
        }
    }

    /// Switch to layout `n`, or the next one.
    pub fn set_layout(&mut self, n: Option<usize>) {
        let kb = self.keyboard();
        kb.with_xkb_state(self, |mut ctx| match n {
            Some(n) => ctx.set_layout(smithay::input::keyboard::Layout(n as u32)),
            None => ctx.cycle_next_layout(),
        });
        self.refresh_layout();
    }

    /// Keyboard layout and repeat from the config (all backends); pointer settings are libinput's (udev).
    /// `before` is the keyboard section as it was, if this is not the start.
    pub fn apply_input_config(&mut self, before: Option<crate::config::Keyboard>) {
        let k = self.config.keyboard.clone();
        if before.as_ref() == Some(&k) {
            // A new keymap lets go of what is held and goes back to the first layout: not for nothing.
            return;
        }
        let kb = self.keyboard();
        let was = kb.modifier_state();
        let xkb = XkbConfig {
            rules: &k.rules,
            model: &k.model,
            layout: &k.layout,
            variant: &k.variant,
            options: k.options.clone(),
        };
        // The config was only accepted if this keymap compiles, so this does not fail in practice.
        if let Err(e) = kb.set_xkb_config(self, xkb) {
            tracing::warn!("keymap: {e:?}");
        }
        let numlock = k.numlock && !before.is_some_and(|b| b.numlock);
        let locks =
            ModifiersState { caps_lock: was.caps_lock, num_lock: was.num_lock || numlock, ..Default::default() };
        if locks != ModifiersState::default() {
            kb.set_modifier_state(locks);
            // The app with the keyboard hears of it by getting the keyboard anew.
            kb.set_focus(self, None, smithay::utils::SERIAL_COUNTER.next_serial());
            self.update_keyboard_focus();
        }
        kb.change_repeat_info(k.repeat_rate, k.repeat_delay);
        self.kb.of_windows.clear();
        self.refresh_layout();
    }
}
