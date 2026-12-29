//! What the seat's keyboard is on: a surface, and the X11 window that draws with it when it is one. Xwayland
//! passes keys only to the window that has X's own input focus, which the window manager (uwc) has to give it.

use std::borrow::Cow;

use smithay::{
    backend::input::KeyState,
    desktop::PopupKind,
    input::{
        keyboard::{KeyboardTarget, KeysymHandle, ModifiersState},
        Seat,
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{IsAlive, Serial},
    wayland::seat::WaylandFocus,
    xwayland::X11Surface,
};

use crate::state::Uwc;

#[derive(Debug, Clone, PartialEq)]
pub struct KeyTarget {
    pub surface: WlSurface,
    /// Boxed: it is far larger than a surface handle.
    x11: Option<Box<X11Surface>>,
}

impl KeyTarget {
    pub fn new(surface: WlSurface, x11: Option<&X11Surface>) -> KeyTarget {
        KeyTarget { surface, x11: x11.map(|x| Box::new(x.clone())) }
    }
}

impl From<PopupKind> for KeyTarget {
    fn from(p: PopupKind) -> KeyTarget {
        KeyTarget::new(p.into(), None)
    }
}

impl From<KeyTarget> for WlSurface {
    fn from(t: KeyTarget) -> WlSurface {
        t.surface
    }
}

impl IsAlive for KeyTarget {
    fn alive(&self) -> bool {
        self.surface.alive()
    }
}

impl WaylandFocus for KeyTarget {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        Some(Cow::Borrowed(&self.surface))
    }
}

// The X11 side does the surface's part too.
impl KeyboardTarget<Uwc> for KeyTarget {
    fn enter(&self, seat: &Seat<Uwc>, data: &mut Uwc, keys: Vec<KeysymHandle<'_>>, serial: Serial) {
        match &self.x11 {
            Some(x) => x.enter(seat, data, keys, serial),
            None => KeyboardTarget::enter(&self.surface, seat, data, keys, serial),
        }
    }

    fn leave(&self, seat: &Seat<Uwc>, data: &mut Uwc, serial: Serial) {
        match &self.x11 {
            Some(x) => KeyboardTarget::leave(&**x, seat, data, serial),
            None => KeyboardTarget::leave(&self.surface, seat, data, serial),
        }
    }

    fn key(&self, seat: &Seat<Uwc>, data: &mut Uwc, key: KeysymHandle<'_>, state: KeyState, serial: Serial, time: u32) {
        match &self.x11 {
            Some(x) => x.key(seat, data, key, state, serial, time),
            None => self.surface.key(seat, data, key, state, serial, time),
        }
    }

    fn modifiers(&self, seat: &Seat<Uwc>, data: &mut Uwc, modifiers: ModifiersState, serial: Serial) {
        match &self.x11 {
            Some(x) => x.modifiers(seat, data, modifiers, serial),
            None => self.surface.modifiers(seat, data, modifiers, serial),
        }
    }
}
