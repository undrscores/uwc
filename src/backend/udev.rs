//! A real session: libseat for device access and VT switching, udev for GPUs and hotplug, DRM/KMS +
//! GBM + GLES for output, libinput for input.
//!
//! Every connected connector that the config does not turn `off` is a monitor. One video card draws them all: the one
//! of `render-device`, or else the first with a monitor. Those on other cards get their picture from it (`across`); such
//! a card is only opened while it has a monitor, as an open one uses power. Hotplug and config changes rescan the
//! connectors.
//!
//! Frame pacing: a frame is rendered when something asked for one (`Uwc.redraw`) and the previous
//! one has been scanned out (its vblank arrived). Frame callbacks go out right after a frame is queued;
//! when nothing changed on screen they go out one refresh later, so a client committing without
//! damage cannot spin.

use std::{
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{anyhow, Context, Result};
use smithay::{
    backend::{
        allocator::{
            dmabuf::Dmabuf,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
            Fourcc,
        },
        drm::{
            compositor::{DrmCompositor, FrameFlags, PrimaryPlaneElement, RenderFrameResult},
            exporter::gbm::GbmFramebufferExporter,
            output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements},
            DrmDevice, DrmDeviceFd, DrmEvent, DrmNode, NodeType, VrrSupport,
        },
        egl::{EGLContext, EGLDisplay},
        input::InputEvent,
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{gles::GlesRenderer, ImportDma},
        session::{libseat::LibSeatSession, Event as SessionEvent, Session},
        udev::{all_gpus, driver, primary_gpu, UdevBackend, UdevEvent},
    },
    input::keyboard::LedState,
    output::{Mode as WlMode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::{
            timer::{TimeoutAction, Timer},
            LoopHandle, RegistrationToken,
        },
        drm::control::{connector, crtc, Device as ControlDevice, ModeTypeFlags},
        input::{
            AccelProfile as LiAccel, ClickMethod as LiClick, Device as InputDevice, DeviceCapability, Led, Libinput,
            ScrollMethod as LiScroll, SendEventsMode, TapButtonMap,
        },
        rustix::fs::{Dev, OFlags},
        wayland_server::backend::GlobalId,
    },
    utils::{DeviceFd, Transform},
    wayland::{
        dmabuf::{DmabufFeedback, DmabufFeedbackBuilder},
        drm_syncobj::{supports_syncobj_eventfd, DrmSyncobjState},
    },
};

use super::across::{Across, Picture, Shown};
use super::signal::Signal;
use super::Backend;
use crate::{
    config::{
        AccelProfile, ClickMethod, Config, Identity, MonitorConfig, Monitors, Pointers, ScrollMethod, SendEvents,
    },
    hdr::{Can, Encoder, Light, Numbers},
    mirror::Mirror,
    render::UwcElement,
    state::Uwc,
};

type Allocator = GbmAllocator<DrmDeviceFd>;
type Exporter = GbmFramebufferExporter<DrmDeviceFd>;
/// What each queued frame carries until its vblank: the presentation feedback clients asked for.
type Queued = smithay::desktop::utils::OutputPresentationFeedback;
type OutputManager = DrmOutputManager<Allocator, Exporter, Queued, DrmDeviceFd>;
type GbmDrmOutput = DrmOutput<Allocator, Exporter, Queued, DrmDeviceFd>;

/// Scan-out formats to try, in order.
const FORMATS: [Fourcc; 2] = [Fourcc::Argb8888, Fourcc::Xrgb8888];
/// The same for HDR, whose numbers are too far apart in 8 bits.
const FINE: [Fourcc; 4] = [Fourcc::Argb2101010, Fourcc::Xrgb2101010, Fourcc::Abgr2101010, Fourcc::Xbgr2101010];
/// What its buffers are for.
const SCREEN: GbmBufferFlags = GbmBufferFlags::RENDERING.union(GbmBufferFlags::SCANOUT);

pub struct UdevData {
    session: LibSeatSession,
    /// The GPU uwc renders with.
    primary: DrmNode,
    gpu: Option<Gpu>,
    /// All video cards of the seat, and those that are open besides `gpu`.
    cards: Vec<(DrmNode, PathBuf)>,
    others: Vec<Gpu>,
    libinput: Libinput,
    /// The input devices: a config reload applies its settings to them, and keyboards have lights.
    devices: Vec<InputDevice>,
    pointers: Pointers,
    monitors: Monitors,
    /// The monitor settings changed: set the output up again on the next scan.
    reinit: bool,
    /// Why the primary GPU could not be opened, for the startup error.
    gpu_error: Option<String>,
    hardware_cursor: bool,
    explicit_sync: bool,
}

struct Gpu {
    node: DrmNode,
    path: PathBuf,
    manager: OutputManager,
    gbm: GbmDevice<DrmDeviceFd>,
    renderer: GlesRenderer,
    /// `UWC_DEBUG_ACROSS=1`: its own pictures go by way of a second renderer, like those for another card.
    second: Option<GlesRenderer>,
    notifier: RegistrationToken,
    outs: Vec<Out>,
    /// Its monitors that are turned off in the config.
    off: Vec<Output>,
}

/// One scan-out output in use.
struct Out {
    crtc: crtc::Handle,
    connector: connector::Handle,
    output: Output,
    /// While it is a monitor of its own.
    global: Option<GlobalId>,
    drm_output: GbmDrmOutput,
    /// A frame is queued and its vblank has not arrived yet.
    pending: bool,
    paced: crate::timing::Paced,
    /// The monitor was turned off (`dpms`); the next frame turns it on.
    dark: bool,
    can_tear: bool,
    /// How its pictures come from the GPU that draws, when this is another one.
    across: Option<Across>,
    /// The monitor whose picture it shows instead of its own (mirror.rs), and that picture.
    mirrors: Option<String>,
    mirror: Option<Mirror>,
    /// How to tell the monitor about HDR, or why that cannot be; and what makes its pictures then.
    signal: Result<Signal, String>,
    encoder: Option<Encoder>,
    /// Its pictures have 10 bits a color, for HDR mode.
    fine: bool,
    /// The buffers it takes from a program (direct.rs).
    takes: Option<DmabufFeedback>,
}

impl UdevData {
    pub fn switch_vt(&mut self, vt: i32) {
        if let Err(e) = self.session.change_vt(vt) {
            tracing::warn!("switch to VT {vt}: {e}");
        }
    }

