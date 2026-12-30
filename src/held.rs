//! What a press holds. While a button, a pen's tip or a finger is down, the surface it went down on goes
//! on getting the events, also outside of its window (selecting text to beyond the edge, dragging a
//! slider). Its client must then be told where that is in the surface's own px, whatever is under the
//! pointer now: `Uwc::under` cannot answer that, as it gives the location in the space of what it finds
//! (canvas px for a canvas window, screen px for the rest).

use smithay::{
    desktop::PopupManager,
    input::pointer::MotionEvent,
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource},
    utils::{Logical, Point, SERIAL_COUNTER},
};

use crate::{layer::Under, state::Uwc};

/// The buttons of the pointer.
#[derive(Default)]
pub struct Buttons {
    /// The ones that are down (as the compositor saw them).
    pub down: Vec<u32>,
    /// What the pressed button holds.
    pub held: Option<Held>,
    /// A mouse bind took the press, so the matching release is swallowed too.
    pub consumed: bool,
}

type P = Point<f64, Logical>;

/// A surface that something went down on.
#[derive(Debug, Clone)]
pub struct Held {
    pub surface: WlSurface,
    /// Its origin at that time, in the space of the location the seat was given. smithay's grabs keep to it.
    pub origin: P,
    /// The monitor it went down on: the window is followed as seen there.
    mon: usize,
    at: At,
}

#[derive(Debug, Clone)]
enum At {
    /// In a window; the surface's origin in the window's px (a subsurface or popup has one of its own).
    Window { id: u32, offset: P },
    /// Fixed to the screen, at this place on its monitor.
    Screen(P),
}

impl Uwc {
    /// Let go of whatever is pressed, dragged or held: a window that is moved, a drag-and-drop (which drops
    /// nothing), a menu (which closes), a finger, a pen. The pointer is on nothing after this.
    pub fn let_go(&mut self) {
        let time = self.start_time.elapsed().as_millis() as u32;
        let serial = SERIAL_COUNTER.next_serial();
        self.end_drag();
        self.drag.from_client = false;
        self.gesture = None;
        self.coast.fling = None;
        self.touch_cancel();
        self.pen_leave(time);
        self.buttons.held = None;
        // The release of what is still down is for nobody.
        self.buttons.consumed |= !self.buttons.down.is_empty();
        let (ptr, kb) = (self.pointer(), self.keyboard());
        let location = ptr.current_location();
        ptr.motion(self, None, &MotionEvent { location, serial, time });
        if let Some(menu) = kb.grab_start_data().and_then(|d| d.focus) {
            use smithay::wayland::seat::WaylandFocus;
            if let Some(root) = menu.wl_surface() {
                // The last one first: a menu goes before the one it came out of.
                let open: Vec<_> = PopupManager::popups_for_surface(&root).map(|(p, _)| p).collect();
                for popup in open.iter().rev() {
                    let _ = PopupManager::dismiss_popup(&root, popup);
                }
            }
        }
        ptr.unset_grab(self, serial, time);
        kb.unset_grab(self);
        ptr.motion(self, None, &MotionEvent { location, serial, time });
        ptr.frame(self);
        self.pointer_look.status = smithay::input::pointer::CursorImageStatus::default_named();
    }

    /// What a press at `pos` (screen px) holds.
    pub fn hold(&self, pos: P) -> Option<Held> {
        let mon = self.mon_at(pos);
        if self.is_locked() {
            let origin = P::from((0.0, 0.0));
            let surface = self.lock_surface_on(mon)?.wl_surface().clone();
            return Some(Held { surface, origin, mon, at: At::Screen(origin) });
        }
        Some(match self.under(pos)? {
            Under::Window { idx, surface, origin, .. } => {
                let c = &self.clients[idx];
                let pl = self.place_on(mon, c, &c.fx);
                let space = if pl.on_canvas { c.canvas } else { pl.origin };
                Held { surface, origin, mon, at: At::Window { id: c.id, offset: origin - space } }
            }
            Under::Layer { surface, origin, .. } => Held { surface, origin, mon, at: At::Screen(origin) },
            Under::Tab { .. } => return None,
        })
    }

    /// The same for a surface its client named: the one the pointer is on or held by, or a window's main surface.
    pub fn hold_surface(&self, surface: &WlSurface) -> Option<Held> {
        let here = self.buttons.held.clone().filter(|h| h.surface == *surface);
        here.or_else(|| self.hold(self.cursor).filter(|h| h.surface == *surface)).or_else(|| {
            let c = self.clients.iter().find(|c| c.surface().as_ref() == Some(surface) && self.visible(c))?;
            let mon = self.mon_of(c);
            let pl = self.place_on(mon, c, &c.fx);
            let space = if pl.on_canvas { c.canvas } else { pl.origin };
            // The window may start inside its surface (a shadow of its own around it).
            let offset = P::default() - c.geo_loc().to_f64();
            Some(Held { surface: surface.clone(), origin: space + offset, mon, at: At::Window { id: c.id, offset } })
        })
    }

    /// The other way around: where `at`, in a held surface's px, is on the screen.
    pub fn held_on_screen(&self, h: &Held, at: P) -> Option<P> {
        let (corner, right) = (self.held_at(h, (0.0, 0.0).into())?, self.held_at(h, (1.0, 0.0).into())?);
        // That is where the screen's corner is on the surface, and how much of it a screen px is.
        let per_px = right.x - corner.x;
        Some(((at.x - corner.x) / per_px, (at.y - corner.y) / per_px).into())
    }

    /// Where `pos` (screen px) is on a held surface, in its px. None when the surface is gone.
    pub fn held_at(&self, h: &Held, pos: P) -> Option<P> {
        if !h.surface.is_alive() || h.mon >= self.monitors.len() {
            return None;
        }
        let p = pos - self.origin_of(h.mon);
        Some(match h.at {
            At::Window { id, offset } => {
                let c = &self.clients[self.client_index(id)?];
                let pl = self.place_on(h.mon, c, &c.fx);
                P::from(((p.x - pl.origin.x) / pl.zoom, (p.y - pl.origin.y) / pl.zoom)) - offset
            }
            At::Screen(origin) => p - origin,
        })
    }
}
