//! Drag-and-drop between clients: the picture of what is dragged, which follows the pointer or finger.
//! (The offers and the drop itself are smithay's.)

use smithay::{
    backend::renderer::{
        element::{
            surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
            Kind,
        },
        gles::GlesRenderer,
    },
    input::Seat,
    reexports::wayland_server::protocol::{wl_data_source::WlDataSource, wl_surface::WlSurface},
    utils::{IsAlive, Logical, Physical, Point, Scale},
    wayland::{
        compositor::{with_states, SurfaceAttributes},
        selection::data_device::{ClientDndGrabHandler, ServerDndGrabHandler},
    },
};

use crate::{render::UwcElement, state::Uwc};

/// Drag-and-drop between clients.
#[derive(Default)]
pub struct Dnd {
    /// What shows under the pointer.
    pub icon: Option<DndIcon>,
    /// Windows that go along (toplevel_drag.rs).
    pub toplevels: crate::toplevel_drag::ToplevelDrags,
}

pub struct DndIcon {
    pub surface: WlSurface,
    /// Where the client puts it, from the pointer (it moves it with the offset of its commits).
    offset: Point<i32, Logical>,
    /// It is dragged by a finger, not the pointer.
    touch: bool,
}

impl ClientDndGrabHandler for Uwc {
    fn started(&mut self, source: Option<WlDataSource>, icon: Option<WlSurface>, _seat: Seat<Self>) {
        let touch = self.buttons.down.is_empty() && self.touch.held.is_some();
        self.dnd.icon = icon.map(|surface| DndIcon { surface, offset: (0, 0).into(), touch });
        // A drag-and-drop goes by what is under the pointer or finger, not by what was pressed.
        self.buttons.held = None;
        self.touch.held = None;
        self.carry_started(source, touch);
        self.damage();
    }

    fn dropped(&mut self, _target: Option<WlSurface>, _validated: bool, _seat: Seat<Self>) {
        self.dnd.icon = None;
        self.carry_ended();
        self.damage();
    }
}

impl ServerDndGrabHandler for Uwc {}

impl Uwc {
    /// A commit of the icon may move it.
    pub fn dnd_icon_commit(&mut self, surface: &WlSurface) {
        if let Some(icon) = self.dnd.icon.as_mut().filter(|i| i.surface == *surface) {
            let delta = with_states(surface, |s| {
                s.cached_state.get::<SurfaceAttributes>().current().buffer_delta.take().unwrap_or_default()
            });
            icon.offset += delta;
        }
    }

    /// The icon on monitor `m`, just under the pointer.
    pub fn dnd_icon_elements(&self, renderer: &mut GlesRenderer, m: usize, scale: f64) -> Vec<UwcElement> {
        let Some(icon) = self.dnd.icon.as_ref().filter(|i| i.surface.alive()) else { return Vec::new() };
        let at = if icon.touch { self.touch.last } else { self.cursor };
        if self.mon_at(at) != m {
            return Vec::new();
        }
        let at = at - self.origin_of(m) + icon.offset.to_f64();
        let at: Point<i32, Physical> = at.to_physical(scale).to_i32_round();
        render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
            renderer,
            &icon.surface,
            at,
            Scale::from(scale),
            1.0,
            Kind::Unspecified,
        )
        .into_iter()
        .map(UwcElement::Layer)
        .collect()
    }
}