    pub fn renderer_mut(&mut self) -> Option<&mut GlesRenderer> {
        self.gpu.as_mut().map(|g| &mut g.renderer)
    }

    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        let Some(gpu) = &mut self.gpu else { return false };
        let good = gpu.renderer.import_dmabuf(dmabuf, None).is_ok();
        if good {
            // Without this smithay never shows it on a monitor itself (direct.rs).
            dmabuf.set_node(gpu.node);
        }
        good
    }

    /// The monitor of this name, and the video card it is on.
    fn out(&self, name: &str) -> Option<(&Gpu, &Out)> {
        let mut outs = self.gpu.iter().chain(&self.others).flat_map(|g| g.outs.iter().map(move |o| (g, o)));
        outs.find(|(_, o)| o.output.name() == name)
    }

    fn cards_mut(&mut self) -> impl Iterator<Item = &mut Gpu> {
        self.gpu.iter_mut().chain(&mut self.others)
    }

    pub fn gamma_size(&self, output: &str) -> Option<usize> {
        let (gpu, out) = self.out(output)?;
        gpu.manager.device().get_crtc(out.crtc).ok().map(|c| c.gamma_length() as usize)
    }

    pub fn set_gamma(&mut self, output: &str, ramps: Option<&[u16]>) -> bool {
        let Some(size) = self.gamma_size(output).filter(|s| *s > 1) else { return false };
        let Some((gpu, out)) = self.out(output) else { return false };
        // Another session has the screen: `udev_resume` sets it.
        if !self.session.is_active() {
            return true;
        }
        let plain: Vec<u16> = (0..3).flat_map(|_| (0..size).map(|i| (i * 0xffff / (size - 1)) as u16)).collect();
        let ramps = ramps.unwrap_or(&plain);
        if ramps.len() != size * 3 {
            return false;
        }
        let (red, green, blue) = (&ramps[..size], &ramps[size..2 * size], &ramps[2 * size..]);
        let res = gpu.manager.device().set_gamma(out.crtc, red, green, blue);
        if let Err(e) = &res {
            tracing::warn!("output {output}: setting the color ramps: {e}");
        }
        res.is_ok()
    }

    pub fn set_vrr(&mut self, output: &str, on: bool) -> Option<bool> {
        let (_, out) = self.out(output)?;
        if out.pending || out.dark || !self.session.is_active() {
            return None;
        }
        let connector = out.connector;
        Some(out.drm_output.with_compositor(|c| {
            match c.vrr_supported(connector) {
                Ok(VrrSupport::NotSupported) if on => {
                    tracing::info!("output {output} says it has no variable refresh rate");
                    return false;
                }
                Err(e) => tracing::debug!("output {output}: asking about variable refresh rate: {e}"),
                _ => {}
            }
            match c.use_vrr(on) {
                Ok(()) => tracing::info!("output {output}: variable refresh rate {}", if on { "on" } else { "off" }),
                Err(ref e) => tracing::warn!("output {output}: variable refresh rate: {e}"),
            }
            c.vrr_enabled() == on
        }))
    }

    /// What a monitor can do in HDR mode, or why it has none.
    pub fn hdr(&self, output: &str) -> Result<Can, String> {
        let (_, out) = self.out(output).ok_or("it is not on")?;
        // `UWC_DEBUG_HDR=1`: draw as if the monitor had been told.
        match &out.signal {
            Err(_) if std::env::var_os("UWC_DEBUG_HDR").is_some() => Ok(Can { pq: true, ..Can::default() }),
            signal => signal.as_ref().map(|s| s.can).map_err(Clone::clone),
        }
    }

    pub fn set_hdr(&mut self, output: &str, light: Option<Light>) -> Option<Result<(), String>> {
        let active = self.session.is_active();
        // The picture is made by the card that draws, whatever card the monitor is on.
        let gpu = self.gpu.as_mut()?;
        let is = |o: &&mut Out| o.output.name() == output;
        let (out, gbm, shows) = match gpu.outs.iter_mut().find(is) {
            Some(out) => (out, &gpu.gbm, None),
            None => {
                self.others.iter_mut().find_map(|g| Some((g.outs.iter_mut().find(is)?, &g.gbm, Some(&g.renderer))))?
            }
        };
        if out.pending || out.dark || !active {
            return None;
        }
        // Find out now whether it can be drawn at all.
        let encoder = light.map(|_| Encoder::new(&mut gpu.renderer, picture_of(&out.output, [0.0; 4])?)).transpose();
        Some(encoder.and_then(|e| out.set_hdr(gbm, shows.unwrap_or(&gpu.renderer), e, light.as_ref())))
    }

    /// Whether the driver lets frames go to an output without waiting for its refresh.
    pub fn can_tear(&self, output: &str) -> bool {
        let outs = self.gpu.iter().chain(&self.others).flat_map(|g| &g.outs);
        outs.into_iter().any(|o| o.can_tear && o.output.name() == output)
    }

    pub fn config_changed(&mut self, config: &Config) {
        self.pointers = config.pointers.clone();
        if self.monitors != config.monitors {
            self.monitors = config.monitors.clone();
            self.reinit = true;
        }
        for d in &mut self.devices {
            apply_pointer_config(d, &self.pointers);
        }
    }

    /// The lights of the keyboards.
    pub fn set_leds(&mut self, leds: LedState) {
        for d in &mut self.devices {
            light(d, leds);
        }
    }

    /// The input devices by name, and what they are.
    pub fn inputs(&self) -> Vec<crate::protocol::Input> {
        let input = |d: &InputDevice| {
            let is = |c| d.has_capability(c);
            let kinds = [
                (is(DeviceCapability::Keyboard), "keyboard"),
                (is(DeviceCapability::Pointer) && is_touchpad(d), "touchpad"),
                (is(DeviceCapability::Pointer) && !is_touchpad(d), "mouse"),
                (is(DeviceCapability::Touch), "touch"),
                (is(DeviceCapability::TabletTool), "pen"),
                (is(DeviceCapability::TabletPad), "pen-pad"),
                (is(DeviceCapability::Switch), "switch"),
            ];
            crate::protocol::Input {
                name: d.name().to_string(),
                kinds: kinds.into_iter().filter(|(is, _)| *is).map(|(_, k)| k).collect(),
            }
        };
        self.devices.iter().map(input).collect()
    }
}

impl Out {
    /// `encoder` makes the pictures from now on. `gbm` and `renderer` are those of its own card.
    fn set_hdr(
        &mut self,
        gbm: &GbmDevice<DrmDeviceFd>,
        renderer: &GlesRenderer,
        encoder: Option<Encoder>,
        light: Option<&Light>,
    ) -> Result<(), String> {
        // (Another amount of light only: the same pictures.)
        let was = std::mem::replace(&mut self.fine, light.is_some());
        if self.fine != was {
            self.set_depth(gbm, renderer);
        }
        if let Ok(signal) = &self.signal {
            if let Err(e) = signal.set(light) {
                self.fine = was;
                self.set_depth(gbm, renderer);
                return Err(format!("the driver refuses: {e}"));
            }
        }
        self.encoder = encoder;
        Ok(())
    }

    /// Have its pictures in 10 bits, or in 8 again, as `fine` says.
    fn set_depth(&self, gbm: &GbmDevice<DrmDeviceFd>, renderer: &GlesRenderer) {
        let modifiers = |code| {
            let all = renderer.egl_context().dmabuf_render_formats();
            all.iter().filter(|f| f.code == code).map(|f| f.modifier).collect::<Vec<_>>()
        };
        let set = |code: &Fourcc| {
            let allocator = GbmAllocator::new(gbm.clone(), SCREEN);
            self.drm_output.with_compositor(|c| c.set_format(allocator, *code, modifiers(*code))).is_ok()
        };
        let formats: &[Fourcc] = if self.fine { &FINE } else { &FORMATS };
        match formats.iter().find(|code| set(code)) {
            Some(code) => tracing::info!("output {}: pictures in {code}", self.output.name()),
            None => tracing::warn!("output {}: no picture in {formats:?}, it stays as it is", self.output.name()),
        }
    }
}

