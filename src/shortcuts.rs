//! Keys for programs that do not have the keyboard, such as push-to-talk in a call while you play a game. Two ways:
//!
//! - `global-shortcut`: the program says what it can do (hyprland-global-shortcuts-v1, by itself like Quickshell or
//!   through xdg-desktop-portal-hyprland, the GlobalShortcuts portal) and a bind says with which key.
//! - `send-key`: any program gets a key as if it had the keyboard, also one that knows nothing of the above.
//!
//! Both last as long as the key or button of the bind is held.

use smithay::{
    backend::input::Keycode,
    input::keyboard::Keysym,
    reexports::wayland_server::{
        backend::ClientId,
        protocol::{
            wl_keyboard::{KeyState, WlKeyboard},
            wl_surface::WlSurface,
        },
        Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
    },
    utils::{Clock, Monotonic, SERIAL_COUNTER},
    wayland::seat::WaylandFocus,
    xwayland::X11Surface,
};

use crate::{
    config::{Action, Mods},
    protocols::hyprland_global_shortcuts::server::{
        hyprland_global_shortcut_v1::{self, HyprlandGlobalShortcutV1},
        hyprland_global_shortcuts_manager_v1::{self, HyprlandGlobalShortcutsManagerV1},
    },
    rules::glob,
    state::Uwc,
};

/// What holds a shortcut down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum By {
    Key(Keycode),
    Button(u32),
}

/// Something a program can do.
struct Offer {
    app_id: String,
    id: String,
    description: String,
    /// How the program thinks it is done. Only words: the binds decide.
    trigger: String,
    resource: HyprlandGlobalShortcutV1,
}

enum Down {
    Shortcuts(Vec<HyprlandGlobalShortcutV1>),
    Key(Box<SentKey>),
}

/// A key that a program was sent.
struct SentKey {
    surface: WlSurface,
    /// The modifiers that are not down by themselves, and the key.
    codes: Vec<Keycode>,
    /// It was told that it has the keyboard, and must hear when that is over.
    lent: bool,
    /// So was the X server, which gives keys only to the window with its own focus.
    x11: Option<X11Surface>,
}

#[derive(Default)]
pub struct Shortcuts {
    offers: Vec<Offer>,
    down: Vec<(By, Down)>,
}

/// The modifiers as `wl_keyboard` has them: these are the same in every keymap.
fn mask(m: Mods) -> u32 {
    u32::from(m.shift) | u32::from(m.ctrl) << 2 | u32::from(m.alt) << 3 | u32::from(m.logo) << 6
}

impl Uwc {
    pub fn global_shortcuts_new(dh: &DisplayHandle) {
        dh.create_global::<Uwc, HyprlandGlobalShortcutsManagerV1, ()>(1, ());
    }

    /// The key or button of a bind with `action` went down.
    pub fn shortcut_press(&mut self, by: By, action: &Action) {
        self.shortcut_release(by);
        let down = match action {
            Action::GlobalShortcut { app_id, id } => {
                let its = |o: &&Offer| glob(app_id, &o.app_id) && glob(id, &o.id);
                Down::Shortcuts(self.shortcuts.offers.iter().filter(its).map(|o| o.resource.clone()).collect())
            }
            Action::SendKey { mods, sym, to } => match self.send_key(*mods, *sym, to) {
                Some(key) => Down::Key(Box::new(key)),
                None => return,
            },
            _ => return,
        };
        if let Down::Shortcuts(all) = &down {
            let (hi, lo, nsec) = Self::shortcut_time();
            all.iter().for_each(|s| s.pressed(hi, lo, nsec));
        }
        self.shortcuts.down.push((by, down));
    }

    /// It went up. (Nothing, if there was no such bind on it.)
    pub fn shortcut_release(&mut self, by: By) {
        while let Some(i) = self.shortcuts.down.iter().position(|(b, _)| *b == by) {
            match self.shortcuts.down.remove(i).1 {
                Down::Shortcuts(all) => {
                    let (hi, lo, nsec) = Self::shortcut_time();
                    all.iter().filter(|s| s.is_alive()).for_each(|s| s.released(hi, lo, nsec));
                }
                Down::Key(key) => self.take_key_back(&key),
            }
        }
    }

