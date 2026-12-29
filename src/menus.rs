//! Menus and other popups of windows and bars: drawn above who they belong to, with a look of their own (`menu-opacity`,
//! `menu-blur-radius`, `menu-corner-radius`). (The menus of X11 programs are windows of theirs that say nothing about
//! who they belong to: xwayland.rs.)

use smithay::{
    backend::renderer::{
        element::{
            surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
            utils::RescaleRenderElement,
            Kind,
        },
        gles::GlesRenderer,
        utils::with_renderer_surface_state,
    },
    desktop::{layer_map_for_output, PopupManager},
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Physical, Point, Rectangle, Scale, Size},
    wayland::compositor::with_states,
};

use crate::{
    blur::{BlurElement, BlurParams},
    deco::{RoundedElement, Shaders},
    render::UwcElement,
    rules::Deco,
    state::Uwc,
};

/// Of the textures for the blur behind a menu.
struct MenuKey(u32);

/// Where the surface that menus belong to is drawn: its top left corner on the output, how many physical px a px of the
/// output's is, and how much larger than that the view shows it.
#[derive(Clone, Copy)]
pub struct Owner {
    /// The monitor it is drawn on.
    pub mon: usize,
    pub at: Point<i32, Physical>,
    pub scale: f64,
    pub zoom: f64,
    /// Where in the surface the window proper starts.
    pub inset: Point<i32, Logical>,
    /// Its opacity, and how far it has faded in (1 = all there).
    pub alpha: f32,
    pub fade: f64,
}

impl Uwc {
    pub fn menu_opened(&mut self, surface: &WlSurface) {
        with_states(surface, |s| s.data_map.insert_if_missing(|| MenuKey(self.blur.next_key)));
        self.blur.next_key += 1;
    }

    /// The menus of `surface`, topmost first, each with what is blurred behind it.
    pub fn menu_elements(
        &self,
        renderer: &mut GlesRenderer,
        shaders: Option<&Shaders>,
        surface: &WlSurface,
        o: Owner,
        deco: &Deco,
    ) -> Vec<UwcElement> {
        let mut out = Vec::new();
        let k = o.scale * o.zoom;
        let alpha = o.alpha * deco.menu_opacity as f32;
        for (popup, offset) in PopupManager::popups_for_surface(surface) {
            let whole = with_renderer_surface_state(popup.wl_surface(), |s| s.surface_size()).flatten();
            // (A program need not say what part of the surface is the menu.)
            let geo = Some(popup.geometry()).filter(|g| !g.is_empty());
            let geo = geo.unwrap_or_else(|| Rectangle::from_size(whole.unwrap_or_default()));
            let rel = o.inset + offset - geo.loc;
            let at = o.at + rel.to_f64().to_physical(o.scale).to_i32_round();
            let els = render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
                renderer,
                popup.wl_surface(),
                at,
                Scale::from(o.scale),
                alpha,
                Kind::Unspecified,
            );
            let at = o.at.to_f64() + (at - o.at).to_f64().upscale(o.zoom);
            let content: Rectangle<f64, Physical> = Rectangle::new(
                at + geo.loc.to_f64().to_physical(k),
                Size::from((geo.size.w as f64 * k, geo.size.h as f64 * k)),
            );
            let corner = deco.menu_corner_radius * k;
            // One that draws its own shadow has its own corners too, and all of that is to be seen.
            let clip = if whole == Some(geo.size) { corner } else { 0.0 };
            let colors = self.colors_on(renderer, o.mon, popup.wl_surface());
            out.extend(els.into_iter().map(|e| {
                let e = RescaleRenderElement::from_element(e, o.at, o.zoom);
                RoundedElement::wrap(e, shaders, &colors, content, clip, Scale::from(o.scale))
            }));
            let key = with_states(popup.wl_surface(), |s| s.data_map.get::<MenuKey>().map(|k| k.0));
            let all = shaders.filter(|s| deco.menu_blur_radius > 0.0 && o.fade > 0.0 && s.blur.is_some()).zip(key);
            out.extend(match all {
                Some((s, key)) => {
                    let p = BlurParams::from_deco(deco, deco.menu_blur_radius * k, corner, o.fade as f32);
                    Some(BlurElement::new(&self.blur.cache, s, key, content.to_i32_round(), p).into())
                }
                None => self.surface_blur(shaders, popup.wl_surface(), at, k, deco, o.fade as f32),
            });
        }
        out
    }

    /// The texture keys of the menus that are blurred whole (see `blur_keys`).
    pub fn menu_blur_keys(&self) -> Vec<u32> {
        let mut of: Vec<WlSurface> = Vec::new();
        let shown = self.clients.iter().filter(|c| self.visible(c) && self.deco_for(c).menu_blur_radius > 0.0);
        of.extend(shown.filter_map(super::client::Client::surface));
        for m in &self.monitors {
            let map = layer_map_for_output(&m.output);
            let bars = map.layers().filter(|l| self.deco_for_layer(l).menu_blur_radius > 0.0);
            of.extend(bars.map(|l| l.wl_surface().clone()));
        }
        let key = |s: &WlSurface| with_states(s, |s| s.data_map.get::<MenuKey>().map(|k| k.0));
        of.iter().flat_map(|s| PopupManager::popups_for_surface(s).filter_map(|(p, _)| key(p.wl_surface()))).collect()
    }
}
