//! xdg-toplevel-drag-v1: a window that goes along with a drag-and-drop. This is how a browser tab is torn off: the
//! program starts to drag it, makes a window of it once it is outside, and takes that window away again when the
//! drag comes over another one it can go into.
//!
//! The window moves as in any drag (`Drag::Move`: the edges pan, it snaps, a tile is lifted and dropped), but the
//! pointer (or finger) goes on to whoever is under it: the drag-and-drop has to find where it could be dropped.

use smithay::reexports::{
    wayland_protocols::xdg::toplevel_drag::v1::server::{
        xdg_toplevel_drag_manager_v1::{self, XdgToplevelDragManagerV1},
        xdg_toplevel_drag_v1::{self, XdgToplevelDragV1},
    },
    wayland_server::{
        protocol::wl_data_source::WlDataSource, Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New,
        Resource,
    },
};

use crate::{drag::Drag, state::Uwc};

/// A drag-and-drop that may have a window with it.
pub struct ToplevelDrag {
    resource: XdgToplevelDragV1,
    source: WlDataSource,
    /// The window's id, and where in it the pointer is when it opens.
    window: Option<(u32, (i32, i32))>,
    /// The drag-and-drop came to its end.
    over: bool,
}

#[derive(Default)]
pub struct ToplevelDrags {
    all: Vec<ToplevelDrag>,
    /// What is being dragged.
    source: Option<WlDataSource>,
    /// The window that moves with it now.
    carried: Option<u32>,
}

impl Uwc {
    pub fn toplevel_drag_new(dh: &DisplayHandle) {
        dh.create_global::<Uwc, XdgToplevelDragManagerV1, ()>(1, ());
    }

    /// The window that is under the pointer because it is dragged: what is dragged can be dropped on what is
    /// behind it.
    pub fn carried(&self) -> Option<u32> {
        self.dnd.toplevels.carried
    }

    /// The window of the drag-and-drop that is going on.
    fn dragged_along(&self) -> Option<(u32, (i32, i32))> {
        let source = self.dnd.toplevels.source.as_ref()?;
        self.dnd.toplevels.all.iter().find(|d| d.source == *source && !d.over)?.window
    }

    /// Where window `id` opens (canvas px, for its own scale) if it is torn off now.
    pub fn torn_off_at(&self, id: u32, scale: f64) -> Option<(f64, f64)> {
        let (_, (x, y)) = self.dragged_along().filter(|(w, _)| *w == id)?;
        let p = self.drag_on_canvas();
        Some((p.x - x as f64 * scale, p.y - y as f64 * scale))
    }

    /// The window goes along from here, if there is one and it is there to see.
    pub fn carry_begin(&mut self) {
        let Some((id, _)) = self.dragged_along() else { return };
        let Some(i) = self.client_index(id).filter(|&i| self.clients[i].mapped) else { return };
        if self.drag.what.is_none() && (self.drag.by_finger || !self.buttons.down.is_empty()) {
            self.begin_move(i);
            self.drag.from_client = self.drag.what.is_some();
            self.dnd.toplevels.carried = self.drag.what.map(|_| id);
        }
    }

    /// Window `id` is gone, or hid itself.
    pub fn carry_forget(&mut self, id: u32) {
        let t = &mut self.dnd.toplevels;
        t.carried = t.carried.filter(|c| *c != id);
        t.all.iter_mut().filter(|d| d.window.is_some_and(|(w, _)| w == id)).for_each(|d| d.window = None);
    }

    /// Something went wrong (see `recover` in main.rs): no window may stay out of the pointer's reach.
    pub fn carry_reset(&mut self) {
        (self.dnd.toplevels.carried, self.dnd.toplevels.source) = (None, None);
        self.drag.by_finger = false;
    }

    /// A drag-and-drop began, with a finger or the pointer.
    pub fn carry_started(&mut self, source: Option<WlDataSource>, by_finger: bool) {
        self.dnd.toplevels.source = source;
        self.drag.by_finger = by_finger;
        self.carry_begin();
    }

    /// It is over.
    pub fn carry_ended(&mut self) {
        let t = &mut self.dnd.toplevels;
        let source = t.source.take();
        t.all.iter_mut().filter(|d| Some(&d.source) == source.as_ref()).for_each(|d| d.over = true);
        if let Some(id) = t.carried.take() {
            // The seat is still at it, and would wait for itself if it was asked something now.
            self.loop_handle.insert_idle(move |state| {
                if matches!(state.drag.what, Some(Drag::Move { id: d, .. }) if d == id) {
                    (state.drag.what, state.drag.from_client) = (None, false);
                    state.tile_drop(id);
                }
                state.drag.by_finger = false;
                state.refresh_pointer();
            });
        } else {
            self.drag.by_finger = false;
        }
    }
}

impl GlobalDispatch<XdgToplevelDragManagerV1, ()> for Uwc {
    fn bind(
        _: &mut Uwc,
        _: &DisplayHandle,
        _: &Client,
        resource: New<XdgToplevelDragManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Uwc>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<XdgToplevelDragManagerV1, ()> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        manager: &XdgToplevelDragManagerV1,
        request: xdg_toplevel_drag_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Uwc>,
    ) {
        let xdg_toplevel_drag_manager_v1::Request::GetXdgToplevelDrag { id, data_source: source } = request else {
            return;
        };
        let resource = init.init(id, ());
        let t = &mut state.dnd.toplevels;
        if t.source.as_ref() == Some(&source) || t.all.iter().any(|d| d.source == source) {
            let invalid = xdg_toplevel_drag_manager_v1::Error::InvalidSource;
            return manager.post_error(invalid, "this data source is used already");
        }
        t.all.push(ToplevelDrag { resource, source, window: None, over: false });
    }
}

impl Dispatch<XdgToplevelDragV1, ()> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        resource: &XdgToplevelDragV1,
        request: xdg_toplevel_drag_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Uwc>,
    ) {
        use xdg_toplevel_drag_v1::{Error, Request};
        let Some(d) = state.dnd.toplevels.all.iter().position(|d| d.resource == *resource) else { return };
        match request {
            Request::Attach { toplevel, x_offset, y_offset } => {
                let shown = |id| state.client_index(id).is_some_and(|i| state.clients[i].mapped);
                if state.dnd.toplevels.all[d].window.is_some_and(|(id, _)| shown(id)) {
                    return resource.post_error(Error::ToplevelAttached, "it has a window already");
                }
                let surface = state.globals.xdg_shell.get_toplevel(&toplevel).map(|t| t.wl_surface().clone());
                let window = surface.and_then(|s| state.client_by_surface(&s)).map(|i| state.clients[i].id);
                state.dnd.toplevels.all[d].window = window.map(|id| (id, (x_offset, y_offset)));
                state.carry_begin();
            }
            Request::Destroy if state.dnd.toplevels.source.as_ref() == Some(&state.dnd.toplevels.all[d].source) => {
                resource.post_error(Error::OngoingDrag, "the drag-and-drop is still going on");
            }
            _ => {}
        }
    }

    fn destroyed(
        state: &mut Uwc,
        _: smithay::reexports::wayland_server::backend::ClientId,
        resource: &XdgToplevelDragV1,
        _: &(),
    ) {
        state.dnd.toplevels.all.retain(|d| d.resource != *resource);
    }
}
