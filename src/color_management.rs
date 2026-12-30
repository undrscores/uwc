//! wp-color-management-v1: programs say what the numbers in their pictures mean (HDR10 for films and games, the wide
//! gamut of a photo program), and hear what the monitor their window is on can show. color.rs does the sums, icc.rs those
//! of ICC profiles. (Programs hear about a monitor with a profile in primaries and a curve too: all of them know those.)

use smithay::{
    output::Output,
    reexports::{
        wayland_protocols::wp::color_management::v1::server::{
            wp_color_management_output_v1::{self as on_output, WpColorManagementOutputV1},
            wp_color_management_surface_feedback_v1::{self as feedback, WpColorManagementSurfaceFeedbackV1},
            wp_color_management_surface_v1::{self as on_surface, WpColorManagementSurfaceV1},
            wp_color_manager_v1::{
                self as manager, Feature, Primaries as Named, RenderIntent, TransferFunction, WpColorManagerV1,
            },
            wp_image_description_creator_icc_v1::{self as icc, WpImageDescriptionCreatorIccV1},
            wp_image_description_creator_params_v1::{self as creator, WpImageDescriptionCreatorParamsV1},
            wp_image_description_info_v1::WpImageDescriptionInfoV1,
            wp_image_description_reference_v1::{self as reference, WpImageDescriptionReferenceV1},
            wp_image_description_v1::{self as image, Cause, WpImageDescriptionV1},
        },
        wayland_server::{
            backend::ClientId, protocol::wl_surface::WlSurface, Client, DataInit, Dispatch, DisplayHandle,
            GlobalDispatch, New, Resource, WEnum, Weak,
        },
    },
    wayland::compositor::{
        get_parent, with_states, with_surface_tree_downward, Cacheable, SurfaceData, TraversalAction,
    },
};
use std::{
    fs::File,
    os::{fd::OwnedFd, unix::fs::FileExt},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

use crate::{
    color::{Curve, Description, Primaries},
    state::Uwc,
};

const PRIMARIES: [(Named, Primaries); 9] = [
    (Named::Srgb, Primaries::SRGB),
    (Named::PalM, Primaries::PAL_M),
    (Named::Pal, Primaries::PAL),
    (Named::Ntsc, Primaries::NTSC),
    (Named::GenericFilm, Primaries::FILM),
    (Named::Bt2020, Primaries::BT2020),
    (Named::DciP3, Primaries::DCI_P3),
    (Named::DisplayP3, Primaries::DISPLAY_P3),
    (Named::AdobeRgb, Primaries::ADOBE_RGB),
];

/// The curves with a name, and from which version of the protocol to which.
const CURVES: [(TransferFunction, Curve, u32, u32); 9] = [
    (TransferFunction::Bt1886, Curve::Power(2.4), 1, 3),
    (TransferFunction::Gamma22, Curve::Power(2.2), 1, 3),
    (TransferFunction::Gamma28, Curve::Power(2.8), 1, 3),
    (TransferFunction::ExtLinear, Curve::Power(1.0), 1, 3),
    (TransferFunction::Srgb, Curve::Srgb, 1, 1),
    (TransferFunction::ExtSrgb, Curve::Srgb, 1, 1),
    (TransferFunction::St2084Pq, Curve::Pq, 1, 3),
    (TransferFunction::Hlg, Curve::Hlg, 1, 3),
    (TransferFunction::CompoundPower24, Curve::Srgb, 2, 3),
];

/// What a surface says about its picture, from its next commit on.
#[derive(Clone, Default)]
struct Says(Option<Description>);

impl Cacheable for Says {
    fn commit(&mut self, _: &DisplayHandle) -> Self {
        self.clone()
    }
    fn merge_into(self, into: &mut Self, _: &DisplayHandle) {
        *into = self;
    }
}

/// In a surface's data: it has a `wp_color_management_surface_v1`, and may not have two.
struct Managed(AtomicBool);

/// The parts of `surface` that have something to say about their picture.
pub fn described(surface: &WlSurface, mut each: impl FnMut(&WlSurface, &SurfaceData, Description)) {
    with_surface_tree_downward(
        surface,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |s, states, _| {
            let says = states.cached_state.get::<Says>().current().0.clone();
            if let Some(description) = says {
                each(s, states, description);
            }
        },
        |_, _, _| true,
    );
}

/// An image description a client has a hold of. `None`: it failed.
pub struct Image {
    what: Option<Description>,
    /// Whether the client may ask what is in it: only of those it did not make itself.
    open: bool,
}

/// What a client has said so far about a description it is making.
#[derive(Default)]
pub struct Making {
    primaries: Option<Primaries>,
    curve: Option<Curve>,
    /// The defaults that come with the curve's name.
    light: Option<(f64, f64, f64)>,
    given_light: Option<(f64, f64, f64)>,
    target: Option<Primaries>,
    target_light: Option<(f64, f64)>,
    max_cll: Option<u32>,
    max_fall: Option<u32>,
}

struct Feedback {
    resource: WpColorManagementSurfaceFeedbackV1,
    surface: Weak<WlSurface>,
    /// What the client was last told of.
    told: Description,
}

struct OnOutput {
    resource: WpColorManagementOutputV1,
    output: String,
    told: Description,
}

#[derive(Default)]
pub struct ColorManagement {
    feedback: Vec<Feedback>,
    outputs: Vec<OnOutput>,
    /// How many surfaces can have a description.
    managed: usize,
    /// Those uwc made itself, by number: two of the same are to have the same.
    known: Vec<(Description, u64)>,
    last: u64,
}

impl ColorManagement {
    /// Whether there may be surfaces with a description at all.
    pub fn in_use(&self) -> bool {
        self.managed > 0
    }

    fn number(&mut self, what: &Description) -> u64 {
        if let Some((_, number)) = self.known.iter().find(|(d, _)| d == what) {
            return *number;
        }
        self.last += 1;
        self.known.push((what.clone(), self.last));
        self.last
    }
}

impl Uwc {
    pub fn color_management_new(dh: &DisplayHandle) {
        dh.create_global::<Uwc, WpColorManagerV1, ()>(3, ());
    }

    /// What a monitor shows best.
    fn description_of(&self, m: usize) -> Description {
        let Some(m) = self.monitors.get(m) else { return Description::ORDINARY };
        let profile = || m.icc.on.as_ref().map(crate::icc::Screen::description);
        m.hdr.on.map(|light| light.description()).or_else(profile).unwrap_or(Description::ORDINARY)
    }

    /// The same for the monitor `surface` is on.
    fn preferred(&self, surface: &WlSurface) -> Description {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        let on = |output: &Output| {
            let layers = smithay::desktop::layer_map_for_output(output);
            let is = layers.layers().any(|l| *l.wl_surface() == root);
            is
        };
        let window = self.client_by_surface(&root).map(|i| self.steady_mon_of(&self.clients[i]));
        let m = window.or_else(|| self.monitors.iter().position(|m| on(&m.output)));
        self.description_of(m.unwrap_or(self.cur))
    }

    /// Windows went to another monitor, or a monitor went into HDR mode: tell who wants to know.
    pub fn color_refresh(&mut self) {
        let changed = |told: &mut Description, now: Description| {
            let new = *told != now;
            *told = now;
            new
        };
        let mut feedback = std::mem::take(&mut self.color.feedback);
        for f in &mut feedback {
            let Ok(surface) = f.surface.upgrade() else { continue };
            if changed(&mut f.told, self.preferred(&surface)) {
                let number = self.color.number(&f.told);
                match f.resource.version() {
                    1 => f.resource.preferred_changed(number as u32),
                    _ => f.resource.preferred_changed2((number >> 32) as u32, number as u32),
                }
            }
        }
        self.color.feedback = feedback;
        let mut outputs = std::mem::take(&mut self.color.outputs);
        for o in &mut outputs {
            let Some(m) = self.monitors.iter().position(|m| m.output.name() == o.output) else { continue };
            if changed(&mut o.told, self.description_of(m)) {
                o.resource.image_description_changed();
                if let Some(client) = o.resource.client() {
                    self.monitors[m].output.client_outputs(&client).filter(|o| o.version() >= 2).for_each(|o| o.done());
                }
            }
        }
        self.color.outputs = outputs;
    }

    /// Give the client `what`. One of uwc's own has the number of the others that are the same.
    fn image(&mut self, init: &mut DataInit<'_, Uwc>, id: New<WpImageDescriptionV1>, what: Description, open: bool) {
        let number = if open {
            self.color.number(&what)
        } else {
            self.color.last += 1;
            self.color.last
        };
        let resource = init.init(id, Image { what: Some(what), open });
        match resource.version() {
            1 => resource.ready(number as u32),
            _ => resource.ready2((number >> 32) as u32, number as u32),
        }
    }
}

fn no_image(init: &mut DataInit<'_, Uwc>, id: New<WpImageDescriptionV1>, why: Cause, what: &str) {
    init.init(id, Image { what: None, open: false }).failed(why, what.into());
}

/// The points of `p` as the protocol has them.
fn points(p: Primaries) -> [i32; 8] {
    std::array::from_fn(|i| (p.0[i / 2][i % 2] * 1e6).round() as i32)
}

fn from_points(p: [i32; 8]) -> Primaries {
    Primaries(std::array::from_fn(|i| [f64::from(p[2 * i]) / 1e6, f64::from(p[2 * i + 1]) / 1e6]))
}

fn tell(d: &Description, info: &WpImageDescriptionInfoV1) {
    let [rx, ry, gx, gy, bx, by, wx, wy] = points(d.primaries);
    info.primaries(rx, ry, gx, gy, bx, by, wx, wy);
    if let Some((name, _)) = PRIMARIES.iter().find(|(_, p)| *p == d.primaries) {
        info.primaries_named(*name);
    }
    if let Curve::Power(p) = d.curve {
        info.tf_power((p * 10000.0).round() as u32);
    }
    if let Some((name, ..)) = CURVES.iter().find(|(_, c, ..)| *c == d.curve) {
        info.tf_named(*name);
    }
    let least = |l: f64| (l * 10000.0).round() as u32;
    let most = |l: f64| l.round() as u32;
    info.luminances(least(d.min), most(d.max), most(d.white));
    let [rx, ry, gx, gy, bx, by, wx, wy] = points(d.target.unwrap_or(d.primaries));
    info.target_primaries(rx, ry, gx, gy, bx, by, wx, wy);
    let (min, max) = d.target_light.unwrap_or((d.min, d.max));
    info.target_luminance(least(min), most(max));
    if let Some(l) = d.max_cll {
        info.target_max_cll(l);
    }
    if let Some(l) = d.max_fall {
        info.target_max_fall(l);
    }
}

impl GlobalDispatch<WpColorManagerV1, ()> for Uwc {
    fn bind(
        _: &mut Uwc,
        _: &DisplayHandle,
        _: &Client,
        resource: New<WpColorManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Uwc>,
    ) {
        let m = init.init(resource, ());
        m.supported_intent(RenderIntent::Perceptual);
        let mut features = vec![
            Feature::IccV2V4,
            Feature::Parametric,
            Feature::SetPrimaries,
            Feature::SetTfPower,
            Feature::SetLuminances,
            Feature::SetMasteringDisplayPrimaries,
            Feature::ExtendedTargetVolume,
            Feature::WindowsScrgb,
        ];
        if m.version() >= 3 {
            features.push(Feature::WindowsBt2100);
        }
        features.into_iter().for_each(|f| m.supported_feature(f));
        for (name, _, from, to) in CURVES {
            if (from..=to).contains(&m.version()) {
                m.supported_tf_named(name);
            }
        }
        PRIMARIES.iter().for_each(|(name, _)| m.supported_primaries_named(*name));
        m.done();
    }
}

impl Dispatch<WpColorManagerV1, ()> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        resource: &WpColorManagerV1,
        request: manager::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Uwc>,
    ) {
        use manager::Request;
        match request {
            Request::GetOutput { id, output } => {
                let output = Output::from_resource(&output).map(|o| o.name()).unwrap_or_default();
                let resource = init.init(id, output.clone());
                let m = state.monitors.iter().position(|m| m.output.name() == output);
                let told = m.map_or(Description::ORDINARY, |m| state.description_of(m));
                state.color.outputs.push(OnOutput { resource, output, told });
            }
            Request::GetSurface { id, surface } => {
                let taken = with_states(&surface, |s| {
                    s.data_map.get_or_insert_threadsafe(|| Managed(false.into())).0.swap(true, Ordering::Relaxed)
                });
                init.init(id, surface.downgrade());
                state.color.managed += 1;
                if taken {
                    resource.post_error(manager::Error::SurfaceExists, "the surface has color management already");
                }
            }
            Request::GetSurfaceFeedback { id, surface } => {
                let resource = init.init(id, surface.downgrade());
                let told = state.preferred(&surface);
                state.color.feedback.push(Feedback { resource, surface: surface.downgrade(), told });
            }
            Request::CreateIccCreator { obj } => {
                init.init(obj, Mutex::default());
            }
            Request::CreateParametricCreator { obj } => {
                init.init(obj, Mutex::default());
            }
            // What white is in these nobody knows; ITU-R BT.2408 is the best guess. Nor what is in them.
            Request::CreateWindowsScrgb { image_description } => {
                let scrgb = Description {
                    white: 203.0,
                    target_light: Some((0.0, 10000.0)),
                    ..Description::new(Primaries::SRGB, Curve::Power(1.0))
                };
                state.image(init, image_description, scrgb, false);
            }
            Request::CreateWindowsBt2100 { image_description } => {
                state.image(init, image_description, Description::new(Primaries::BT2020, Curve::Pq), false);
            }
            Request::GetImageDescription { image_description, .. } => {
                // No other protocol uwc speaks makes references.
                no_image(init, image_description, Cause::Unsupported, "unknown reference");
            }
            _ => {}
        }
    }
}