pub fn init(state: &mut Uwc, handle: &LoopHandle<'static, Uwc>) -> Result<()> {
    let (session, notifier) = LibSeatSession::new().map_err(|e| {
        anyhow!(
            "could not start a session ({e}); run uwc from a TTY with seatd or logind, or nested with --backend winit"
        )
    })?;
    let seat = session.seat();

    let mut cards = all_gpus(&seat).unwrap_or_default();
    if let Ok(Some(first)) = primary_gpu(&seat) {
        cards.retain(|c| *c != first);
        cards.insert(0, first);
    }
    let chosen = chosen_card(&state.config.render_device, &cards);
    let path = chosen.or(cards.iter().find(|c| has_monitor(c))).or(cards.first()).context("no GPU found")?;
    let primary = DrmNode::from_path(path).with_context(|| format!("{}", path.display()))?;
    tracing::info!("primary GPU {}", path.display());

    let mut libinput = Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
    libinput.udev_assign_seat(&seat).map_err(|()| anyhow!("libinput could not assign seat {seat}"))?;
    handle
        .insert_source(LibinputInputBackend::new(libinput.clone()), |event, _, state| state.libinput_event(event))
        .map_err(|e| anyhow!("{e}"))?;

    handle
        .insert_source(notifier, |event, _, state| match event {
            SessionEvent::PauseSession => state.udev_pause(),
            SessionEvent::ActivateSession => state.udev_resume(),
        })
        .map_err(|e| anyhow!("{e}"))?;

    state.backend = Backend::Udev(Box::new(UdevData {
        session,
        primary,
        gpu: None,
        cards: Vec::new(),
        others: Vec::new(),
        libinput,
        devices: Vec::new(),
        pointers: state.config.pointers.clone(),
        monitors: state.config.monitors.clone(),
        reinit: false,
        gpu_error: None,
        hardware_cursor: state.config.hardware_cursor,
        explicit_sync: state.config.explicit_sync,
    }));

    let udev = UdevBackend::new(&seat)?;
    for (dev, path) in udev.device_list() {
        state.udev_device_added(dev, path);
    }
    if let Backend::Udev(u) = &state.backend {
        if u.gpu.is_none() {
            let why = u.gpu_error.clone().unwrap_or_else(|| "it was not among the DRM devices udev lists".into());
            anyhow::bail!("could not use the GPU {}: {why}", path.display());
        }
    }
    handle
        .insert_source(udev, |event, _, state| match event {
            UdevEvent::Added { device_id, path } => state.udev_device_added(device_id, &path),
            UdevEvent::Changed { device_id } => state.udev_device_changed(device_id),
            UdevEvent::Removed { device_id } => state.udev_device_removed(device_id),
        })
        .map_err(|e| anyhow!("{e}"))?;
    // The loop sleeps until something happens; draw the first frame without waiting for that.
    handle.insert_idle(Uwc::udev_render);
    Ok(())
}

/// The card of `render-device`, given as any path to it. One that is not there (they are numbered in the order they are
/// found, which can change) must not keep uwc from starting.
fn chosen_card<'a>(device: &str, cards: &'a [PathBuf]) -> Option<&'a PathBuf> {
    if device.is_empty() {
        return None;
    }
    let primary = |path: &Path| DrmNode::from_path(path).ok()?.node_with_type(NodeType::Primary)?.ok();
    let wanted = primary(Path::new(device));
    let card = cards.iter().find(|c| wanted.is_some() && primary(c) == wanted);
    if card.is_none() {
        tracing::error!("render-device: {device} is not a video card of this seat; another one draws");
    }
    card
}

/// Whether something is plugged into a video card. Asks without opening it, which would wake it up.
fn has_monitor(card: &Path) -> bool {
    let name = card.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let Ok(all) = std::fs::read_dir(Path::new("/sys/class/drm")) else { return true };
    all.flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&format!("{name}-")))
        .any(|e| std::fs::read_to_string(e.path().join("status")).is_ok_and(|status| status.trim() == "connected"))
}

/// The mode for a connector: the configured size (nearest refresh), else the preferred mode.
fn pick_mode(
    modes: &[smithay::reexports::drm::control::Mode],
    cfg: Option<&MonitorConfig>,
) -> Option<smithay::reexports::drm::control::Mode> {
    if let Some((w, h, hz)) = cfg.and_then(|c| c.mode) {
        let sized = modes.iter().filter(|m| m.size() == (w as u16, h as u16));
        let best = match hz {
            Some(hz) => {
                sized.min_by(|a, b| (a.vrefresh() as f64 - hz).abs().total_cmp(&(b.vrefresh() as f64 - hz).abs()))
            }
            None => sized.max_by_key(|m| m.vrefresh()),
        };
        if let Some(m) = best {
            return Some(*m);
        }
        tracing::warn!("no {w}x{h} mode on {}; using the preferred one", cfg.unwrap().name);
    }
    modes.iter().find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED)).or(modes.first()).copied()
}

/// How an output is to be set up: its mode, scale and transform.
type Setup = (smithay::reexports::drm::control::Mode, f64, Transform);

fn setup(info: &connector::Info, cfg: Option<&MonitorConfig>) -> Option<Setup> {
    let mode = pick_mode(info.modes(), cfg)?;
    Some((mode, cfg.and_then(|c| c.scale).unwrap_or(1.0), cfg.and_then(|c| c.transform).unwrap_or(Transform::Normal)))
}

/// An `Output` for a connector, knowing all its modes.
fn new_output(info: &connector::Info, who: &Identity) -> Output {
    let or_unknown = |s: &str| if s.is_empty() { "Unknown".to_string() } else { s.to_string() };
    let (mm_w, mm_h) = info.size().unwrap_or((0, 0));
    let output = Output::new(
        connector_name(info),
        PhysicalProperties {
            size: (mm_w as i32, mm_h as i32).into(),
            subpixel: Subpixel::Unknown,
            make: or_unknown(&who.make),
            model: or_unknown(&who.model),
        },
    );
    output.user_data().insert_if_missing(|| who.clone());
    for m in info.modes() {
        output.add_mode(WlMode::from(*m));
    }
    if let Some(m) = pick_mode(info.modes(), None) {
        output.set_preferred(WlMode::from(m));
    }
    output
}

/// The connectors of a card with a monitor, and who that says it is.
fn connected(device: &DrmDevice) -> Result<Vec<(connector::Info, Identity)>> {
    let res = device.resource_handles().context("DRM resources")?;
    let infos = res.connectors().iter().filter_map(|c| device.get_connector(*c, true).ok());
    let there = infos.filter(|i| i.state() == connector::State::Connected && !i.modes().is_empty());
    Ok(there.map(|i| (i.clone(), identity(device, i.handle()).unwrap_or_default())).collect())
}

fn identity(device: &DrmDevice, connector: connector::Handle) -> Option<Identity> {
    let all = device.get_properties(connector).ok()?;
    let (handles, values) = all.as_props_and_values();
    let is_edid = |h| device.get_property(h).is_ok_and(|p| p.name().to_str() == Ok("EDID"));
    let (_, blob) = handles.iter().zip(values).find(|(h, _)| is_edid(**h))?;
    Identity::of_edid(&device.get_property_blob(*blob).ok()?)
}

fn connector_name(info: &connector::Info) -> String {
    format!("{}-{}", info.interface().as_str(), info.interface_id())
}