    /// Down and up at once, for what cannot be held (a gesture, IPC).
    pub fn shortcut_tap(&mut self, action: &Action) {
        let by = By::Button(0);
        self.shortcut_press(by, action);
        self.shortcut_release(by);
    }

    /// The program `next` is about to get the keyboard: it must not think that it has it already.
    pub fn shortcuts_before_focus(&mut self, next: Option<&ClientId>) {
        let lent = |d: &Down| match d {
            Down::Key(k) if k.lent => k.surface.client().map(|c| c.id()),
            _ => None,
        };
        while let Some((by, _)) = self.shortcuts.down.iter().find(|(_, d)| next.is_some() && lent(d).as_ref() == next) {
            self.shortcut_release(*by);
        }
    }

    pub fn shortcuts_reset(&mut self) {
        while let Some((by, _)) = self.shortcuts.down.first() {
            self.shortcut_release(*by);
        }
    }

    /// For IPC: what programs offer.
    pub fn shortcut_list(&self) -> Vec<crate::protocol::Shortcut> {
        let bound = |o: &Offer| {
            let its = |a: &Action| matches!(a, Action::GlobalShortcut { app_id, id } if glob(app_id, &o.app_id) && glob(id, &o.id));
            self.config.keys.iter().any(|b| its(&b.action)) || self.config.mouse.iter().any(|b| its(&b.action))
        };
        let offers = self.shortcuts.offers.iter().filter(|o| o.resource.is_alive());
        offers
            .map(|o| crate::protocol::Shortcut {
                app_id: o.app_id.clone(),
                id: o.id.clone(),
                description: o.description.clone(),
                trigger: o.trigger.clone(),
                bound: bound(o),
            })
            .collect()
    }

    fn shortcut_time() -> (u32, u32, u32) {
        let now = std::time::Duration::from(Clock::<Monotonic>::new().now());
        ((now.as_secs() >> 32) as u32, now.as_secs() as u32, now.subsec_nanos())
    }

    /// Press a key in the window of `to` that was used last, wherever it is.
    fn send_key(&mut self, mods: Mods, sym: Keysym, to: &str) -> Option<SentKey> {
        let window = self.clients.iter().rev().find(|c| glob(to, &c.app_id()));
        let Some((surface, x11)) = window.and_then(|c| Some((c.surface()?, c.x11().cloned()))) else {
            tracing::info!("send-key: no window with app-id `{to}`");
            return None;
        };
        let Some(key) = self.code_of(sym) else {
            tracing::warn!("send-key: {} is not on this keyboard", sym.name().unwrap_or("that key"));
            return None;
        };
        let client = surface.client()?;
        let kb = self.keyboard();
        let has_it = kb.current_focus().is_some_and(|f| f.same_client_as(&surface.id()));
        // Those that are down already it knows about, if it has the keyboard.
        let down = if has_it { kb.pressed_keys() } else { Default::default() };
        let held = [
            (mods.ctrl, Keysym::Control_L),
            (mods.shift, Keysym::Shift_L),
            (mods.alt, Keysym::Alt_L),
            (mods.logo, Keysym::Super_L),
        ];
        let held = held.into_iter().filter(|(on, _)| *on).filter_map(|(_, m)| self.code_of(m));
        let mut codes: Vec<Keycode> = held.filter(|c| !down.contains(c)).collect();
        codes.push(key);
        let x11 = x11.filter(|_| !has_it);
        if let Some(x) = &x11 {
            x.lend_input_focus(true);
        }
        let serialized = kb.modifier_state().serialized;
        let time = self.start_time.elapsed().as_millis() as u32;
        for k in self.keyboards_of(&client) {
            if !has_it {
                k.enter(SERIAL_COUNTER.next_serial().into(), &surface, Vec::new());
            }
            for c in &codes {
                if *c == key {
                    let serial = SERIAL_COUNTER.next_serial().into();
                    k.modifiers(serial, mask(mods), 0, serialized.locked, serialized.layout_effective);
                }
                k.key(SERIAL_COUNTER.next_serial().into(), time, c.raw() - 8, KeyState::Pressed);
            }
        }
        Some(SentKey { surface, codes, lent: !has_it, x11 })
    }