impl Dispatch<WpImageDescriptionReferenceV1, ()> for Uwc {
    fn request(
        _: &mut Uwc,
        _: &Client,
        _: &WpImageDescriptionReferenceV1,
        _: reference::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Uwc>,
    ) {
    }
}

/// The profile a client has handed over for a description, or why it could not be read.
type Profile = Mutex<Option<Result<Vec<u8>, String>>>;

/// The ICC profile in a file of a client; the outer error is one against the protocol.
fn profile_in(file: OwnedFd, offset: u32, length: u32) -> Result<Result<Vec<u8>, String>, (icc::Error, &'static str)> {
    let (file, length) = (File::from(file), length as usize);
    if length == 0 || length > crate::icc::MOST {
        return Err((icc::Error::BadSize, "a profile is 1 byte to 32 MB"));
    }
    // (Nothing that could have uwc wait for the client, as a pipe would.)
    let size = file.metadata().ok().filter(std::fs::Metadata::is_file).map(|m| m.len());
    let size = size.ok_or((icc::Error::BadFd, "the profile has to be in a file"))?;
    if u64::from(offset) + length as u64 > size {
        return Err((icc::Error::OutOfFile, "the profile goes on after the end of the file"));
    }
    let mut data = vec![0; length];
    match file.read_exact_at(&mut data, offset.into()) {
        Ok(()) => Ok(Ok(data)),
        // (What the kernel says of one that was opened for writing only.)
        Err(e) if e.raw_os_error() == Some(9) => Err((icc::Error::BadFd, "the file cannot be read")),
        Err(e) => Ok(Err(e.to_string())),
    }
}