/// Devices that can tap are touchpads; every other one with a pointer is a mouse.
fn is_touchpad(d: &InputDevice) -> bool {
    d.config_tap_finger_count() > 0
}

/// Caps Lock and the like, if it is a keyboard.
fn light(d: &mut InputDevice, leds: LedState) {
    if d.has_capability(DeviceCapability::Keyboard) {
        let mut on = Led::empty();
        on.set(Led::NUMLOCK, leds.num == Some(true));
        on.set(Led::CAPSLOCK, leds.caps == Some(true));
        on.set(Led::SCROLLLOCK, leds.scroll == Some(true));
        d.led_update(on);
    }
}

fn apply_pointer_config(d: &mut InputDevice, pointers: &Pointers) {
    if !d.has_capability(DeviceCapability::Pointer) {
        return;
    }
    let p = pointers.of(d.name(), is_touchpad(d));
    if let Some(v) = p.tap {
        let _ = d.config_tap_set_enabled(v);
    }
    if let Some(v) = p.tap_and_drag {
        let _ = d.config_tap_set_drag_enabled(v);
    }
    if let Some(v) = p.drag_lock {
        let _ = d.config_tap_set_drag_lock_enabled(v);
    }
    if let Some(v) = p.natural_scroll {
        let _ = d.config_scroll_set_natural_scroll_enabled(v);
    }
    if let Some(v) = p.disable_while_typing {
        let _ = d.config_dwt_set_enabled(v);
    }
    if let Some(v) = p.left_handed {
        let _ = d.config_left_handed_set(v);
    }
    if let Some(v) = p.middle_emulation {
        let _ = d.config_middle_emulation_set_enabled(v);
    }
    if let Some(v) = p.scroll_method {
        let _ = d.config_scroll_set_method(match v {
            ScrollMethod::None => LiScroll::NoScroll,
            ScrollMethod::TwoFinger => LiScroll::TwoFinger,
            ScrollMethod::Edge => LiScroll::Edge,
            ScrollMethod::OnButtonDown => LiScroll::OnButtonDown,
        });
    }
    if let Some(v) = p.click_method {
        match v {
            // libinput has no "none" click method value; leave the device's own.
            ClickMethod::None => {}
            ClickMethod::ButtonAreas => {
                let _ = d.config_click_set_method(LiClick::ButtonAreas);
            }
            ClickMethod::Clickfinger => {
                let _ = d.config_click_set_method(LiClick::Clickfinger);
            }
        }
    }
    if let Some(v) = p.accel_profile {
        let _ = d.config_accel_set_profile(match v {
            AccelProfile::Flat => LiAccel::Flat,
            AccelProfile::Adaptive => LiAccel::Adaptive,
        });
    }
    if let Some(v) = p.accel_speed {
        let _ = d.config_accel_set_speed(v);
    }
    if let Some(lrm) = p.tap_button_map_lrm {
        let _ = d.config_tap_set_button_map(if lrm {
            TapButtonMap::LeftRightMiddle
        } else {
            TapButtonMap::LeftMiddleRight
        });
    }
    if let Some(v) = p.send_events {
        let _ = d.config_send_events_set_mode(match v {
            SendEvents::Enabled => SendEventsMode::ENABLED,
            SendEvents::Disabled => SendEventsMode::DISABLED,
            SendEvents::DisabledOnExternalMouse => SendEventsMode::DISABLED_ON_EXTERNAL_MOUSE,
        });
    }
}

impl Uwc {
    fn udev(&mut self) -> Option<&mut UdevData> {
        match &mut self.backend {
            Backend::Udev(u) => Some(u),
            _ => None,
        }
    }

    fn libinput_event(&mut self, event: InputEvent<LibinputInputBackend>) {
        match &event {
            InputEvent::DeviceAdded { device } => {
                let mut d = device.clone();
                let leds = self.keyboard().led_state();
                if let Some(u) = self.udev() {
                    apply_pointer_config(&mut d, &u.pointers);
                    light(&mut d, leds);
                    u.devices.push(d);
                }
            }
            InputEvent::DeviceRemoved { device } => {
                if let Some(u) = self.udev() {
                    u.devices.retain(|d| d != device);
                }
            }
            _ => {}
        }
        self.process_input_event(event);
    }

    fn udev_device_added(&mut self, dev: Dev, path: &Path) {
        let Some(u) = self.udev() else { return };
        let Ok(node) = DrmNode::from_dev_id(dev) else { return };
        if !u.cards.iter().any(|(n, _)| *n == node) {
            u.cards.push((node, path.into()));
        }
        if node != u.primary || u.gpu.is_some() {
            self.udev_scan_connectors();
            return;
        }
        match self.open_primary(node, path) {
            Ok(()) => self.udev_scan_connectors(),
            Err(e) => {
                tracing::error!("GPU {}: {e:#}", path.display());
                if let Some(u) = self.udev() {
                    u.gpu_error = Some(format!("{e:#}"));
                }
            }
        }
    }

    /// Open a video card: what every one needs, to draw as well as to show pictures of another.
    fn open_gpu(&mut self, u: &mut UdevData, node: DrmNode, path: &Path) -> Result<Gpu> {
        let drv = gpu_driver(node);
        let modeset = std::fs::read_to_string("/sys/module/nvidia_drm/parameters/modeset").ok();
        if let Some(problem) = nvidia_problem(drv.as_deref(), modeset.as_deref()) {
            anyhow::bail!(problem);
        }
        tracing::info!("GPU driver of {}: {}", path.display(), drv.as_deref().unwrap_or("unknown"));
        let fd = u
            .session
            .open(path, OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK)
            .map_err(|e| anyhow!("open: {e}"))?;
        let fd = DrmDeviceFd::new(DeviceFd::from(fd));
        let (drm, drm_notifier) = DrmDevice::new(fd.clone(), true).context("DRM device")?;
        let gbm = GbmDevice::new(fd).context("GBM device")?;
        // Safety: the EGL display and context live as long as the renderer, which owns them.
        let egl = unsafe { EGLDisplay::new(gbm.clone()) }.context("EGL display")?;
        let context = EGLContext::new(&egl).context("EGL context")?;
        // Safety: the context is new and was never current on another thread.
        let renderer = unsafe { GlesRenderer::new(context) }.context("GLES renderer")?;
        let second = match std::env::var_os("UWC_DEBUG_ACROSS") {
            // Safety: as above.
            Some(_) => Some(unsafe { GlesRenderer::new(EGLContext::new(&egl)?) }?),
            None => None,
        };

        let render_formats = renderer.egl_context().dmabuf_render_formats().clone();
        let allocator = GbmAllocator::new(gbm.clone(), SCREEN);
        let exporter = GbmFramebufferExporter::new(gbm.clone(), Some(node));
        // Without a GBM device for it, the manager does not use the cursor plane. (On another card than the one that
        // draws, the pointer is part of the picture.)
        let cursor_gbm = (u.hardware_cursor && node == u.primary).then(|| gbm.clone());
        let manager = OutputManager::new(drm, allocator, exporter, cursor_gbm, FORMATS, render_formats);

        let notifier = self
            .loop_handle
            .insert_source(drm_notifier, move |event, metadata, state| match event {
                DrmEvent::VBlank(crtc) => state.udev_vblank(node, crtc, metadata.take()),
                DrmEvent::Error(e) => tracing::error!("DRM: {e}"),
            })
            .map_err(|e| anyhow!("{e}"))?;
        let (path, outs, off) = (path.into(), Vec::new(), Vec::new());
        Ok(Gpu { node, path, manager, gbm, renderer, second, notifier, outs, off })
    }