    fn take_key_back(&mut self, key: &SentKey) {
        let Some(client) = key.surface.client() else { return };
        let kb = self.keyboard();
        let has_it = kb.current_focus().is_some_and(|f| f.same_client_as(&key.surface.id()));
        // Without the keyboard, no key is down for it.
        if !key.lent && !has_it {
            return;
        }
        let time = self.start_time.elapsed().as_millis() as u32;
        let now = kb.modifier_state().serialized;
        for k in self.keyboards_of(&client) {
            for c in key.codes.iter().rev() {
                k.key(SERIAL_COUNTER.next_serial().into(), time, c.raw() - 8, KeyState::Released);
            }
            let depressed = if key.lent { 0 } else { now.depressed };
            let serial = SERIAL_COUNTER.next_serial().into();
            k.modifiers(serial, depressed, now.latched, now.locked, now.layout_effective);
            if key.lent {
                k.leave(SERIAL_COUNTER.next_serial().into(), &key.surface);
            }
        }
        if let Some(x) = &key.x11 {
            x.lend_input_focus(false);
        }
    }

    fn keyboards_of(&self, client: &Client) -> Vec<WlKeyboard> {
        self.keyboard().client_keyboards(client).filter(Resource::is_alive).collect()
    }

    /// The key with this symbol on it, best in the layout in use.
    fn code_of(&mut self, sym: Keysym) -> Option<Keycode> {
        let kb = self.keyboard();
        kb.with_xkb_state(self, |context| {
            let xkb = context.xkb().lock().unwrap();
            let on = |code: Keycode, layout| {
                xkb.raw_syms_for_key_in_layout(code, layout).iter().any(|s| crate::config::lower(*s) == sym)
            };
            let layouts = std::iter::once(xkb.active_layout()).chain(xkb.layouts());
            // (evdev's keys, 8 higher.)
            layouts.into_iter().find_map(|l| (9..=767).map(Keycode::new).find(|c| on(*c, l)))
        })
    }
}

impl GlobalDispatch<HyprlandGlobalShortcutsManagerV1, ()> for Uwc {
    fn can_view(client: Client, _: &()) -> bool {
        !crate::sandbox::is_sandboxed(&client)
    }

    fn bind(
        _: &mut Uwc,
        _: &DisplayHandle,
        _: &Client,
        resource: New<HyprlandGlobalShortcutsManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Uwc>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<HyprlandGlobalShortcutsManagerV1, ()> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        _: &HyprlandGlobalShortcutsManagerV1,
        request: hyprland_global_shortcuts_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Uwc>,
    ) {
        use hyprland_global_shortcuts_manager_v1::Request::RegisterShortcut;
        if let RegisterShortcut { shortcut, id, app_id, description, trigger_description: trigger } = request {
            // (The protocol has an error for one that is there already. It would take the portal down with everything
            // else that goes through it; here both are told.)
            let resource = init.init(shortcut, ());
            tracing::info!("{app_id} offers the global shortcut {id}: {description}");
            state.shortcuts.offers.push(Offer { app_id, id, description, trigger, resource });
        }
    }
}

impl Dispatch<HyprlandGlobalShortcutV1, ()> for Uwc {
    fn request(
        _: &mut Uwc,
        _: &Client,
        _: &HyprlandGlobalShortcutV1,
        _: hyprland_global_shortcut_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Uwc>,
    ) {
    }

    fn destroyed(state: &mut Uwc, _: ClientId, resource: &HyprlandGlobalShortcutV1, _: &()) {
        state.shortcuts.offers.retain(|o| o.resource != *resource);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_modifiers_are_where_every_keymap_has_them() {
        let m = |f: fn(&mut Mods)| {
            let mut m = Mods::default();
            f(&mut m);
            mask(m)
        };
        assert_eq!([m(|m| m.shift = true), m(|m| m.ctrl = true)], [1, 4]);
        assert_eq!([m(|m| m.alt = true), m(|m| m.logo = true)], [8, 64]);
    }
}
