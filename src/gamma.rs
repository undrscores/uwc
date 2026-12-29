//! wlr-gamma-control-v1: a night light (gammastep, wlsunset, ...) sets the color ramps of an output. One client at a
//! time per output; when it goes, the colors are normal again. The ramps are the display hardware's, so captures
//! do not have the tint, and it costs nothing to draw. A nested uwc has no such hardware and says so.

use std::os::{fd::OwnedFd, unix::fs::FileExt};

use smithay::{
    output::Output,
    reexports::{
        wayland_protocols_wlr::gamma_control::v1::server::{
            zwlr_gamma_control_manager_v1::{self, ZwlrGammaControlManagerV1},
            zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
        },
        wayland_server::{backend::ClientId, Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource},
    },
};

use crate::state::Uwc;

/// The control of one output that is in effect.
pub struct Control {
    resource: ZwlrGammaControlV1,
    output: String,
    /// Entries in each of the three ramps.
    size: usize,
    /// Red, then green, then blue; None until the client sets them.
    ramps: Option<Vec<u16>>,
}

impl Uwc {
    pub fn gamma_new(dh: &DisplayHandle) {
        dh.create_global::<Uwc, ZwlrGammaControlManagerV1, ()>(1, ());
    }

    /// The white of an output as a night light makes it: how much of its red, green and blue is left (0-1).
    pub fn white_point(&self, output: &str) -> Option<[f64; 3]> {
        let c = self.outputs.gamma.iter().find(|c| c.output == output)?;
        let ramps = c.ramps.as_ref()?;
        Some(std::array::from_fn(|i| ramps[(i + 1) * c.size - 1] as f64 / u16::MAX as f64))
    }

    /// Set the color ramps of an output. In HDR mode its numbers are amounts of light, which ramps would spoil: there
    /// the picture is made warmer itself (hdr.rs).
    fn set_ramps(&mut self, output: &str, ramps: Option<&[u16]>) -> bool {
        let hdr = self.monitors.iter().any(|m| m.output.name() == output && m.hdr.on.is_some());
        if hdr {
            self.damage();
        }
        self.backend.set_gamma(output, ramps.filter(|_| !hdr))
    }

    /// The output came (back), or its hardware lost what it was told: set its ramps again.
    pub fn gamma_restore(&mut self, output: &str) {
        let Some(i) = self.outputs.gamma.iter().position(|c| c.output == output) else {
            self.set_ramps(output, None);
            return;
        };
        let c = &self.outputs.gamma[i];
        let (size, ramps) = (c.size, c.ramps.clone());
        if self.backend.gamma_size(output) != Some(size) || ramps.is_some_and(|r| !self.set_ramps(output, Some(&r))) {
            self.outputs.gamma.remove(i).resource.failed();
        }
    }

    /// The output is gone: so is the control over it.
    pub fn gamma_forget(&mut self, output: &str) {
        self.outputs.gamma.retain(|c| {
            if c.output == output {
                c.resource.failed();
            }
            c.output != output
        });
    }
}

/// The three ramps in `fd`; None when it does not hold exactly that. A file only (memfd): reading one cannot block.
fn read_ramps(fd: OwnedFd, size: usize) -> Option<Vec<u16>> {
    let file = std::fs::File::from(fd);
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() != size as u64 * 6 {
        return None;
    }
    let mut bytes = vec![0; size * 6];
    file.read_exact_at(&mut bytes, 0).ok()?;
    Some((0..size * 3).map(|i| u16::from_ne_bytes([bytes[2 * i], bytes[2 * i + 1]])).collect())
}

impl GlobalDispatch<ZwlrGammaControlManagerV1, ()> for Uwc {
    fn can_view(client: Client, _: &()) -> bool {
        !crate::sandbox::is_sandboxed(&client)
    }

    fn bind(
        _: &mut Uwc,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ZwlrGammaControlManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Uwc>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<ZwlrGammaControlManagerV1, ()> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        _: &ZwlrGammaControlManagerV1,
        request: zwlr_gamma_control_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Uwc>,
    ) {
        let zwlr_gamma_control_manager_v1::Request::GetGammaControl { id, output } = request else { return };
        let resource = init.init(id, ());
        let output = Output::from_resource(&output).map(|o| o.name()).unwrap_or_default();
        let taken = state.outputs.gamma.iter().any(|c| c.output == output);
        match state.backend.gamma_size(&output).filter(|size| !taken && *size > 0) {
            Some(size) => {
                resource.gamma_size(size as u32);
                state.outputs.gamma.push(Control { resource, output, size, ramps: None });
            }
            None => resource.failed(),
        }
    }
}

impl Dispatch<ZwlrGammaControlV1, ()> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        resource: &ZwlrGammaControlV1,
        request: zwlr_gamma_control_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Uwc>,
    ) {
        let zwlr_gamma_control_v1::Request::SetGamma { fd } = request else { return };
        // One that failed is not in the list any more.
        let Some(i) = state.outputs.gamma.iter().position(|c| c.resource == *resource) else { return };
        let Some(ramps) = read_ramps(fd, state.outputs.gamma[i].size) else {
            resource.post_error(zwlr_gamma_control_v1::Error::InvalidGamma, "not three ramps of the size told");
            return;
        };
        let output = state.outputs.gamma[i].output.clone();
        if state.set_ramps(&output, Some(&ramps)) {
            state.outputs.gamma[i].ramps = Some(ramps);
        } else {
            state.outputs.gamma.remove(i).resource.failed();
        }
        state.ipc.dirty = true;
    }

    fn destroyed(state: &mut Uwc, _: ClientId, resource: &ZwlrGammaControlV1, _: &()) {
        if let Some(i) = state.outputs.gamma.iter().position(|c| c.resource == *resource) {
            let c = state.outputs.gamma.remove(i);
            state.set_ramps(&c.output, None);
            state.ipc.dirty = true;
        }
    }
}