    /// Open the video card that draws, and tell clients about it.
    fn open_primary(&mut self, node: DrmNode, path: &Path) -> Result<()> {
        // Check before taking: a failed match must not leave the backend taken.
        if !matches!(self.backend, Backend::Udev(_)) {
            return Ok(());
        }
        let Backend::Udev(mut u) = std::mem::take(&mut self.backend) else { unreachable!() };
        let opened = self.open_gpu(&mut u, node, path);
        let explicit_sync = u.explicit_sync;
        self.backend = Backend::Udev(u);
        let gpu = opened?;
        let (renderer, nvidia) = (&gpu.renderer, is_nvidia(gpu_driver(node).as_deref()));
        let fd = gpu.manager.device().device_fd().clone();

        // GL clients need linux-dmabuf; the feedback tells them which device to allocate on.
        let feedback =
            DmabufFeedbackBuilder::new(node.dev_id(), renderer.dmabuf_formats()).build().context("dmabuf feedback")?;
        if let Some(old) = self.buffers.dmabuf_global.take() {
            self.buffers.dmabuf.destroy_global::<Uwc>(&self.display_handle, old);
        }
        self.buffers.dmabuf_global =
            Some(self.buffers.dmabuf.create_global_with_default_feedback::<Uwc>(&self.display_handle, &feedback));
        self.buffers.feedback = Some(feedback);
        // Output captures into a client's dmabuf: what the renderer can draw to, on this device (`capture-dmabuf`).
        self.captures.dmabuf = Some(crate::capture::DmabufOffer::new(
            node.dev_id(),
            renderer.egl_context().dmabuf_render_formats().iter().copied(),
        ));

        // Explicit sync, when the kernel driver can do syncobj eventfds (NVIDIA 560+, recent Mesa drivers).
        if explicit_sync && self.buffers.syncobj.is_none() {
            if supports_syncobj_eventfd(&fd) {
                self.buffers.syncobj = Some(DrmSyncobjState::new::<Uwc>(&self.display_handle, fd));
                tracing::info!("explicit sync (linux-drm-syncobj-v1) enabled");
            } else {
                tracing::info!("explicit sync not supported by this GPU driver");
                if nvidia {
                    tracing::warn!(
                        "NVIDIA without explicit sync: GL/Vulkan apps may flicker; NVIDIA 560 or newer has it"
                    );
                }
            }
        }

        if let Some(u) = self.udev() {
            u.gpu = Some(gpu);
        }
        Ok(())
    }

    fn udev_device_changed(&mut self, dev: Dev) {
        let Some(u) = self.udev() else { return };
        if u.cards.iter().any(|(n, _)| n.dev_id() == dev) {
            self.udev_scan_connectors();
        }
    }

    fn udev_device_removed(&mut self, dev: Dev) {
        let Some(u) = self.udev() else { return };
        u.cards.retain(|(n, _)| n.dev_id() != dev);
        if u.gpu.as_ref().is_some_and(|g| g.node.dev_id() == dev) {
            let gpu = u.gpu.take().unwrap();
            // What the others have of it is of no use any more.
            u.others.iter_mut().flat_map(|g| &mut g.outs).for_each(|o| (o.across, o.mirror) = (None, None));
            let session = u.session.clone();
            tracing::warn!("primary GPU {} removed", gpu.path.display());
            self.close_gpu(session, gpu);
        } else if let Some(i) = u.others.iter().position(|g| g.node.dev_id() == dev) {
            let gpu = u.others.remove(i);
            let session = u.session.clone();
            tracing::info!("GPU {} removed", gpu.path.display());
            self.close_gpu(session, gpu);
            self.udev_scan_connectors();
        }
    }

    fn close_gpu(&mut self, mut session: LibSeatSession, gpu: Gpu) {
        self.loop_handle.remove(gpu.notifier);
        for global in gpu.outs.iter().filter_map(|o| o.global.clone()) {
            self.retire_global(global);
        }
        // Whoever opened it for us (seatd or logind) has it open too, and a card that is open does not sleep.
        let fd = gpu.manager.device().device_fd().device_fd();
        let path = gpu.path.clone();
        drop(gpu);
        let last: Result<OwnedFd, _> = fd.try_into();
        match last {
            Ok(fd) => {
                if let Err(e) = session.close(fd) {
                    tracing::debug!("closing {}: {e}", path.display());
                }
            }
            Err(_) => tracing::debug!("{} is still in use", path.display()),
        }
    }

    /// Have the monitors that are connected, and no others.
    pub fn udev_scan_connectors(&mut self) {
        // Check before taking: a failed match must not leave the backend taken. While another session has the screens
        // nothing can be set up; `udev_resume` looks again.
        if !matches!(&self.backend, Backend::Udev(u) if u.session.is_active()) {
            return;
        }
        let Backend::Udev(mut u) = std::mem::take(&mut self.backend) else { unreachable!() };
        self.scan_cards(&mut u);
        self.backend = Backend::Udev(u);
        // Another session, or the one before uwc, may have left its own colors.
        let outputs = self.monitors.iter().map(|m| &m.output).chain(self.away.mirrors.iter().map(|(o, _)| o));
        let names: Vec<String> = outputs.map(Output::name).collect();
        for name in names {
            self.gamma_restore(&name);
        }
        self.damage();
    }

    fn scan_cards(&mut self, u: &mut UdevData) {
        if u.gpu.is_none() {
            return;
        }
        let reinit = std::mem::take(&mut u.reinit);
        let (used, idle): (Vec<Gpu>, Vec<Gpu>) = u.others.drain(..).partition(|g| has_monitor(&g.path));
        u.others = used;
        for gpu in idle {
            tracing::info!("GPU {} closed: it has no monitor", gpu.path.display());
            self.close_gpu(u.session.clone(), gpu);
        }
        for (node, path) in u.cards.clone() {
            let open = node == u.primary || u.others.iter().any(|g| g.node == node);
            if !open && has_monitor(&path) {
                match self.open_gpu(u, node, &path) {
                    Ok(gpu) => u.others.push(gpu),
                    Err(e) => tracing::error!("GPU {}, its monitors stay dark: {e:#}", path.display()),
                }
            }
        }
        let mut monitors = std::mem::take(&mut u.monitors);
        // First who they all are: what a monitor is set to may depend on that, also of those of the other cards.
        let there: Vec<_> = u.cards_mut().map(|gpu| connected(gpu.manager.device())).collect();
        let all: Vec<_> = there.iter().flatten().flatten().map(|(i, who)| (connector_name(i), who.clone())).collect();
        let reinit = monitors.learn(&all) || reinit;
        self.config.monitors.learn(&all);
        for (gpu, there) in u.cards_mut().zip(there) {
            let done = there.and_then(|there| self.scan_gpu(gpu, &there, &monitors, reinit));
            if let Err(e) = done {
                tracing::error!("outputs of {}: {e:#}", gpu.path.display());
            }
        }
        self.away.off = u.cards_mut().flat_map(|g| g.off.clone()).collect();
        self.away.mirrors.clear();
        let on: Vec<String> = u.cards_mut().flat_map(|g| &g.outs).map(|o| o.output.name()).collect();
        for out in u.cards_mut().flat_map(|g| &mut g.outs) {
            let mirrors = crate::mirror::source(&monitors, &on, &out.output.name());
            self.give_place(out, mirrors);
        }
        u.monitors = monitors;
        let is_monitor = |name: &str| u.out(name).is_some_and(|(_, o)| o.mirrors.is_none());
        let gone: Vec<String> = self.monitors.iter().map(|m| m.output.name()).filter(|n| !is_monitor(n)).collect();
        for name in gone {
            self.remove_monitor(&name);
        }
        if self.monitors.is_empty() {
            tracing::warn!("no usable output connected");
        }
        crate::output_management::refresh(self);
    }

