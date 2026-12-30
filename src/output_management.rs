//! zwlr-output-management-v1 (kanshi, wdisplays, bars' output widgets): every output is a head
//! with its modes and current state (one that is turned off too, so it can be turned on again); a
//! client builds a configuration (enable / disable heads, set mode, transform, scale, position) and
//! applies or tests it. Applying writes into the live monitor config and does what a config reload
//! does, so the same machinery runs. Only a real session has modes to change; turning the last output off
//! is refused. Where monitors end up is monitors.rs's say: overlapping ones are pushed apart.

use smithay::{
    output::{Mode, Output},
    reexports::{
        wayland_protocols_wlr::output_management::v1::server::{
            zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
            zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
            zwlr_output_head_v1::{self, AdaptiveSyncState, ZwlrOutputHeadV1},
            zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
            zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
        },
        wayland_server::{
            protocol::wl_output, Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
        },
    },
    utils::Transform,
};

use crate::{
    config::{Identity, Vrr},
    state::Uwc,
};

/// What clients set about the outputs.
#[derive(Default)]
pub struct Outputs {
    /// zwlr-output-management-v1 (kanshi, wdisplays).
    pub management: OutputManagement,
    /// zwlr-output-power-management-v1 (swayidle): the objects there are, with the name of the output each is about.
    pub powers: Vec<(crate::output_power::ZwlrOutputPowerV1, String)>,
    /// The color ramps (gamma.rs).
    pub gamma: Vec<crate::gamma::Control>,
}

const MANAGER_VERSION: u32 = 4;

pub fn create_global(dh: &DisplayHandle) {
    dh.create_global::<Uwc, ZwlrOutputManagerV1, ()>(MANAGER_VERSION, ());
}

/// What one head of a pending configuration says.
#[derive(Debug, Clone)]
pub struct HeadConfig {
    monitor: String,
    enabled: bool,
    mode: Option<(i32, i32, i32)>,
    transform: Option<Transform>,
    scale: Option<f64>,
    position: Option<(i32, i32)>,
    vrr: Option<Vrr>,
}

/// The manager state: the bound managers and the head objects each was told about.
#[derive(Default)]
pub struct OutputManagement {
    managers: Vec<ZwlrOutputManagerV1>,
    heads: Vec<HeadState>,
    /// The outputs as of the last `done`.
    shown: Vec<(String, HeadInfo)>,
    serial: u32,
}

/// What a manager's client knows about one output.
struct HeadState {
    manager: ZwlrOutputManagerV1,
    name: String,
    head: ZwlrOutputHeadV1,
    modes: Vec<(Mode, ZwlrOutputModeV1)>,
    sent: Option<HeadInfo>,
}

/// The part of an output's state that changes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct HeadInfo {
    /// `None` when the output is off.
    position: Option<(i32, i32)>,
    mode: Option<Mode>,
    transform: Transform,
    scale: f64,
    /// Always a variable refresh rate. The protocol has no word for "only with a fullscreen window".
    vrr: bool,
}

/// The output name a head resource stands for.
struct HeadData {
    monitor: String,
}

/// The mode a mode resource stands for, as (w, h, refresh mHz).
struct ModeData {
    size: (i32, i32),
    refresh: i32,
}

/// The heads of a pending configuration, shared with its configuration heads.
#[derive(Default)]
struct ConfigData {
    heads: std::sync::Arc<std::sync::Mutex<Vec<HeadConfig>>>,
}

/// Which entry of the configuration a configuration head stands for.
struct ConfigHeadData {
    heads: std::sync::Arc<std::sync::Mutex<Vec<HeadConfig>>>,
    index: usize,
}

