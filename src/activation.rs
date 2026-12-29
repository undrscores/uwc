//! xdg-activation-v1: apps ask for focus. A launcher or another app (an "open link" click) hands the target an
//! activation token. One that comes from something you did (a key or a click in the window that had the keyboard)
//! focuses the target, revealing it on the canvas. Any other request, and one for a window on another tag, flags the
//! window urgent instead: the `urgent-*` colors, the marks at the edges of the screen, the `urgent` rule matcher,
//! bars and the hook show that, and focusing the window answers it. `focus-on-activation` changes which is which.

use smithay::{
    input::Seat,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    wayland::xdg_activation::{XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData},
};

use crate::state::Uwc;

/// Older than this, a token does not focus anything (the same freshness window most compositors
/// that check use).
const TOKEN_SECS: u64 = 10;

/// Which activation requests focus a window; the others flag it urgent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusOn {
    /// The ones that come from something you did.
    Input,
    Always,
    Never,
}

/// Attached to a token that comes from the user's own input.
struct FromInput;

impl XdgActivationHandler for Uwc {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.globals.activation
    }

    fn token_created(&mut self, _: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        // Its serial has to be of an event the client got since the keyboard last went to a window: a serial from
        // before is of a window that has not been used since.
        let from_input = data.serial.is_some_and(|(serial, seat)| {
            Seat::from_resource(&seat).as_ref() == Some(&self.seat)
                && self.keyboard().last_enter().is_some_and(|last| serial.is_no_older_than(&last))
        });
        if from_input {
            data.user_data.insert_if_missing_threadsafe(|| FromInput);
        }
        true
    }

    fn request_activation(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData, surface: WlSurface) {
        let Some(i) = self.client_by_surface(&surface) else { return };
        let fresh = data.timestamp.elapsed().as_secs() <= TOKEN_SECS;
        let focus = match self.config.focus_on_activation {
            FocusOn::Input => fresh && data.user_data.get::<FromInput>().is_some(),
            FocusOn::Always => fresh,
            FocusOn::Never => false,
        };
        let id = self.clients[i].id;
        if focus && self.visible(&self.clients[i]) {
            self.focus_and_reveal(id);
        } else {
            self.set_urgent(id, true);
        }
    }
}

impl Uwc {
    /// Flag a window as wanting attention, or not any more. The one with the keyboard has it already.
    pub fn set_urgent(&mut self, id: u32, on: bool) {
        let Some(i) = self.client_index(id) else { return };
        if self.clients[i].urgent == on || (on && self.focus == Some(id)) {
            return;
        }
        self.clients[i].urgent = on;
        if on {
            self.run_hook(crate::hooks::Hook::Urgent, Some(i));
        }
        self.deco_commit.increment();
        self.damage();
    }
}