    fn scan_gpu(
        &mut self,
        gpu: &mut Gpu,
        connected: &[(connector::Info, Identity)],
        monitors: &Monitors,
        reinit: bool,
    ) -> Result<()> {
        let device = gpu.manager.device();
        let res = device.resource_handles().context("DRM resources")?;

        // Drop outputs that are gone, turned off by config, or (after a config change) to be set up
        // differently. The monitor of one that is only set up again stays, so its views, bars and pinned windows
        // do too: `add_monitor` gives it the new output.
        let (kept, dropped): (Vec<Out>, Vec<Out>) = gpu.outs.drain(..).partition(|out: &Out| {
            let info = connected.iter().map(|(i, _)| i).find(|i| i.handle() == out.connector);
            let cfg = monitors.get(&out.output.name());
            let (still, off) = (info.is_some(), cfg.is_some_and(|c| c.off));
            let same = info.and_then(|i| setup(i, cfg)).is_some_and(|(mode, scale, transform)| {
                out.output.current_mode() == Some(WlMode::from(mode))
                    && out.output.current_scale().fractional_scale() == scale
                    && out.output.current_transform() == transform
            });
            let keep = still && !off && (!reinit || same);
            if !keep {
                tracing::info!("output {} {}", out.output.name(), if still && !off { "reconfigured" } else { "gone" });
            }
            keep
        });
        gpu.outs = kept;
        for out in dropped {
            if let Some(global) = out.global {
                self.retire_global(global);
            }
            drop(out.drm_output);
        }
        gpu.off = connected
            .iter()
            .filter(|(i, _)| monitors.get(&connector_name(i)).is_some_and(|m| m.off))
            .map(|(i, who)| new_output(i, who))
            .collect();

        for (info, who) in connected {
            let name = connector_name(info);
            let cfg = monitors.get(&name);
            if cfg.is_some_and(|c| c.off) {
                continue;
            }
            if gpu.outs.iter().any(|o| o.connector == info.handle()) {
                continue;
            }
            let device = gpu.manager.device();
            let crtc = info
                .encoders()
                .iter()
                .filter_map(|e| device.get_encoder(*e).ok())
                .flat_map(|e| res.filter_crtcs(e.possible_crtcs()))
                .find(|c| !gpu.outs.iter().any(|o| o.crtc == *c));
            let (Some(crtc), Some((mode, scale, transform))) = (crtc, setup(info, cfg)) else { continue };

            let output = new_output(info, who);
            let wl_mode = WlMode::from(mode);
            output.change_current_state(
                Some(wl_mode),
                Some(transform),
                Some(Scale::Fractional(scale)),
                Some((0, 0).into()),
            );

            let drm_output = match gpu.manager.initialize_output::<_, UwcElement>(
                crtc,
                mode,
                &[info.handle()],
                &output,
                None,
                &mut gpu.renderer,
                &DrmOutputRenderElements::new(),
            ) {
                Ok(o) => o,
                Err(e) => {
                    tracing::warn!("output {name}: {e}");
                    continue;
                }
            };
            let logical = crate::monitors::logical_size(&output);
            tracing::info!(
                "output {name} ({}): {}x{}@{:.2} scale {scale}, {}x{} logical",
                self.config.monitors.id_of(&name).unwrap_or("no name of its own"),
                wl_mode.size.w,
                wl_mode.size.h,
                wl_mode.refresh as f64 / 1000.0,
                logical.w,
                logical.h
            );
            let (pending, dark, across) = (false, false, None);
            // `UWC_DEBUG_TEARING=1`: try it with a driver that says it cannot, and see how uwc takes the refusal.
            let can_tear = drm_output.with_compositor(|c| c.surface().tearing_supported())
                || std::env::var_os("UWC_DEBUG_TEARING").is_some();
            let device = gpu.manager.device();
            let signal = match device.is_atomic() {
                true => Signal::new(device.device_fd().clone(), info.handle()),
                false => Err("the driver has no atomic modesetting".into()),
            };
            if let Ok(signal) = &signal {
                signal.reset();
            }
            let takes = drm_output.with_compositor(|c| c.surface().plane_info().formats.clone());
            let takes = crate::direct::hint(gpu.node, &gpu.renderer.dmabuf_formats(), &takes);
            let (connector, global, mirrors, mirror, encoder) = (info.handle(), None, None, None, None);
            gpu.outs.push(Out {
                paced: Default::default(),
                crtc,
                connector,
                output,
                global,
                drm_output,
                pending,
                dark,
                can_tear,
                across,
                mirrors,
                mirror,
                signal,
                encoder,
                fine: false,
                takes,
            });
        }
        Ok(())
    }

    /// Make a monitor of an output that is not one yet, or have it show what another one shows.
    fn give_place(&mut self, out: &mut Out, mirrors: Option<String>) {
        let name = out.output.name();
        if let Some(of) = &mirrors {
            if let Some(global) = out.global.take() {
                self.retire_global(global);
            }
            if out.mirrors != mirrors {
                tracing::info!("output {name} shows what {of} shows");
                if let Err(e) = out.drm_output.with_compositor(|c| c.use_vrr(false)) {
                    tracing::debug!("output {name}: variable refresh rate off: {e}");
                }
                if let Ok(signal) = &out.signal {
                    signal.reset();
                }
            }
            self.away.mirrors.push((out.output.clone(), of.clone()));
        } else if out.global.is_none() {
            out.global = Some(out.output.create_global::<Uwc>(&self.display_handle));
            self.add_monitor(out.output.clone());
            // Windows already mapped need to know about the (new) output for their scale.
            let area = smithay::utils::Rectangle::from_size(crate::monitors::logical_size(&out.output));
            for surface in self.clients.iter().filter_map(crate::client::Client::surface) {
                smithay::desktop::utils::output_update(&out.output, Some(area), &surface);
            }
        }
        out.mirrors = mirrors;
        out.mirror = out.mirror.take().filter(|_| out.mirrors.is_some());
    }