impl OutputManagement {
    /// Tell every bound manager what changed since it was last told, with a new serial; nothing if nothing did
    /// (a client that applies a configuration whenever it hears `done` must not go round in circles).
    /// Called after any change to the outputs.
    pub fn refresh(&mut self, state: &mut Uwc) {
        let info = |o: &Output, position| HeadInfo {
            position,
            mode: o.current_mode(),
            transform: o.current_transform(),
            scale: o.current_scale().fractional_scale(),
            vrr: state.vrr_of(&o.name()) == Vrr::On,
        };
        let on = state.monitors.iter().map(|m| {
            let at = m.origin.to_i32_round::<i32>();
            (&m.output, info(&m.output, Some((at.x, at.y))))
        });
        // (There is no word for mirroring: turned on, such an output is a monitor of its own.)
        let off = state.away.off.iter().chain(state.away.mirrors.iter().map(|(o, _)| o));
        let outputs: Vec<(&Output, HeadInfo)> = on.chain(off.map(|o| (o, info(o, None)))).collect();
        self.managers.retain(Resource::is_alive);
        self.heads.retain(|h| {
            // The same output with other modes is another display: a new head.
            let still = outputs.iter().any(|(o, _)| {
                o.name() == h.name && o.modes().iter().eq(h.modes.iter().map(|(m, _)| m)) && h.manager.is_alive()
            });
            if !still {
                h.modes.iter().for_each(|(_, m)| m.finished());
                h.head.finished();
            }
            still
        });
        let mut changed: Vec<ZwlrOutputManagerV1> = Vec::new();
        for manager in &self.managers {
            let mut news = false;
            for (output, now) in &outputs {
                let mine = |h: &HeadState| h.manager == *manager && h.name == output.name();
                let i = self.heads.iter().position(mine).or_else(|| {
                    self.heads.push(new_head(&state.display_handle, manager, output)?);
                    Some(self.heads.len() - 1)
                });
                let Some(h) = i.map(|i| &mut self.heads[i]) else { continue };
                if h.sent != Some(*now) {
                    h.send(now);
                    news = true;
                }
            }
            if news {
                changed.push(manager.clone());
            }
        }
        // An output that went is news as well, so everyone hears `done` when there is any.
        let shown: Vec<(String, HeadInfo)> = outputs.iter().map(|(o, i)| (o.name(), *i)).collect();
        if shown != self.shown {
            self.shown = shown;
            changed = self.managers.clone();
        }
        if !changed.is_empty() {
            self.serial = self.serial.wrapping_add(1).max(1);
            changed.iter().for_each(|m| m.done(self.serial));
        }
    }
}

/// A head for `output`, introduced to the manager's client: what the output is and its modes.
fn new_head(dh: &DisplayHandle, manager: &ZwlrOutputManagerV1, output: &Output) -> Option<HeadState> {
    let client = dh.get_client(manager.id()).ok()?;
    let version = MANAGER_VERSION.min(manager.version());
    let name = output.name();
    let head = client
        .create_resource::<ZwlrOutputHeadV1, HeadData, Uwc>(dh, version, HeadData { monitor: name.clone() })
        .ok()?;
    manager.head(&head);
    let p = output.physical_properties();
    head.name(name.clone());
    head.description(output.description());
    head.physical_size(p.size.w, p.size.h);
    if version >= 2 {
        head.make(p.make.clone());
        head.model(p.model);
        head.serial_number(output.user_data().get::<Identity>().map(|i| i.serial.clone()).unwrap_or_default());
    }
    let mut modes = Vec::new();
    for mode in output.modes() {
        let data = ModeData { size: (mode.size.w, mode.size.h), refresh: mode.refresh };
        let m = client.create_resource::<ZwlrOutputModeV1, ModeData, Uwc>(dh, version.min(3), data).ok()?;
        head.mode(&m);
        m.size(mode.size.w, mode.size.h);
        m.refresh(mode.refresh);
        if Some(mode) == output.preferred_mode() {
            m.preferred();
        }
        modes.push((mode, m));
    }
    Some(HeadState { manager: manager.clone(), name, head, modes, sent: None })
}