impl Dispatch<WpImageDescriptionCreatorIccV1, Profile> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        resource: &WpImageDescriptionCreatorIccV1,
        request: icc::Request,
        profile: &Profile,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Uwc>,
    ) {
        let mut profile = profile.lock().unwrap();
        match request {
            icc::Request::SetIccFile { icc_profile, offset, length } => {
                if profile.is_some() {
                    resource.post_error(icc::Error::AlreadySet, "the profile was given already");
                    return;
                }
                match profile_in(icc_profile, offset, length) {
                    Ok(data) => *profile = Some(data),
                    Err((error, why)) => resource.post_error(error, why),
                }
            }
            icc::Request::Create { image_description } => match profile.take() {
                None => {
                    no_image(init, image_description, Cause::Unsupported, "no profile");
                    resource.post_error(icc::Error::IncompleteSet, "it takes an ICC profile");
                }
                Some(Err(e)) => no_image(init, image_description, Cause::OperatingSystem, &e),
                Some(Ok(data)) => match crate::icc::of_picture(&data) {
                    Ok(what) => state.image(init, image_description, what, false),
                    Err(e) => no_image(init, image_description, Cause::Unsupported, &e),
                },
            },
            _ => {}
        }
    }
}

impl Dispatch<WpColorManagementOutputV1, String> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        _: &WpColorManagementOutputV1,
        request: on_output::Request,
        output: &String,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Uwc>,
    ) {
        if let on_output::Request::GetImageDescription { image_description } = request {
            match state.monitors.iter().position(|m| m.output.name() == *output) {
                Some(m) => state.image(init, image_description, state.description_of(m), true),
                None => no_image(init, image_description, Cause::NoOutput, "the output is gone"),
            }
        }
    }

    fn destroyed(state: &mut Uwc, _: ClientId, resource: &WpColorManagementOutputV1, _: &String) {
        state.color.outputs.retain(|o| o.resource != *resource);
    }
}