    fn udev_vblank(
        &mut self,
        node: DrmNode,
        crtc: crtc::Handle,
        metadata: Option<smithay::backend::drm::DrmEventMetadata>,
    ) {
        use smithay::backend::drm::DrmEventTime as DrmTime;
        let Some(u) = self.udev() else { return };
        let gpu = u.cards_mut().find(|g| g.node == node);
        let Some(out) = gpu.and_then(|g| g.outs.iter_mut().find(|o| o.crtc == crtc)) else { return };
        let feedback = match out.drm_output.frame_submitted() {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!("frame submitted: {e}");
                None
            }
        };
        out.pending = false;
        let paced = out.paced.shown(Instant::now(), metadata.as_ref().map_or(0, |m| m.sequence));
        let output = out.output.clone();
        let torn = out.drm_output.with_compositor(|c| c.surface().torn());
        if let Some((took, missed)) = paced {
            self.timing.shown.add(took);
            self.timing.missed += missed;
        }
        // Clients that asked when their content was shown are told what the kernel measured: the flip's
        // own timestamp (CLOCK_MONOTONIC unless the driver only has the realtime clock, then now) and its
        // sequence number.
        if let Some(feedback) = feedback {
            let (time, seq) = match metadata {
                Some(m) => (
                    match m.time {
                        DrmTime::Monotonic(d) => Some(d),
                        DrmTime::Realtime(_) => None,
                    },
                    m.sequence as u64,
                ),
                None => (None, self.captures.frames_drawn),
            };
            use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind;
            let vsync = if torn { Kind::empty() } else { Kind::Vsync };
            let direct = self.mon_by_output(&output).is_some_and(|m| self.monitors[m].direct.now);
            let copied = if direct { Kind::ZeroCopy } else { Kind::empty() };
            self.frame_presented(&output, feedback, time, seq, vsync | copied | Kind::HwClock | Kind::HwCompletion);
        }
        // The next frame, if one is wanted, is rendered at the end of this event-loop turn.
    }

    /// Called once per event-loop turn: draw if something changed and the output is free.
    pub fn udev_render(&mut self) {
        if !self.redraw {
            return;
        }
        // Check before taking: a failed match must not leave the backend taken.
        if !matches!(self.backend, Backend::Udev(_)) {
            return;
        }
        let Backend::Udev(mut u) = std::mem::take(&mut self.backend) else { unreachable!() };
        let active = u.session.is_active();
        let UdevData { gpu, others, .. } = &mut *u;
        let direct = self.config.direct_scanout;
        if let (true, Some(gpu)) = (active, gpu.as_mut()) {
            let mut waiting = false;
            for out in &mut gpu.outs {
                let second = gpu.second.as_mut().map(|r| (&gpu.gbm, r));
                waiting |= self.draw_out(out, direct, &mut gpu.renderer, second);
            }
            for other in others {
                for out in &mut other.outs {
                    let across = Some((&gpu.gbm, &mut other.renderer));
                    waiting |= self.draw_out(out, direct, &mut gpu.renderer, across);
                }
            }
            self.redraw = waiting;
            if std::mem::take(&mut self.animating) {
                // Drawn again once this frame is on screen.
                self.redraw = true;
            }
        }
        self.popups.cleanup();
        self.backend = Backend::Udev(u);
    }

    /// Draw what changed on one monitor with `renderer`; true when that has to wait for the last frame. `direct`: the
    /// picture of a program may go to it as it is, when there is nothing else to see (direct.rs). `across`: the
    /// buffers of the GPU that draws, and the GPU the monitor is on, when that is another one.
    fn draw_out(
        &mut self,
        out: &mut Out,
        mut direct: bool,
        renderer: &mut GlesRenderer,
        across: Option<(&GbmDevice<DrmDeviceFd>, &mut GlesRenderer)>,
    ) -> bool {
        if out.pending {
            return true;
        }
        let shows = |m: &crate::monitors::Monitor| Some(&m.output.name()) == out.mirrors.as_ref();
        let mirrored = self.monitors.iter().position(shows);
        let m = mirrored.or_else(|| self.mon_by_output(&out.output)).unwrap_or(0);
        // Off: the monitor gets no signal, so its light goes out too.
        if self.monitors.get(m).is_some_and(|m| !m.powered) {
            if !out.dark {
                match out.drm_output.with_compositor(DrmCompositor::clear) {
                    Ok(()) => out.dark = true,
                    Err(e) => tracing::warn!("turning {} off: {e}", out.output.name()),
                }
            }
            return false;
        }
        if std::mem::take(&mut out.dark) {
            out.drm_output.reset_buffers();
        }
        let began = Instant::now();
        let mut elements = self.frame_elements(renderer, m);
        let mut clear = self.tag_look().0;
        // (What moves by itself would be drawn as often as the monitor takes it.)
        let tearing = self.monitors.get(m).is_some_and(|m| m.tearing) && !self.animating && mirrored.is_none();
        out.drm_output.with_compositor(|c| c.surface().use_tearing(tearing));
        let started = Instant::now();
        direct &= mirrored.is_none() && across.is_none() && !self.is_locked() && self.covered(m);
        if let Some(numbers) = self.numbers_of(m).filter(|_| mirrored.is_none()) {
            let as_they_are = match (&numbers, picture_of(&out.output, clear)) {
                (Numbers::Light(light, [1.0, 1.0, 1.0]), Ok(p)) if direct => {
                    crate::direct::as_they_are(elements, light.white, p.size, p.scale)
                }
                _ => Err(elements),
            };
            direct = as_they_are.is_ok();
            elements = as_they_are.unwrap_or_else(|elements| {
                encoded(&mut out.encoder, renderer, &out.output, elements, &mut clear, &numbers)
            });
        } else {
            out.encoder = None;
        }
        if mirrored.is_none() {
            self.direct_hint(m, direct, out.takes.as_ref());
        }
        let mut flags = FrameFlags::ALLOW_CURSOR_PLANE_SCANOUT;
        if direct {
            // (Of any kind: a game's buffers are seldom just like those uwc draws in. And no overlay planes, for parts
            // of a picture: drivers get those wrong too often.)
            flags |= FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT_ANY;
        }
        if mirrored.is_some() {
            elements = match mirror_picture(out, renderer, &self.monitors[m].output, &elements, clear) {
                Ok(picture) => vec![UwcElement::Monitor(picture)],
                Err(e) => {
                    tracing::warn!("a picture of {} for {}: {e}", self.monitors[m].output.name(), out.output.name());
                    Vec::new()
                }
            };
            clear = [0.0, 0.0, 0.0, 1.0];
        }
        let drawn = match across {
            None => {
                let frame = out.drm_output.render_frame(renderer, &elements, clear, flags);
                let drawn = |f: RenderFrameResult<_, _, _>| {
                    (!f.is_empty).then_some(matches!(f.primary_element, PrimaryPlaneElement::Element(_)))
                };
                frame.map(drawn).map_err(|e| e.to_string()).map(|now| {
                    if let Some(now) = now.filter(|_| mirrored.is_none()) {
                        self.direct_now(m, now);
                    }
                    now.is_some()
                })
            }
            Some((gbm, shows)) => draw_across(out, renderer, gbm, shows, &elements, clear),
        };
        self.timing.draw.since(started);
        let ready = Instant::now();
        let queued = match drawn {
            Ok(true) => match out.drm_output.queue_frame(self.take_feedback(&out.output)) {
                Ok(()) => {
                    out.pending = true;
                    out.paced.queue(began, Instant::now(), crate::presentation::refresh_period(&out.output));
                    self.captures.frames_drawn += 1;
                    true
                }
                Err(e) => {
                    tracing::warn!("queue frame: {e}");
                    false
                }
            },
            Ok(false) => false,
            Err(e) => {
                tracing::warn!("render: {e}");
                false
            }
        };
        let output = out.output.clone();
        if queued {
            self.timing.queue.since(ready);
        }
        let straight = mirrored.is_none() && self.monitors.get(m).is_some_and(|m| m.direct.now);
        self.timing.slow(&output.name(), straight, [began, started, ready, Instant::now()]);
        if queued {
            self.send_frame_callbacks(&output);
        } else if mirrored.is_none() {
            // Nothing changed on screen: answer frame callbacks one refresh later.
            let refresh = output.current_mode().map(|m| m.refresh).unwrap_or(60_000).max(1000);
            let d = Duration::from_micros(1_000_000_000 / refresh as u64);
            let _ = self.loop_handle.insert_source(Timer::from_duration(d), move |_, _, state| {
                super::frame_done(state, &output);
                TimeoutAction::Drop
            });
        }
        false
    }

    /// Switched away from our VT: stop touching devices.
    fn udev_pause(&mut self) {
        let Some(u) = self.udev() else { return };
        tracing::info!("session paused");
        u.libinput.suspend();
        for gpu in u.cards_mut() {
            // Who comes next may not know about HDR. (With logind the card is gone already, and this is too late.)
            gpu.outs.iter().filter_map(|o| o.signal.as_ref().ok()).for_each(Signal::reset);
            gpu.manager.pause();
            for out in gpu.outs.iter_mut() {
                out.pending = false;
            }
        }
    }

    /// Back on our VT: take the devices again and redraw everything.
    fn udev_resume(&mut self) {
        let Some(u) = self.udev() else { return };
        tracing::info!("session resumed");
        if u.libinput.resume().is_err() {
            tracing::error!("libinput resume failed");
        }
        for gpu in u.cards_mut() {
            if let Err(e) = gpu.manager.activate(false) {
                tracing::error!("DRM activate: {e}");
            }
            for out in gpu.outs.iter_mut() {
                out.pending = false;
                if let Ok(signal) = &out.signal {
                    signal.reset();
                }
            }
        }
        self.monitors.iter_mut().for_each(|m| m.hdr = Default::default());
        // The GPU may have come back while we were away, and could not be opened then.
        let Some(u) = self.udev() else { return };
        if let (None, Some(path)) = (&u.gpu, u.primary.dev_path()) {
            let dev = u.primary.dev_id();
            self.udev_device_added(dev, &path);
        }
        // Monitors may have been plugged in.
        self.udev_scan_connectors();
        self.damage();
    }
}

