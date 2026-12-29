//! What a press holds. While a button, a pen's tip or a finger is down, the surface it went down on goes
//! on getting the events, also outside of its window (selecting text to beyond the edge, dragging a
//! slider). Its client must then be told where that is in the surface's own px, whatever is under the
//! pointer now: `Uwc::under` cannot answer that, as it gives the location in the space of what it finds
//! (canvas px for a canvas window, screen px for the rest).

use smithay::{
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource},
    utils::{Logical, Point},
};

use crate::{layer::Under, state::Uwc};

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
        })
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
