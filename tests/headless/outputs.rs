//! A client that arranges outputs (what wdisplays, wlr-randr and kanshi are), and that also listens to what
//! wl_output and xdg-output say about where they are.

use super::*;
use wayland_client::protocol::wl_output;
use wayland_protocols::xdg::xdg_output::zv1::client::{zxdg_output_manager_v1, zxdg_output_v1};
use wayland_protocols_wlr::output_management::v1::client::{
    zwlr_output_configuration_head_v1 as chead, zwlr_output_configuration_v1 as config, zwlr_output_head_v1 as head,
    zwlr_output_manager_v1 as manager, zwlr_output_mode_v1 as mode,
};

#[derive(Debug, Clone, Default)]
pub struct Head {
    pub name: String,
    pub enabled: bool,
    pub position: (i32, i32),
    pub scale: f64,
    pub finished: bool,
    pub modes: Vec<mode::ZwlrOutputModeV1>,
    pub adaptive_sync: bool,
}

#[derive(Default)]
pub struct State {
    pub heads: Vec<(Option<head::ZwlrOutputHeadV1>, Head)>,
    pub serial: u32,
    pub dones: u32,
    pub result: Option<bool>,
    /// By wl_output name: the position in wl_output.geometry and xdg_output.logical_position / _size.
    pub geometry: std::collections::HashMap<u32, (i32, i32)>,
    pub logical: std::collections::HashMap<u32, (i32, i32, i32, i32)>,
}

/// One output's entry in a configuration.
#[derive(Default, Clone)]
pub struct Want {
    pub name: &'static str,
    pub off: bool,
    pub at: Option<(i32, i32)>,
    pub scale: Option<f64>,
    pub vrr: Option<bool>,
}

pub struct Arranger {
    queue: EventQueue<State>,
    pub state: State,
    manager: manager::ZwlrOutputManagerV1,
}

impl Arranger {
    pub fn new(uwc: &Uwc) -> Arranger {
        let conn = Connection::from_socket(UnixStream::connect(uwc.dir.join(&uwc.display)).unwrap()).unwrap();
        let (globals, queue) = registry_queue_init::<State>(&conn).unwrap();
        let qh = queue.handle();
        let xdg: zxdg_output_manager_v1::ZxdgOutputManagerV1 = globals.bind(&qh, 1..=3, ()).unwrap();
        for g in globals.contents().clone_list() {
            if g.interface == "wl_output" {
                let o: wl_output::WlOutput = globals.registry().bind(g.name, 4, &qh, g.name);
                xdg.get_xdg_output(&o, &qh, g.name);
            }
        }
        let manager = globals.bind(&qh, 1..=4, ()).unwrap();
        let mut a = Arranger { queue, state: State::default(), manager };
        a.sync();
        a.sync();
        a
    }

    pub fn sync(&mut self) {
        self.queue.roundtrip(&mut self.state).unwrap();
    }

    /// The live head of output `name`.
    pub fn head(&self, name: &str) -> &Head {
        let mut live = self.state.heads.iter().map(|(_, h)| h).filter(|h| h.name == name && !h.finished);
        live.next().unwrap_or_else(|| panic!("no head {name}"))
    }

    /// Apply (or only test) a configuration; naming each output's first mode, as real clients do.
    pub fn configure(&mut self, test: bool, wants: &[Want]) -> bool {
        let qh = self.queue.handle();
        let c = self.manager.create_configuration(self.state.serial, &qh, ());
        for w in wants {
            let (h, info) =
                self.state.heads.iter().find(|(_, h)| h.name == w.name && !h.finished).expect("a head to set up");
            let h = h.as_ref().unwrap();
            if w.off {
                c.disable_head(h);
                continue;
            }
            let ch = c.enable_head(h, &qh, ());
            ch.set_mode(&info.modes[0]);
            if let Some((x, y)) = w.at {
                ch.set_position(x, y);
            }
            if let Some(s) = w.scale {
                ch.set_scale(s);
            }
            if let Some(on) = w.vrr {
                use head::AdaptiveSyncState::{Disabled, Enabled};
                ch.set_adaptive_sync(if on { Enabled } else { Disabled });
            }
        }
        self.state.result = None;
        if test {
            c.test();
        } else {
            c.apply();
        }
        self.sync();
        self.state.result.expect("the configuration was answered")
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

macro_rules! on {
    ($t:ty, $d:ty, |$s:ident, $o:ident, $e:ident, $u:ident| $body:block $(, $child:item)?) => {
        impl Dispatch<$t, $d> for State {
            fn event($s: &mut Self, $o: &$t, $e: <$t as Proxy>::Event, $u: &$d, _: &Connection, _: &QueueHandle<Self>) $body
            $($child)?
        }
    };
}

impl Dispatch<manager::ZwlrOutputManagerV1, ()> for State {
    fn event(
        s: &mut Self,
        _: &manager::ZwlrOutputManagerV1,
        e: manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            manager::Event::Head { head } => s.heads.push((Some(head), Head::default())),
            manager::Event::Done { serial } => {
                s.serial = serial;
                s.dones += 1;
            }
            _ => {}
        }
    }
    wayland_client::event_created_child!(State, manager::ZwlrOutputManagerV1, [
        manager::EVT_HEAD_OPCODE => (head::ZwlrOutputHeadV1, ()),
    ]);
}

impl Dispatch<head::ZwlrOutputHeadV1, ()> for State {
    fn event(s: &mut Self, o: &head::ZwlrOutputHeadV1, e: head::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        let (_, h) = s.heads.iter_mut().find(|(x, _)| x.as_ref() == Some(o)).expect("an announced head");
        match e {
            head::Event::Name { name } => h.name = name,
            head::Event::Enabled { enabled } => h.enabled = enabled != 0,
            head::Event::Position { x, y } => h.position = (x, y),
            head::Event::Scale { scale } => h.scale = scale,
            head::Event::Mode { mode } => h.modes.push(mode),
            head::Event::Finished => h.finished = true,
            head::Event::AdaptiveSync { state } => {
                h.adaptive_sync = state == wayland_client::WEnum::Value(head::AdaptiveSyncState::Enabled);
            }
            _ => {}
        }
    }
    wayland_client::event_created_child!(State, head::ZwlrOutputHeadV1, [
        head::EVT_MODE_OPCODE => (mode::ZwlrOutputModeV1, ()),
    ]);
}

on!(mode::ZwlrOutputModeV1, (), |_s, _o, _e, _u| {});
on!(chead::ZwlrOutputConfigurationHeadV1, (), |_s, _o, _e, _u| {});
on!(zxdg_output_manager_v1::ZxdgOutputManagerV1, (), |_s, _o, _e, _u| {});
on!(config::ZwlrOutputConfigurationV1, (), |s, _o, e, _u| {
    s.result = Some(matches!(e, config::Event::Succeeded));
});
on!(wl_output::WlOutput, u32, |s, _o, e, u| {
    if let wl_output::Event::Geometry { x, y, .. } = e {
        s.geometry.insert(*u, (x, y));
    }
});
on!(zxdg_output_v1::ZxdgOutputV1, u32, |s, _o, e, u| {
    let l = s.logical.entry(*u).or_default();
    match e {
        zxdg_output_v1::Event::LogicalPosition { x, y } => (l.0, l.1) = (x, y),
        zxdg_output_v1::Event::LogicalSize { width, height } => (l.2, l.3) = (width, height),
        _ => {}
    }
});