impl Dispatch<WpColorManagementSurfaceV1, Weak<WlSurface>> for Uwc {
    fn request(
        _: &mut Uwc,
        _: &Client,
        resource: &WpColorManagementSurfaceV1,
        request: on_surface::Request,
        surface: &Weak<WlSurface>,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Uwc>,
    ) {
        use on_surface::{Error, Request};
        let Ok(surface) = surface.upgrade() else {
            if !matches!(request, Request::Destroy) {
                resource.post_error(Error::Inert, "the surface is gone");
            }
            return;
        };
        let says = |what| with_states(&surface, |s| s.cached_state.get::<Says>().pending().0 = what);
        match request {
            Request::SetImageDescription { image_description, render_intent } => {
                let Some(what) = image_description.data::<Image>().and_then(|i| i.what.clone()) else {
                    resource.post_error(Error::ImageDescription, "the image description is not ready");
                    return;
                };
                if render_intent != WEnum::Value(RenderIntent::Perceptual) {
                    resource.post_error(Error::RenderIntent, "that rendering intent was not offered");
                    return;
                }
                says(Some(what));
            }
            Request::UnsetImageDescription => says(None),
            Request::Destroy => {
                says(None);
                with_states(&surface, |s| {
                    if let Some(m) = s.data_map.get::<Managed>() {
                        m.0.store(false, Ordering::Relaxed);
                    }
                });
            }
            _ => {}
        }
    }

