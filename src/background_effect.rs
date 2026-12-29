//! ext-background-effect-v1: a surface (a bar, through wlr-layer-shell) asks for the background
//! behind it to be blurred (the `blur` capability). The radius is uwc's own `blur-radius` option;
//! the client only says which part of its surface (`set_blur_region`; null or empty = no blur).
//! uwc blurs just that region under the surface, the same way as a blurred window (blur.rs), so a bar can
//! be translucent with a real backdrop, also when it is a few rounded islands with nothing between them.
//!
//! The region is part of the surface's double-buffered state: it applies with the next commit, together
//! with the buffer it was made for.

use smithay::{
    reexports::wayland_server::{
        protocol::wl_surface::WlSurface, Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
    },
    utils::{Logical, Rectangle, Size},
    wayland::compositor::{get_region_attributes, with_states, Cacheable, RectangleKind},
};
use wayland_protocols::ext::background_effect::v1::server::{
    ext_background_effect_manager_v1::{self, Capability, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::{self, ExtBackgroundEffectSurfaceV1},
};

use crate::state::Uwc;

type Rect = Rectangle<i32, Logical>;

/// A surface that has, or had, an effect object. Kept until the surface is gone: after the object's
/// destruction the region stays until the next commit, and a new object may follow.
pub struct BgEffect {
    /// For blur.rs's per-surface textures.
    pub key: u32,
    has_object: bool,
}

/// The part of a surface to blur behind: rects that do not overlap, surface-local. Empty = no blur.
#[derive(Debug, Clone, Default, PartialEq)]
struct BlurRegion(Vec<Rect>);

impl Cacheable for BlurRegion {
    fn commit(&mut self, _: &DisplayHandle) -> Self {
        self.clone()
    }

    fn merge_into(self, into: &mut Self, _: &DisplayHandle) {
        *into = self;
    }
}

/// Coordinates stay within this, so sums cannot overflow (clients say "everything" with i32::MAX).
const FAR: i32 = 1 << 24;
/// A region of more pieces than this is blurred as its bounding box: working it out would take too long.
const MAX_RECTS: usize = 2048;

fn bounded(r: Rect) -> Option<Rect> {
    let c = |v: i64| v.clamp(-FAR as i64, FAR as i64) as i32;
    let (x0, y0) = (c(r.loc.x as i64), c(r.loc.y as i64));
    let (x1, y1) = (c(r.loc.x as i64 + r.size.w as i64), c(r.loc.y as i64 + r.size.h as i64));
    (x1 > x0 && y1 > y0).then(|| Rectangle::new((x0, y0).into(), (x1 - x0, y1 - y0).into()))
}

/// What a wl_region's adds and subtracts come to, in their order, as rects that do not overlap.
fn resolve(ops: &[(RectangleKind, Rect)]) -> Vec<Rect> {
    let ops = ops.iter().filter_map(|(k, r)| Some((k, bounded(*r)?)));
    if ops.clone().count() > MAX_RECTS {
        return ops
            .filter(|(k, _)| matches!(k, RectangleKind::Add))
            .map(|(_, r)| r)
            .reduce(Rect::merge)
            .into_iter()
            .collect();
    }
    let mut out: Vec<Rect> = Vec::new();
    for (kind, r) in ops {
        match kind {
            RectangleKind::Add => {
                let new = r.subtract_rects(out.iter().copied());
                out.extend(new);
            }
            RectangleKind::Subtract => out = Rect::subtract_rects_many_in_place(out, [r]),
        }
    }
    out
}

/// The effect object's user data: which surface it belongs to.
pub struct BgEffectSurfaceData {
    pub surface: WlSurface,
}

impl Uwc {
    /// The `ext_background_effect_manager_v1` global, hidden from sandboxed clients like the
    /// layer shell (only they have surfaces that could ask).
    pub fn bg_effect_new(dh: &DisplayHandle) {
        dh.create_global::<Uwc, ExtBackgroundEffectManagerV1, ()>(1, ());
    }

    /// The blur `surface` (of this size) asked for behind it: the key of its textures, and the rects to
    /// blur, which do not overlap and are inside the surface. None when there is nothing to blur.
    pub fn bg_effect_of(&self, surface: &WlSurface, size: Size<i32, Logical>) -> Option<(u32, Vec<Rect>)> {
        let key = self.bg_effect.get(surface)?.key;
        let all = Rectangle::from_size(size);
        let rects: Vec<Rect> = with_states(surface, |s| {
            let mut state = s.cached_state.get::<BlurRegion>();
            state.current().0.iter().filter_map(|r| r.intersection(all)).filter(|r| !r.is_empty()).collect()
        });
        (!rects.is_empty()).then_some((key, rects))
    }
}

/// Takes effect with the surface's next commit.
fn set_region(surface: &WlSurface, region: BlurRegion) {
    with_states(surface, |s| *s.cached_state.get::<BlurRegion>().pending() = region);
}

impl GlobalDispatch<ExtBackgroundEffectManagerV1, ()> for Uwc {
    fn can_view(client: Client, _: &()) -> bool {
        !crate::sandbox::is_sandboxed(&client)
    }

    fn bind(
        _: &mut Uwc,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ExtBackgroundEffectManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Uwc>,
    ) {
        let mgr = init.init(resource, ());
        mgr.capabilities(Capability::Blur);
    }
}

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        manager: &ExtBackgroundEffectManagerV1,
        request: ext_background_effect_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Uwc>,
    ) {
        match request {
            ext_background_effect_manager_v1::Request::Destroy => {}
            ext_background_effect_manager_v1::Request::GetBackgroundEffect { id, surface } => {
                if state.bg_effect.get(&surface).is_some_and(|b| b.has_object) {
                    manager.post_error(
                        ext_background_effect_manager_v1::Error::BackgroundEffectExists,
                        "the surface already has a background effect",
                    );
                    return;
                }
                let next = &mut state.next_blur_key;
                let new = || BgEffect { key: std::mem::replace(next, *next + 1), has_object: true };
                state.bg_effect.entry(surface.clone()).or_insert_with(new).has_object = true;
                init.init(id, BgEffectSurfaceData { surface });
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtBackgroundEffectSurfaceV1, BgEffectSurfaceData> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        object: &ExtBackgroundEffectSurfaceV1,
        request: ext_background_effect_surface_v1::Request,
        data: &BgEffectSurfaceData,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Uwc>,
    ) {
        match request {
            // Without the object the surface has no region, from its next commit.
            ext_background_effect_surface_v1::Request::Destroy => {
                if let Some(b) = state.bg_effect.get_mut(&data.surface) {
                    b.has_object = false;
                    set_region(&data.surface, BlurRegion::default());
                }
            }
            ext_background_effect_surface_v1::Request::SetBlurRegion { region } => {
                if !data.surface.is_alive() {
                    object.post_error(
                        ext_background_effect_surface_v1::Error::SurfaceDestroyed,
                        "the surface was destroyed",
                    );
                    return;
                }
                let rects = region.map(|r| resolve(&get_region_attributes(&r).rects)).unwrap_or_default();
                set_region(&data.surface, BlurRegion(rects));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use RectangleKind::{Add, Subtract};

    fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    fn covers(rects: &[Rect], x: i32, y: i32) -> usize {
        rects.iter().filter(|r| r.contains((x, y))).count()
    }

    #[test]
    fn a_region_is_what_its_adds_and_subtracts_come_to() {
        // A frame, with a piece put back into its hole; each pixel once.
        let got = resolve(&[
            (Add, r(0, 0, 60, 40)),
            (Add, r(30, 0, 70, 40)),
            (Subtract, r(10, 10, 80, 20)),
            (Add, r(40, 15, 5, 5)),
        ]);
        for y in -1..=40 {
            for x in -1..=100 {
                let inside = (0..100).contains(&x) && (0..40).contains(&y);
                let hole = (10..90).contains(&x) && (10..30).contains(&y);
                let back = (40..45).contains(&x) && (15..20).contains(&y);
                assert_eq!(covers(&got, x, y), (inside && (!hole || back)) as usize, "at {x},{y}");
            }
        }
        // The order matters: what is subtracted first takes nothing away.
        assert_eq!(resolve(&[(Subtract, r(0, 0, 9, 9)), (Add, r(0, 0, 9, 9))]), [r(0, 0, 9, 9)]);
        assert!(resolve(&[(Add, r(0, 0, 9, 9)), (Subtract, r(-1, -1, 20, 20))]).is_empty());
    }

    #[test]
    fn regions_of_any_size_are_survived() {
        // "Everything", from anywhere, and nothing at all.
        let all = resolve(&[(Add, r(i32::MIN, 5, i32::MAX, i32::MAX)), (Add, r(-9, 5, i32::MAX, i32::MAX))]);
        assert_eq!((covers(&all, 100_000, 100_000), covers(&all, 0, 4)), (1, 0));
        assert!(resolve(&[(Add, r(5, 5, 0, 10))]).is_empty());
        // Too many pieces: their bounding box.
        let many: Vec<_> = (0..MAX_RECTS as i32 + 1).map(|i| (Add, r(2 * i, i % 7, 1, 1))).collect();
        assert_eq!(resolve(&many), [r(0, 0, 2 * MAX_RECTS as i32 + 1, 7)]);
    }
}
