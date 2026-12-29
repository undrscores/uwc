//! wp-pointer-warp-v1: a program puts the pointer somewhere else on its own window (dragging a value on and on in
//! Blender, a map that turns under the pointer). Only the program the pointer is on may, and only within the
//! surface it names; anything else is ignored, as the protocol has it.

use smithay::{
    backend::renderer::utils::with_renderer_surface_state,
    input::pointer::PointerHandle,
    reexports::{
        wayland_protocols::wp::pointer_warp::v1::server::wp_pointer_warp_v1::{Request, WpPointerWarpV1},
        wayland_server::{
            protocol::{wl_pointer::WlPointer, wl_surface::WlSurface},
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
        },
    },
    utils::{Logical, Point, Serial},
    wayland::seat::WaylandFocus,
};

use crate::state::Uwc;

impl Uwc {
    pub fn pointer_warp_new(dh: &DisplayHandle) {
        dh.create_global::<Uwc, WpPointerWarpV1, ()>(1, ());
    }

    /// Put the pointer at `at` on `surface`, if its program may.
    fn warp_pointer(&mut self, surface: &WlSurface, pointer: &WlPointer, at: Point<f64, Logical>, serial: Serial) {
        let entered = PointerHandle::<Uwc>::from_resource(pointer).and_then(|p| p.last_enter());
        let its = self.pointer().current_focus().is_some_and(|f| f.same_client_as(&surface.id()));
        let size = with_renderer_surface_state(surface, |s| s.surface_size()).flatten().unwrap_or_default();
        let inside = at.x >= 0.0 && at.y >= 0.0 && at.x < size.w as f64 && at.y < size.h as f64;
        if entered != Some(serial) || !its || !inside || self.drag.what.is_some() || self.is_locked() {
            return;
        }
        let to = self.hold_surface(surface).and_then(|h| self.held_on_screen(&h, at));
        // Part of the window may be off the screen, where the pointer cannot go.
        if let Some(to) = to.filter(|p| self.monitor_rects().iter().any(|r| r.to_f64().contains(*p))) {
            self.cursor = to;
            self.refresh_pointer();
            self.damage();
        }
    }
}

impl GlobalDispatch<WpPointerWarpV1, ()> for Uwc {
    fn bind(
        _: &mut Uwc,
        _: &DisplayHandle,
        _: &Client,
        resource: New<WpPointerWarpV1>,
        _: &(),
        init: &mut DataInit<'_, Uwc>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<WpPointerWarpV1, ()> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        _: &WpPointerWarpV1,
        request: Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Uwc>,
    ) {
        if let Request::WarpPointer { surface, pointer, x, y, serial } = request {
            state.warp_pointer(&surface, &pointer, (x, y).into(), serial.into());
        }
    }
}