    fn destroyed(state: &mut Uwc, _: ClientId, _: &WpColorManagementSurfaceV1, _: &Weak<WlSurface>) {
        state.color.managed -= 1;
    }
}

impl Dispatch<WpColorManagementSurfaceFeedbackV1, Weak<WlSurface>> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        resource: &WpColorManagementSurfaceFeedbackV1,
        request: feedback::Request,
        surface: &Weak<WlSurface>,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Uwc>,
    ) {
        let (feedback::Request::GetPreferred { image_description }
        | feedback::Request::GetPreferredParametric { image_description }) = request
        else {
            return;
        };
        match surface.upgrade() {
            Ok(surface) => state.image(init, image_description, state.preferred(&surface), true),
            Err(_) => {
                no_image(init, image_description, Cause::NoOutput, "the surface is gone");
                resource.post_error(feedback::Error::Inert, "the surface is gone");
            }
        }
    }

    fn destroyed(state: &mut Uwc, _: ClientId, resource: &WpColorManagementSurfaceFeedbackV1, _: &Weak<WlSurface>) {
        state.color.feedback.retain(|f| f.resource != *resource);
    }
}

impl Dispatch<WpImageDescriptionV1, Image> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        resource: &WpImageDescriptionV1,
        request: image::Request,
        image: &Image,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Uwc>,
    ) {
        let image::Request::GetInformation { information } = request else { return };
        let info = init.init(information, ());
        match &image.what {
            Some(what) if image.open => {
                tell(what, &info);
                // This ends the object, which wayland-backend cannot take before the request that made it is through.
                state.loop_handle.insert_idle(move |_| info.done());
            }
            Some(_) => resource.post_error(image::Error::NoInformation, "that is for you to know"),
            None => resource.post_error(image::Error::NotReady, "it failed"),
        }
    }
}

impl Dispatch<WpImageDescriptionInfoV1, ()> for Uwc {
    fn request(
        _: &mut Uwc,
        _: &Client,
        _: &WpImageDescriptionInfoV1,
        _: <WpImageDescriptionInfoV1 as Resource>::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Uwc>,
    ) {
    }
}

