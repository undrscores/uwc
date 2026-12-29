//! No display at all: fixed-size virtual outputs and a 60 Hz frame clock. Nothing is rendered,
//! but windows map, move and get frame callbacks, so protocol and IPC behaviour can be tested.

use std::time::Duration;

use smithay::{
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::calloop::{
        timer::{TimeoutAction, Timer},
        LoopHandle,
    },
    reexports::wayland_server::backend::GlobalId,
    utils::Transform,
};

use crate::state::Uwc;

/// A virtual output; it has a global while it is on.
pub struct HeadlessOut {
    output: Output,
    global: Option<GlobalId>,
}

impl HeadlessOut {
    pub fn is_on(&self, name: &str) -> bool {
        self.global.is_some() && self.output.name() == name
    }
}

impl Uwc {
    /// Apply the config's `monitor` sections to the virtual outputs: on, off, scale, transform.
    pub fn headless_outputs(&mut self) {
        // Check before taking: a failed match must not leave the backend taken.
        if !matches!(self.backend, super::Backend::Headless(_)) {
            return;
        }
        let super::Backend::Headless(mut outs) = std::mem::take(&mut self.backend) else { unreachable!() };
        self.off_outputs.clear();
        for o in &mut outs {
            let name = o.output.name();
            let cfg = self.config.monitors.iter().find(|c| c.name == name).cloned();
            if cfg.as_ref().is_some_and(|c| c.off) {
                if let Some(g) = o.global.take() {
                    self.display_handle.remove_global::<Uwc>(g);
                }
                self.off_outputs.push(o.output.clone());
                self.remove_monitor(&name);
                continue;
            }
            let (scale, transform) = (cfg.as_ref().and_then(|c| c.scale), cfg.as_ref().and_then(|c| c.transform));
            self.set_output_state(&o.output, Some(scale.unwrap_or(1.0)), Some(transform.unwrap_or(Transform::Normal)));
            if o.global.is_none() {
                o.global = Some(o.output.create_global::<Uwc>(&self.display_handle));
                self.add_monitor(o.output.clone());
            }
        }
        self.backend = super::Backend::Headless(outs);
    }
}

pub fn init(state: &mut Uwc, handle: &LoopHandle<'static, Uwc>, sizes: &[(i32, i32)]) -> anyhow::Result<()> {
    let outputs = sizes
        .iter()
        .enumerate()
        .map(|(i, &(w, h))| {
            let mode = Mode { size: (w, h).into(), refresh: 60_000 };
            let output = Output::new(
                format!("HEADLESS-{}", i + 1),
                PhysicalProperties {
                    size: (0, 0).into(),
                    subpixel: Subpixel::Unknown,
                    make: "uwc".into(),
                    model: "headless".into(),
                },
            );
            output.change_current_state(Some(mode), Some(Transform::Normal), None, Some((0, 0).into()));
            output.set_preferred(mode);
            HeadlessOut { output, global: None }
        })
        .collect();
    state.backend = super::Backend::Headless(outputs);
    state.headless_outputs();
    // `UWC_DEBUG_DMABUF=1`: pretend to have a GPU for the capture protocols' dmabuf announcements (there is no
    // renderer, so a capture into such a buffer still fails); for tests/headless.rs.
    if std::env::var_os("UWC_DEBUG_DMABUF").is_some() {
        use smithay::backend::allocator::{Format, Fourcc, Modifier};
        state.capture_dmabuf = Some(crate::capture::DmabufOffer::new(
            0x0102_0304_0506_0708,
            [
                Format { code: Fourcc::Argb8888, modifier: Modifier::Linear },
                Format { code: Fourcc::Argb8888, modifier: Modifier::Invalid },
                Format { code: Fourcc::Xrgb8888, modifier: Modifier::Linear },
                Format { code: Fourcc::Rgb565, modifier: Modifier::Linear },
            ],
        ));
    }

    handle
        .insert_source(Timer::from_duration(Duration::from_millis(16)), move |_, _, state| {
            state.step_animations();
            if std::mem::take(&mut state.redraw) {
                let outputs: Vec<Output> = state.monitors.iter().map(|m| m.output.clone()).collect();
                for output in &outputs {
                    super::frame_done(state, output);
                }
            }
            state.popups.cleanup();
            TimeoutAction::ToDuration(Duration::from_millis(16))
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(())
}
