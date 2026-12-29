//! Tearing (wp-tearing-control-v1): the frames of a fullscreen game go to the monitor the moment they are done, not at
//! its next refresh. That is the least delay between the mouse and the screen, at the price of a picture that may show
//! two frames at once. The option `tearing`, meant for a rule, says for which windows.

use smithay::{
    reexports::{
        wayland_protocols::wp::tearing_control::v1::server::{
            wp_tearing_control_manager_v1::{self as manager, WpTearingControlManagerV1},
            wp_tearing_control_v1::{self as control, PresentationHint, WpTearingControlV1},
        },
        wayland_server::{
            protocol::wl_surface::WlSurface, Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
            WEnum, Weak,
        },
    },
    wayland::compositor::{with_states, with_surface_tree_downward, Cacheable, TraversalAction},
};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::state::Uwc;

/// The option `tearing`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Tearing {
    #[default]
    Off,
    /// When the window asks for it, as games do whose vsync is off.
    Asked,
    On,
}

/// What a surface asked for, from its next commit on.
#[derive(Clone, Copy, Default)]
struct Asks(bool);

impl Cacheable for Asks {
    fn commit(&mut self, _: &DisplayHandle) -> Self {
        *self
    }
    fn merge_into(self, into: &mut Self, _: &DisplayHandle) {
        *into = self;
    }
}

/// In a surface's data: it has a `wp_tearing_control_v1`, and may not have two.
struct Controlled(AtomicBool);

/// Whether `surface` or a part of it asks for tearing. (Wine draws a game in a part of its window.)
fn asks(surface: &WlSurface) -> bool {
    let mut asked = false;
    with_surface_tree_downward(
        surface,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |_, states, _| asked |= states.cached_state.get::<Asks>().current().0,
        |_, _, _| true,
    );
    asked
}

impl Uwc {
    pub fn tearing_new(dh: &DisplayHandle) {
        dh.create_global::<Uwc, WpTearingControlManagerV1, ()>(1, ());
    }

    /// Called once per turn of the event loop, before drawing.
    pub fn tearing_update(&mut self) {
        for m in 0..self.monitors.len() {
            let tears =
                !self.is_locked() && self.game_tears(m) && self.backend.can_tear(&self.monitors[m].output.name());
            if self.monitors[m].tearing != tears {
                self.monitors[m].tearing = tears;
                self.ipc.dirty = true;
            }
        }
    }

    fn game_tears(&self, m: usize) -> bool {
        self.fullscreen_on(m).is_some_and(|c| match self.deco_for(c).tearing {
            Tearing::Off => false,
            Tearing::Asked => c.surface().is_some_and(|s| asks(&s)),
            Tearing::On => true,
        })
    }
}

impl GlobalDispatch<WpTearingControlManagerV1, ()> for Uwc {
    fn bind(
        _: &mut Uwc,
        _: &DisplayHandle,
        _: &Client,
        resource: New<WpTearingControlManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Uwc>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<WpTearingControlManagerV1, ()> for Uwc {
    fn request(
        _: &mut Uwc,
        _: &Client,
        resource: &WpTearingControlManagerV1,
        request: manager::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Uwc>,
    ) {
        if let manager::Request::GetTearingControl { id, surface } = request {
            let taken = with_states(&surface, |s| {
                s.data_map.get_or_insert_threadsafe(|| Controlled(false.into())).0.swap(true, Ordering::Relaxed)
            });
            init.init(id, surface.downgrade());
            if taken {
                resource.post_error(manager::Error::TearingControlExists, "the surface has a tearing control already");
            }
        }
    }
}

impl Dispatch<WpTearingControlV1, Weak<WlSurface>> for Uwc {
    fn request(
        _: &mut Uwc,
        _: &Client,
        _: &WpTearingControlV1,
        request: control::Request,
        surface: &Weak<WlSurface>,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Uwc>,
    ) {
        let Ok(surface) = surface.upgrade() else { return };
        with_states(&surface, |s| {
            let ask = |tear| s.cached_state.get::<Asks>().pending().0 = tear;
            match request {
                control::Request::SetPresentationHint { hint } => ask(hint == WEnum::Value(PresentationHint::Async)),
                control::Request::Destroy => {
                    ask(false);
                    if let Some(c) = s.data_map.get::<Controlled>() {
                        c.0.store(false, Ordering::Relaxed);
                    }
                }
                _ => {}
            }
        });
    }
}
