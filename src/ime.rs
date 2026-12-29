//! zwp-text-input-v3 and zwp-input-method-v2 (IME support: fcitx5 and friends). Text input focus
//! follows the keyboard focus (the compositor relays it in `focus_changed`); while an input
//! method holds the keyboard grab, every key that is no bind of uwc's goes to it first, and it answers
//! through text input (commit, pre-edit). The method's popups (candidate lists) are drawn on top, under
//! the text cursor when the app says where that is, and take the pointer by their own rectangle.

use smithay::{
    backend::renderer::{
        element::{surface::render_elements_from_surface_tree, Kind},
        gles::GlesRenderer,
        utils::with_renderer_surface_state,
    },
    desktop::{layer_map_for_output, WindowSurfaceType},
    utils::{Logical, Point, Rectangle},
    wayland::input_method::{InputMethodHandler, PopupSurface},
};

use crate::{layer::Under, render::UwcElement, state::Uwc};

impl InputMethodHandler for Uwc {
    fn new_popup(&mut self, surface: PopupSurface) {
        self.ime_popups.retain(|p| p.wl_surface() != surface.wl_surface());
        self.ime_popups.push(surface);
        self.damage();
    }

    fn dismiss_popup(&mut self, surface: PopupSurface) {
        self.ime_popups.retain(|p| p.wl_surface() != surface.wl_surface());
        self.damage();
    }

    fn popup_repositioned(&mut self, surface: PopupSurface) {
        self.ime_popups.retain(|p| p.wl_surface() != surface.wl_surface());
        self.ime_popups.push(surface);
        self.damage();
    }

    fn parent_geometry(
        &self,
        parent: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
    ) -> Rectangle<i32, Logical> {
        match self.clients.iter().find(|c| c.surface().as_ref() == Some(parent)).map(|c| (self.mon_of(c), c)) {
            Some((m, c)) => {
                let pl = self.place_on(m, c, &crate::client::Fx::REST);
                let size = c.size();
                let o = self.origin_of(m);
                Rectangle::new(
                    Point::<i32, Logical>::from(((o.x + pl.origin.x) as i32, (o.y + pl.origin.y) as i32)),
                    size,
                )
            }
            None => {
                let (w, h) = self.screen_size();
                Rectangle::from_size((w as i32, h as i32).into())
            }
        }
    }
}

impl Uwc {
    /// Where a popup goes, global px: under the text cursor the app reported (over it when there is no room
    /// below), else under the window, and always on the screen. Worked out anew each time, so it follows the view.
    fn ime_popup_rect(&self, popup: &PopupSurface) -> Option<Rectangle<f64, Logical>> {
        let size = with_renderer_surface_state(popup.wl_surface(), |s| s.surface_size()).flatten()?.to_f64();
        let parent = popup.get_parent()?;
        let mut cursor = popup.text_input_rectangle().to_f64();
        // The cursor rectangle in screen px of monitor `m`.
        let (m, at, zoom) = match self.client_by_surface(&parent.surface) {
            Some(i) => {
                let c = &self.clients[i];
                let m = self.mon_of(c);
                let pl = self.place_on(m, c, &crate::client::Fx::REST);
                let geo = c.geo_loc().to_f64();
                // (A text cursor of no width is one all the same: GTK has those.)
                if cursor.size.h <= 0.0 {
                    // It did not say: the bottom edge of the window.
                    cursor = Rectangle::new((geo.x, geo.y + c.size().h as f64).into(), (1.0, 0.0).into());
                }
                (m, pl.origin + (cursor.loc - geo).upscale(pl.zoom), pl.zoom)
            }
            // A launcher or another layer surface.
            None => {
                let m = self.cur;
                let map = layer_map_for_output(&self.monitors.get(m)?.output);
                let layer = map.layer_for_surface(&parent.surface, WindowSurfaceType::ALL)?;
                (m, map.layer_geometry(layer)?.loc.to_f64() + cursor.loc, 1.0)
            }
        };
        let (sw, sh) = self.screen_size_of(m);
        let below = at.y + cursor.size.h * zoom;
        let y = if below + size.h <= sh { below } else { at.y - size.h };
        let at: Point<f64, Logical> =
            (at.x.clamp(0.0, (sw - size.w).max(0.0)), y.clamp(0.0, (sh - size.h).max(0.0))).into();
        Some(Rectangle::new(at + self.origin_of(m), size))
    }

    /// The IME popups as render elements, on top of everything (global px on monitor `m`).
    pub fn ime_popup_elements(&self, renderer: &mut GlesRenderer, m: usize, scale: f64) -> Vec<UwcElement> {
        let o = self.origin_of(m);
        self.ime_popups
            .iter()
            .filter(|p| p.alive())
            .filter_map(|p| Some((p, self.ime_popup_rect(p)?.loc - o)))
            .flat_map(|(p, at)| {
                render_elements_from_surface_tree::<_, UwcElement>(
                    renderer,
                    p.wl_surface(),
                    Point::<f64, smithay::utils::Physical>::from((at.x * scale, at.y * scale)).to_i32_round(),
                    smithay::utils::Scale::from(scale),
                    1.0,
                    Kind::Unspecified,
                )
            })
            .collect()
    }

    /// The IME popup under a global point, if any (they take the pointer by their rectangle).
    pub fn ime_popup_under(&self, p: Point<f64, Logical>) -> Option<Under> {
        self.ime_popups.iter().rev().filter(|popup| popup.alive()).find_map(|popup| {
            let r = self.ime_popup_rect(popup).filter(|r| r.contains(p))?;
            let surface = popup.wl_surface().clone();
            let root = surface.clone();
            Some(Under::Layer { root, surface, origin: r.loc, interactive: false, background: false })
        })
    }
}