/// How large the picture of an output is, upright.
fn picture_of(output: &Output, clear: [f32; 4]) -> Result<Picture, String> {
    let mode = output.current_mode().ok_or("it has no mode")?;
    let size = output.current_transform().transform_size(mode.size);
    Ok(Picture { size, scale: output.current_scale().fractional_scale(), clear })
}

/// The picture of monitor `of`, for an output that mirrors it.
fn mirror_picture(
    out: &mut Out,
    renderer: &mut GlesRenderer,
    of: &Output,
    elements: &[UwcElement],
    clear: [f32; 4],
) -> Result<Shown, String> {
    let picture = picture_of(of, clear)?;
    if !out.mirror.as_ref().is_some_and(|m| m.fits(picture)) {
        out.mirror = Some(Mirror::new(renderer, picture, Fourcc::Abgr8888)?);
    }
    let screen = picture_of(&out.output, clear)?.size;
    out.mirror.as_mut().unwrap().draw(renderer, elements, picture, screen)
}

/// The picture of a monitor in its own numbers, for a backend that puts it there.
pub fn encoded(
    encoder: &mut Option<Encoder>,
    renderer: &mut GlesRenderer,
    output: &Output,
    elements: Vec<UwcElement>,
    clear: &mut [f32; 4],
    numbers: &Numbers,
) -> Vec<UwcElement> {
    let mut draw = || {
        let picture = picture_of(output, *clear)?;
        if !encoder.as_ref().is_some_and(|e| e.fits(picture)) {
            *encoder = Some(Encoder::new(renderer, picture)?);
        }
        encoder.as_mut().unwrap().draw(renderer, &elements, picture, numbers)
    };
    match draw() {
        Ok(picture) => {
            *clear = [0.0, 0.0, 0.0, 1.0];
            vec![UwcElement::Monitor(picture)]
        }
        // The wrong colors are better than no picture.
        Err(e) => {
            tracing::warn!("the picture of {} in its own numbers: {e}", output.name());
            elements
        }
    }
}

/// Draw what changed with `renderer`, and have `shows`, the GPU the monitor is on, put it there; whether it did.
fn draw_across(
    out: &mut Out,
    renderer: &mut GlesRenderer,
    gbm: &GbmDevice<DrmDeviceFd>,
    shows: &mut GlesRenderer,
    elements: &[UwcElement],
    clear: [f32; 4],
) -> Result<bool, String> {
    let (picture, fine) = (picture_of(&out.output, clear)?, out.fine);
    if !out.across.as_ref().is_some_and(|a| a.fits(picture, fine)) {
        tracing::info!("output {} is on another GPU than the one that draws", out.output.name());
        out.across = Some(Across::new(renderer, gbm, shows, picture, fine)?);
    }
    let shown = [out.across.as_mut().unwrap().draw(renderer, shows, elements, picture)?];
    // No planes: there is one picture, and it is not in the memory of this card.
    let frame = out.drm_output.render_frame(shows, &shown, clear, FrameFlags::empty());
    frame.map(|f| !f.is_empty).map_err(|e| e.to_string())
}

fn gpu_driver(node: DrmNode) -> Option<String> {
    driver(node.dev_id()).ok().flatten().map(|d| d.to_string_lossy().into_owned())
}

fn is_nvidia(driver: Option<&str>) -> bool {
    driver.is_some_and(|d| d.starts_with("nvidia"))
}

/// What is wrong with an NVIDIA setup that cannot work, if anything. `modeset` is the content of
/// /sys/module/nvidia_drm/parameters/modeset (absent when nvidia_drm is not loaded).
fn nvidia_problem(driver: Option<&str>, modeset: Option<&str>) -> Option<String> {
    if !is_nvidia(driver) {
        return None;
    }
    const FIX: &str = "add `nvidia_drm.modeset=1 nvidia_drm.fbdev=1` to the kernel command line (or \
        `options nvidia_drm modeset=1 fbdev=1` in /etc/modprobe.d/nvidia.conf, then rebuild the initramfs) and reboot";
    match modeset.map(str::trim) {
        Some("Y") => None,
        Some(_) => Some(format!("the NVIDIA driver has kernel modesetting off; {FIX}")),
        None => Some(format!("the NVIDIA driver is loaded but nvidia_drm is not; {FIX}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_modeset_is_required() {
        assert_eq!(nvidia_problem(Some("amdgpu"), None), None);
        assert_eq!(nvidia_problem(Some("i915"), Some("N")), None);
        assert_eq!(nvidia_problem(None, None), None);
        assert_eq!(nvidia_problem(Some("nvidia"), Some("Y\n")), None);
        assert!(nvidia_problem(Some("nvidia"), Some("N\n")).unwrap().contains("nvidia_drm.modeset=1"));
        assert!(nvidia_problem(Some("nvidia"), None).unwrap().contains("nvidia_drm is not"));
        // nouveau is not the proprietary driver and needs none of this.
        assert_eq!(nvidia_problem(Some("nouveau"), None), None);
    }
}