impl Making {
    /// Take in one request; what is wrong with it otherwise.
    fn take(&mut self, request: &creator::Request, version: u32) -> Result<(), (creator::Error, &'static str)> {
        use creator::{Error, Request};
        fn once<T>(slot: &mut Option<T>, value: T) -> Result<(), (Error, &'static str)> {
            match slot.replace(value) {
                None => Ok(()),
                Some(_) => Err((Error::AlreadySet, "that was said already")),
            }
        }
        match *request {
            Request::SetTfNamed { tf } => {
                let known = CURVES.iter().filter(|(_, _, from, to)| (*from..=*to).contains(&version));
                let (name, curve, ..) = known
                    .into_iter()
                    .find(|(name, ..)| WEnum::Value(*name) == tf)
                    .ok_or((Error::InvalidTf, "that transfer function was not offered"))?;
                let of = Description::new(Primaries::SRGB, *curve);
                let light = match name {
                    TransferFunction::Bt1886 => (0.01, 100.0, 100.0),
                    _ => (of.min, of.max, of.white),
                };
                once(&mut self.curve, *curve)?;
                self.light = Some(light);
                Ok(())
            }
            Request::SetTfPower { eexp } => match eexp {
                10000..=100_000 => once(&mut self.curve, Curve::Power(f64::from(eexp) / 10000.0)),
                _ => Err((Error::InvalidTf, "an exponent is 1 to 10")),
            },
            Request::SetPrimariesNamed { primaries } => {
                let known = PRIMARIES.iter().find(|(name, _)| WEnum::Value(*name) == primaries);
                let (_, p) = known.ok_or((Error::InvalidPrimariesNamed, "those primaries were not offered"))?;
                once(&mut self.primaries, *p)
            }
            Request::SetPrimaries { r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y } => {
                once(&mut self.primaries, from_points([r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y]))
            }
            Request::SetLuminances { min_lum, max_lum, reference_lum } => {
                let (min, max, white) = (f64::from(min_lum) / 10000.0, f64::from(max_lum), f64::from(reference_lum));
                // (With PQ the highest does not count, but that is known only at the end.)
                if white <= min || (max <= min && self.curve != Some(Curve::Pq)) {
                    return Err((Error::InvalidLuminance, "white and the most have to be more than the least"));
                }
                once(&mut self.given_light, (min, max, white))
            }
            Request::SetMasteringDisplayPrimaries { r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y } => {
                once(&mut self.target, from_points([r_x, r_y, g_x, g_y, b_x, b_y, w_x, w_y]))
            }
            Request::SetMasteringLuminance { min_lum, max_lum } => {
                let (min, max) = (f64::from(min_lum) / 10000.0, f64::from(max_lum));
                if max <= min {
                    return Err((Error::InvalidLuminance, "the most has to be more than the least"));
                }
                once(&mut self.target_light, (min, max))
            }
            Request::SetMaxCll { max_cll } => once(&mut self.max_cll, max_cll),
            Request::SetMaxFall { max_fall } => once(&mut self.max_fall, max_fall),
            _ => Ok(()),
        }
    }

    /// All together.
    fn done(&self, version: u32) -> Result<Description, (creator::Error, &'static str)> {
        use creator::Error;
        let (Some(curve), Some(primaries)) = (self.curve, self.primaries) else {
            return Err((Error::IncompleteSet, "it takes a transfer function and primaries"));
        };
        let mut d = Description::new(primaries, curve);
        if let Some((min, max, white)) = self.given_light.or(self.light) {
            (d.min, d.max, d.white) = (min, if curve == Curve::Pq { min + 10000.0 } else { max }, white);
        }
        (d.target, d.target_light) = (self.target, self.target_light);
        (d.max_cll, d.max_fall) = (self.max_cll, self.max_fall);
        if let (Some(cll), Some(fall)) = (d.max_cll, d.max_fall) {
            if fall > cll {
                return Err((Error::InvalidLuminance, "the average is more than the most"));
            }
        }
        let (min, max) = d.target_light.unwrap_or((d.min, d.max));
        let outside = |l: Option<u32>| l.is_some_and(|l| f64::from(l) <= min || f64::from(l) > max);
        if version == 1 && (outside(d.max_cll) || outside(d.max_fall)) {
            return Err((Error::InvalidLuminance, "more light than what it was made on"));
        }
        Ok(d)
    }
}

impl Dispatch<WpImageDescriptionCreatorParamsV1, Mutex<Making>> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        resource: &WpImageDescriptionCreatorParamsV1,
        request: creator::Request,
        making: &Mutex<Making>,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Uwc>,
    ) {
        let Ok(mut making) = making.lock() else { return };
        let version = resource.version();
        let creator::Request::Create { image_description } = request else {
            if let Err((error, what)) = making.take(&request, version) {
                resource.post_error(error, what);
            }
            return;
        };
        match making.done(version) {
            Ok(d) if d.is_real() => state.image(init, image_description, d, false),
            Ok(_) => no_image(init, image_description, Cause::Unsupported, "no colors can be made of these primaries"),
            Err((error, what)) => {
                no_image(init, image_description, Cause::Unsupported, what);
                resource.post_error(error, what);
            }
        }
    }
}
