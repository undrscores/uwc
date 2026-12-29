//! A client that sets color ramps (gammastep) and turns outputs off and on (swayidle's wlopm).

use super::*;
use wayland_client::protocol::wl_output;
use wayland_protocols_wlr::{
    gamma_control::v1::client::{zwlr_gamma_control_manager_v1 as gammas, zwlr_gamma_control_v1 as gamma},
    output_power_management::v1::client::{zwlr_output_power_manager_v1 as powers, zwlr_output_power_v1 as power},
};

#[derive(Default)]
pub struct State {
    pub size: Option<u32>,
    pub failed: usize,
    pub power: Vec<bool>,
    pub power_failed: usize,
}

pub struct Lights {
    pub queue: EventQueue<State>,
    pub state: State,
    pub outputs: Vec<wl_output::WlOutput>,
    gammas: gammas::ZwlrGammaControlManagerV1,
    powers: powers::ZwlrOutputPowerManagerV1,
}

impl Lights {
    pub fn new(uwc: &Uwc) -> Lights {
        let conn = Connection::from_socket(UnixStream::connect(uwc.dir.join(&uwc.display)).unwrap()).unwrap();
        let (globals, queue) = registry_queue_init::<State>(&conn).unwrap();
        let qh = queue.handle();
        let outputs = globals.contents().clone_list().into_iter().filter(|g| g.interface == "wl_output");
        let outputs = outputs.map(|g| globals.registry().bind(g.name, 4, &qh, ())).collect();
        let (gammas, powers) = (globals.bind(&qh, 1..=1, ()).unwrap(), globals.bind(&qh, 1..=1, ()).unwrap());
        Lights { queue, state: State::default(), outputs, gammas, powers }
    }

    pub fn sync(&mut self) {
        self.queue.roundtrip(&mut self.state).unwrap();
    }

    pub fn gamma(&mut self, output: usize) -> gamma::ZwlrGammaControlV1 {
        let g = self.gammas.get_gamma_control(&self.outputs[output], &self.queue.handle(), ());
        self.sync();
        g
    }

    pub fn power(&mut self, output: usize) -> power::ZwlrOutputPowerV1 {
        let p = self.powers.get_output_power(&self.outputs[output], &self.queue.handle(), ());
        self.sync();
        p
    }
}

/// Ramps of 256 entries that end at these parts of full red, green and blue.
pub fn ramps(white: [f64; 3]) -> Vec<u8> {
    let one = |w: f64| (0..256).map(move |i| (i as f64 / 255.0 * w * 65535.0) as u16);
    white.into_iter().flat_map(one).flat_map(u16::to_ne_bytes).collect()
}

pub fn file(uwc: &Uwc, bytes: &[u8]) -> std::fs::File {
    let path = uwc.dir.join("ramps");
    std::fs::write(&path, bytes).unwrap();
    std::fs::File::open(path).unwrap()
}

pub use power::Mode;

macro_rules! on {
    ($t:ty, |$s:ident, $e:ident| $body:expr) => {
        impl Dispatch<$t, ()> for State {
            fn event($s: &mut Self, _: &$t, $e: <$t as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
                $body
            }
        }
    };
}
on!(wl_output::WlOutput, |_s, _e| {});
on!(gammas::ZwlrGammaControlManagerV1, |_s, _e| {});
on!(powers::ZwlrOutputPowerManagerV1, |_s, _e| {});
on!(gamma::ZwlrGammaControlV1, |s, e| match e {
    gamma::Event::GammaSize { size } => s.size = Some(size),
    gamma::Event::Failed => s.failed += 1,
    _ => {}
});
on!(power::ZwlrOutputPowerV1, |s, e| match e {
    power::Event::Mode { mode } => s.power.push(mode == wayland_client::WEnum::Value(Mode::On)),
    power::Event::Failed => s.power_failed += 1,
    _ => {}
});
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
