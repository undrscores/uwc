//! zwlr-output-power-management-v1 (swayidle and friends): a client can turn a monitor off and on again. One that
//! is off gets no signal, so its light goes out too (nested: it is blank), and nothing is drawn or captured from it.
//! Turning it on again is the idle daemon's job (it sees input through ext-idle-notify); IPC `dpms` does the same.

pub use smithay::reexports::wayland_protocols_wlr::output_power_management::v1::server::zwlr_output_power_v1::ZwlrOutputPowerV1;
use smithay::{
    output::Output,
    reexports::{
        wayland_protocols_wlr::output_power_management::v1::server::{
            zwlr_output_power_manager_v1::{self, ZwlrOutputPowerManagerV1},
            zwlr_output_power_v1::{self, Mode},
        },
        wayland_server::{
            backend::ClientId, Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
        },
    },
};

use crate::state::Uwc;

fn mode(on: bool) -> Mode {
    if on {
        Mode::On
    } else {
        Mode::Off
    }
}

impl Uwc {
    pub fn output_power_new(dh: &DisplayHandle) {
        dh.create_global::<Uwc, ZwlrOutputPowerManagerV1, ()>(1, ());
    }

    /// Turn monitor `m` on or off, and tell the clients that want to know.
    pub fn set_powered(&mut self, m: usize, on: bool) {
        let Some(m) = self.monitors.get_mut(m).filter(|m| m.powered != on) else { return };
        m.powered = on;
        let name = m.output.name();
        for (p, _) in self.outputs.powers.iter().filter(|(_, n)| *n == name) {
            p.mode(mode(on));
        }
        if !on {
            // It draws no more frames, so what was on it is not told that way.
            self.pace_slowly();
        }
        self.damage();
    }

    /// The output is gone.
    pub fn output_power_forget(&mut self, output: &str) {
        self.outputs.powers.retain(|(p, name)| {
            if name == output {
                p.failed();
            }
            name != output
        });
    }
}

impl GlobalDispatch<ZwlrOutputPowerManagerV1, ()> for Uwc {
    fn can_view(client: Client, _: &()) -> bool {
        !crate::sandbox::is_sandboxed(&client)
    }

    fn bind(
        _: &mut Uwc,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ZwlrOutputPowerManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Uwc>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<ZwlrOutputPowerManagerV1, ()> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        _: &ZwlrOutputPowerManagerV1,
        request: zwlr_output_power_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Uwc>,
    ) {
        let zwlr_output_power_manager_v1::Request::GetOutputPower { id, output } = request else { return };
        let power = init.init(id, ());
        match Output::from_resource(&output).and_then(|o| state.mon_by_output(&o)) {
            Some(m) => {
                power.mode(mode(state.monitors[m].powered));
                state.outputs.powers.push((power, state.monitors[m].output.name()));
            }
            None => power.failed(),
        }
    }
}

impl Dispatch<ZwlrOutputPowerV1, ()> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        power: &ZwlrOutputPowerV1,
        request: zwlr_output_power_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Uwc>,
    ) {
        let zwlr_output_power_v1::Request::SetMode { mode } = request else { return };
        let WEnum::Value(mode) = mode else {
            power.post_error(zwlr_output_power_v1::Error::InvalidMode, "no such power mode");
            return;
        };
        let Some((_, name)) = state.outputs.powers.iter().find(|(p, _)| p == power) else { return };
        if let Some(m) = state.monitors.iter().position(|m| m.output.name() == *name) {
            state.set_powered(m, mode == Mode::On);
        }
    }

    fn destroyed(state: &mut Uwc, _: ClientId, power: &ZwlrOutputPowerV1, _: &()) {
        state.outputs.powers.retain(|(p, _)| p != power);
    }
}
