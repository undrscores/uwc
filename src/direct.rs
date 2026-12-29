//! A picture of a program that goes straight to the monitor. When a fullscreen window is all there is to see, the
//! video card can show its buffer itself, and nothing is drawn: the least delay, and all of the card for the game.
//!
//! smithay tries it with every frame; here is what makes that work out: programs are told which kinds of buffers the
//! monitor takes, and on a monitor in HDR mode, for which uwc turns all pictures into other numbers, it finds the ones
//! that need no turning.

use smithay::{
    backend::{allocator::format::FormatSet, drm::DrmNode, renderer::element::Element},
    desktop::utils::send_dmabuf_feedback_surface_tree,
    reexports::{
        wayland_protocols::wp::linux_dmabuf::zv1::server::zwp_linux_dmabuf_feedback_v1::TrancheFlags,
        wayland_server::{protocol::wl_surface::WlSurface, Resource, Weak},
    },
    utils::{Physical, Rectangle, Scale, Size},
    wayland::dmabuf::{DmabufFeedback, DmabufFeedbackBuilder},
};

use crate::{client::Client, render::UwcElement, state::Uwc};

/// On one monitor.
#[derive(Default)]
pub struct Direct {
    /// What it shows is the buffer of a program.
    pub now: bool,
    /// The window that knows which buffers it takes.
    told: Option<Weak<WlSurface>>,
}

/// What programs hear about buffers for a monitor that takes `takes`, when uwc can draw `draws`.
pub fn hint(gpu: DrmNode, draws: &FormatSet, takes: &FormatSet) -> Option<DmabufFeedback> {
    let (device, both) = (gpu.dev_id(), draws.intersection(takes).copied());
    let hint = DmabufFeedbackBuilder::new(device, draws.iter().copied());
    hint.add_preference_tranche(device, Some(TrancheFlags::Scanout), both).build().ok()
}

/// `elements` without what cannot be seen, if all that can be is in the numbers of a monitor in HDR mode already, where
/// white has `white` cd/m²; or else what they were.
pub fn as_they_are(
    mut elements: Vec<UwcElement>,
    white: f64,
    size: Size<i32, Physical>,
    scale: f64,
) -> Result<Vec<UwcElement>, Vec<UwcElement>> {
    let (all, scale) = (Rectangle::from_size(size), Scale::from(scale));
    // (Anything see-through would have to be mixed with what is behind it, and that is done in other numbers.)
    let solid = |e: &UwcElement| {
        let opaque = e.opaque_regions(scale);
        Rectangle::from_size(e.geometry(scale).size).subtract_rects(opaque.iter().copied()).is_empty()
    };
    let is_right = |e: &UwcElement| match e {
        UwcElement::Rounded(e) => e.is_light_with(white),
        // Black is black.
        UwcElement::Solid(e) => e.color().components() == [0.0, 0.0, 0.0, 1.0],
        _ => false,
    };
    let mut last = None;
    for (i, e) in elements.iter().enumerate() {
        let at = e.geometry(scale);
        if !at.overlaps(all) {
            continue;
        }
        if !is_right(e) || !solid(e) {
            break;
        }
        if at.contains_rect(all) {
            last = Some(i);
            break;
        }
    }
    let Some(last) = last else { return Err(elements) };
    elements.truncate(last + 1);
    let as_it_is = |e| match e {
        UwcElement::Rounded(e) => e.into_inner().into(),
        e => e,
    };
    Ok(elements.into_iter().map(as_it_is).collect())
}

impl Uwc {
    /// The fullscreen window of monitor `m` could go straight to it, or not (any more): it is to use buffers for which
    /// that is so, or any that are good to draw with.
    pub fn direct_hint(&mut self, m: usize, could: bool, hint: Option<&DmabufFeedback>) {
        let Some(usual) = &self.buffers.feedback else { return };
        let surface = self.fullscreen_on(m).filter(|_| could).and_then(Client::surface);
        let Some(monitor) = self.monitors.get(m) else { return };
        let tell = |surface: &WlSurface, what: &DmabufFeedback| {
            let output = &monitor.output;
            send_dmabuf_feedback_surface_tree(surface, output, |_, _| Some(output.clone()), |_, _| what);
        };
        let was = monitor.direct.told.as_ref().and_then(|w| w.upgrade().ok());
        if let Some(was) = was.filter(|was| Some(was) != surface.as_ref()) {
            tell(&was, usual);
        }
        // (Every time: it may only now have asked. What it knows already is not told again.)
        if let (Some(surface), Some(hint)) = (&surface, hint) {
            tell(surface, hint);
        }
        self.monitors[m].direct.told = surface.map(|s| s.downgrade());
    }

    /// Whether the frame that was just made for monitor `m` is the buffer of a program.
    pub fn direct_now(&mut self, m: usize, now: bool) {
        let Some(monitor) = self.monitors.get_mut(m) else { return };
        if std::mem::replace(&mut monitor.direct.now, now) != now {
            self.ipc.dirty = true;
        }
    }
}