impl HeadState {
    fn send(&mut self, now: &HeadInfo) {
        self.head.enabled(now.position.is_some() as i32);
        if let Some((x, y)) = now.position {
            if let Some((_, m)) = self.modes.iter().find(|(m, _)| Some(*m) == now.mode) {
                self.head.current_mode(m);
            }
            self.head.position(x, y);
            self.head.transform(wl_output::Transform::from(now.transform));
            self.head.scale(now.scale);
            if self.head.version() >= zwlr_output_head_v1::EVT_ADAPTIVE_SYNC_SINCE {
                self.head.adaptive_sync(if now.vrr { AdaptiveSyncState::Enabled } else { AdaptiveSyncState::Disabled });
            }
        }
        self.sent = Some(*now);
    }
}

/// Tell the bound managers about the outputs as they are now.
/// A free function so `Uwc` methods can call it on themselves.
pub fn refresh(state: &mut Uwc) {
    let mut om = std::mem::take(&mut state.outputs.management);
    om.refresh(state);
    state.outputs.management = om;
}

impl Uwc {
    /// IPC `mode` / `scale` / `position` / `vrr`: change one output's video mode (w, h and a refresh rate in Hz,
    /// else the fastest of that size), scale, place and/or variable refresh rate, through the same path a client's output-management apply
    /// takes.
    pub fn output_set(
        &mut self,
        name: &str,
        mode: Option<(i32, i32, Option<f64>)>,
        scale: Option<f64>,
        position: Option<(i32, i32)>,
        vrr: Option<Vrr>,
    ) -> Result<(), String> {
        let Some(mon) = self.monitors.iter().find(|m| m.output.name() == name) else {
            if let Some((_, of)) = self.away.mirrors.iter().find(|(o, _)| o.name() == name) {
                return Err(format!("`{name}` mirrors `{of}`"));
            }
            return Err(format!("no output `{name}`"));
        };
        let mode = match mode {
            None => None,
            Some((w, h, hz)) => {
                let of_size = mon.output.modes().into_iter().filter(|m| m.size.w == w && m.size.h == h);
                let best = match hz {
                    Some(hz) => of_size.min_by_key(|m| (m.refresh as f64 - hz * 1000.0).abs() as i64),
                    None => of_size.max_by_key(|m| m.refresh),
                };
                Some(best.map(|m| (w, h, m.refresh)).ok_or_else(|| format!("`{name}` has no {w}x{h} mode"))?)
            }
        };
        let head = HeadConfig { monitor: name.to_string(), enabled: true, mode, transform: None, scale, position, vrr };
        if self.output_management_apply(&[head], true) {
            Ok(())
        } else {
            Err("this backend cannot change modes (only a real session can)".into())
        }
    }

    /// Apply (or test) a configuration a client built over zwlr-output-management: the entries become the
    /// live monitor config (until the next reload, like IPC `set`), then the backend and the layout follow it as
    /// after a config reload. There are modes to set in a real session only, and a nested one cannot turn its
    /// only output off.
    pub fn output_management_apply(&mut self, heads: &[HeadConfig], apply: bool) -> bool {
        use crate::{backend::Backend, monitors::FAR};
        // Something has to stay on: an entry, or a monitor no entry speaks of.
        let stays = |m: &crate::monitors::Monitor| !heads.iter().any(|h| h.monitor == m.output.name());
        if heads.is_empty() || !(heads.iter().any(|h| h.enabled) || self.monitors.iter().any(stays)) {
            return false;
        }
        let (real, nested) = (
            matches!(self.backend, Backend::Udev(_)),
            !matches!(self.backend, Backend::Udev(_) | Backend::Headless(_)),
        );
        for h in heads {
            if nested && !h.enabled {
                return false;
            }
            // A client picks the numbers: keep them to what a display can be.
            if let Some((w, hh, r)) = h.mode {
                if !(1..=16384).contains(&w) || !(1..=16384).contains(&hh) || !(0..=1_000_000).contains(&r) {
                    return false;
                }
                // Naming the mode it has is fine anywhere (kanshi and wdisplays always name one).
                let has = |o: &Output| {
                    o.name() == h.monitor
                        && o.current_mode().is_some_and(|m| m.size == (w, hh).into() && m.refresh == r)
                };
                let away = self.away.off.iter().chain(self.away.mirrors.iter().map(|(o, _)| o));
                let mut outputs = self.monitors.iter().map(|m| &m.output).chain(away);
                if !real && !outputs.any(has) {
                    return false;
                }
            }
            if h.scale.is_some_and(|s| !(0.1..=10.0).contains(&s)) {
                return false;
            }
            if h.position.is_some_and(|(x, y)| !(-FAR..=FAR).contains(&x) || !(-FAR..=FAR).contains(&y)) {
                return false;
            }
        }
        if !apply {
            return true;
        }
        for h in heads {
            let mirrors = self.away.mirrors.iter().any(|(o, _)| o.name() == h.monitor);
            // It was listed as one that is off, so this is how it was.
            if mirrors && !h.enabled {
                continue;
            }
            let c = self.config.monitors.get_mut(&h.monitor);
            c.off = !h.enabled;
            if mirrors {
                c.mirror = None;
            }
            c.mode = h.mode.map(|(w, hh, r)| (w, hh, Some(r as f64 / 1000.0))).or(c.mode);
            c.scale = h.scale.or(c.scale);
            c.transform = h.transform.or(c.transform);
            c.position = h.position.or(c.position);
            c.vrr = h.vrr.unwrap_or(c.vrr);
        }
        if nested {
            for h in heads {
                if let Some(o) = self.monitors.iter().map(|m| m.output.clone()).find(|o| o.name() == h.monitor) {
                    self.set_output_state(&o, h.scale, h.transform);
                }
            }
        }
        self.monitor_config_changed();
        true
    }

    /// Nested, the scale is all that the config has a say in.
    pub fn nested_scale(&mut self) {
        if !matches!(self.backend, crate::backend::Backend::Winit(_)) {
            return;
        }
        for o in self.monitors.iter().map(|m| m.output.clone()).collect::<Vec<_>>() {
            let c = self.config.monitors.get(&o.name());
            self.set_output_state(&o, Some(c.and_then(|c| c.scale).unwrap_or(1.0)), None);
        }
    }

    /// `config.monitors` was changed while running: set up what is different.
    pub fn monitor_config_changed(&mut self) {
        self.backend.config_changed(&self.config);
        self.udev_scan_connectors();
        self.headless_outputs();
        self.nested_scale();
        self.monitors_changed();
    }
}

impl GlobalDispatch<ZwlrOutputManagerV1, (), Uwc> for Uwc {
    fn can_view(client: Client, _: &()) -> bool {
        !crate::sandbox::is_sandboxed(&client)
    }

    fn bind(
        state: &mut Uwc,
        _: &DisplayHandle,
        _: &Client,
        manager: New<ZwlrOutputManagerV1>,
        _: &(),
        data_init: &mut DataInit<'_, Uwc>,
    ) {
        let manager = data_init.init(manager, ());
        if state.monitors.is_empty() && state.away.off.is_empty() {
            manager.done(state.outputs.management.serial);
        }
        state.outputs.management.managers.push(manager);
        refresh(state);
    }
}

impl Dispatch<ZwlrOutputManagerV1, (), Uwc> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        manager: &ZwlrOutputManagerV1,
        request: zwlr_output_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Uwc>,
    ) {
        match request {
            zwlr_output_manager_v1::Request::CreateConfiguration { id, serial: _ } => {
                data_init.init(id, ConfigData::default());
            }
            zwlr_output_manager_v1::Request::Stop => {
                manager.finished();
                state.outputs.management.managers.retain(|m| m != manager);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputHeadV1, HeadData, Uwc> for Uwc {
    fn request(
        _: &mut Uwc,
        _: &Client,
        _: &ZwlrOutputHeadV1,
        _: zwlr_output_head_v1::Request,
        _: &HeadData,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Uwc>,
    ) {
    }
}

impl Dispatch<ZwlrOutputModeV1, ModeData, Uwc> for Uwc {
    fn request(
        _: &mut Uwc,
        _: &Client,
        _: &ZwlrOutputModeV1,
        _: zwlr_output_mode_v1::Request,
        _: &ModeData,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Uwc>,
    ) {
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, ConfigData, Uwc> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        config: &ZwlrOutputConfigurationV1,
        request: zwlr_output_configuration_v1::Request,
        data: &ConfigData,
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Uwc>,
    ) {
        match request {
            zwlr_output_configuration_v1::Request::EnableHead { id, head } => {
                let Some(hd) = head.data::<HeadData>() else { return };
                let mut heads = data.heads.lock().unwrap();
                heads.push(HeadConfig {
                    monitor: hd.monitor.clone(),
                    enabled: true,
                    mode: None,
                    transform: None,
                    scale: None,
                    position: None,
                    vrr: None,
                });
                data_init.init(id, ConfigHeadData { heads: data.heads.clone(), index: heads.len() - 1 });
            }
            zwlr_output_configuration_v1::Request::DisableHead { head } => {
                let Some(hd) = head.data::<HeadData>() else { return };
                data.heads.lock().unwrap().push(HeadConfig {
                    monitor: hd.monitor.clone(),
                    enabled: false,
                    mode: None,
                    transform: None,
                    scale: None,
                    position: None,
                    vrr: None,
                });
            }
            zwlr_output_configuration_v1::Request::Test => {
                let heads = data.heads.lock().unwrap().clone();
                if state.output_management_apply(&heads, false) {
                    config.succeeded();
                } else {
                    config.failed();
                }
            }
            zwlr_output_configuration_v1::Request::Apply => {
                let heads = data.heads.lock().unwrap().clone();
                if state.output_management_apply(&heads, true) {
                    config.succeeded();
                } else {
                    config.failed();
                }
            }
            zwlr_output_configuration_v1::Request::Destroy => {}
            _ => unreachable!(),
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, ConfigHeadData, Uwc> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        _: &ZwlrOutputConfigurationHeadV1,
        request: zwlr_output_configuration_head_v1::Request,
        data: &ConfigHeadData,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Uwc>,
    ) {
        let mut heads = data.heads.lock().unwrap();
        match request {
            zwlr_output_configuration_head_v1::Request::SetMode { mode } => {
                if let Some(md) = mode.data::<ModeData>() {
                    if let Some(entry) = heads.get_mut(data.index) {
                        entry.mode = Some((md.size.0, md.size.1, md.refresh));
                    }
                }
            }
            zwlr_output_configuration_head_v1::Request::SetCustomMode { width, height, refresh } => {
                if let Some(entry) = heads.get_mut(data.index) {
                    entry.mode = Some((width, height, refresh));
                }
            }
            zwlr_output_configuration_head_v1::Request::SetPosition { x, y } => {
                if let Some(entry) = heads.get_mut(data.index) {
                    entry.position = Some((x, y));
                }
            }
            zwlr_output_configuration_head_v1::Request::SetTransform { transform } => {
                if let WEnum::Value(t) = transform {
                    if let Some(entry) = heads.get_mut(data.index) {
                        entry.transform = Some(t.into());
                    }
                }
            }
            zwlr_output_configuration_head_v1::Request::SetScale { scale } => {
                if let Some(entry) = heads.get_mut(data.index) {
                    entry.scale = Some(scale);
                }
            }
            zwlr_output_configuration_head_v1::Request::SetAdaptiveSync { state: sync } => {
                if let (WEnum::Value(sync), Some(entry)) = (sync, heads.get_mut(data.index)) {
                    entry.vrr = Some(match (sync, state.vrr_of(&entry.monitor)) {
                        (AdaptiveSyncState::Enabled, _) => Vrr::On,
                        // It was told "disabled", so it changes nothing.
                        (_, Vrr::Fullscreen) => Vrr::Fullscreen,
                        _ => Vrr::Off,
                    });
                }
            }
            _ => unreachable!(),
        }
    }
}
