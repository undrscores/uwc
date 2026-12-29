//! Backends: where outputs and input come from and where frames go.
//!
//! - `udev`: a real session on a TTY (DRM/KMS, GBM, libinput, libseat).
//! - `winit`: uwc as a window inside another session, for development.
//! - `headless`: no output at all; what the integration tests run against.
//!
//! The state holds the backend (`Uwc.backend`) so actions and protocol handlers can reach it
//! (VT switching, dmabuf import). Code that needs the state and the backend's renderer at the same
//! time takes the backend out with `std::mem::take` and puts it back.

pub mod across;
pub mod headless;
pub mod signal;
pub mod udev;
pub mod winit;

use smithay::{backend::allocator::dmabuf::Dmabuf, output::Output};

use crate::{
    config::Config,
    hdr::{Can, Light},
    state::Uwc,
};

#[derive(Default)]
pub enum Backend {
    /// Before a backend is set up, or while it is taken out of the state.
    #[default]
    None,
    Headless(Vec<headless::HeadlessOut>),
    Winit(Box<winit::WinitData>),
    Udev(Box<udev::UdevData>),
}

impl Backend {
    pub fn name(&self) -> &'static str {
        match self {
            Backend::None => "none",
            Backend::Headless(_) => "headless",
            Backend::Winit(_) => "winit",
            Backend::Udev(_) => "udev",
        }
    }

    pub fn switch_vt(&mut self, vt: i32) {
        if let Backend::Udev(u) = self {
            u.switch_vt(vt);
        }
    }

    /// Check that a client's dmabuf can be used for rendering.
    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        use smithay::backend::renderer::ImportDma;
        match self {
            Backend::Winit(w) => w.backend.renderer().import_dmabuf(dmabuf, None).is_ok(),
            Backend::Udev(u) => u.renderer_mut().is_some_and(|r| r.import_dmabuf(dmabuf, None).is_ok()),
            _ => false,
        }
    }

    /// How many entries the color ramps of an output have; None when it has none, or is not on.
    pub fn gamma_size(&self, output: &str) -> Option<usize> {
        match self {
            // For the tests.
            Backend::Headless(outs) => outs.iter().any(|o| o.is_on(output)).then_some(256),
            Backend::Udev(u) => u.gamma_size(output),
            _ => None,
        }
    }

    /// Set the color ramps of an output (red, green, blue, one after the other), or the plain ones; false when
    /// that failed.
    pub fn set_gamma(&mut self, output: &str, ramps: Option<&[u16]>) -> bool {
        match self {
            Backend::Headless(_) => true,
            Backend::Udev(u) => u.set_gamma(output, ramps),
            _ => false,
        }
    }

    /// Turn an output's variable refresh rate on or off; whether that worked, None when it has to wait.
    pub fn set_vrr(&mut self, output: &str, on: bool) -> Option<bool> {
        match self {
            Backend::Headless(_) => Some(true),
            Backend::Udev(u) => u.set_vrr(output, on),
            _ => Some(false),
        }
    }

    /// What an output can do in HDR mode (hdr.rs), or why it has none.
    pub fn hdr(&self, output: &str) -> Result<Can, String> {
        match self {
            // For the tests: the second one does not say so.
            Backend::Headless(_) => {
                Ok(Can { pq: !output.ends_with('2'), peak: Some(812.0), average: Some(500.0), ..Can::default() })
            }
            // For the tests as well: what would go to the monitor is in the window then.
            Backend::Winit(_) if std::env::var_os("UWC_DEBUG_HDR").is_some() => {
                Ok(Can { pq: true, peak: Some(812.0), ..Can::default() })
            }
            Backend::Udev(u) => u.hdr(output),
            _ => Err("only a real session has HDR".into()),
        }
    }

    /// Put an output in HDR mode, or out of it; None when it has to wait.
    pub fn set_hdr(&mut self, output: &str, light: Option<Light>) -> Option<Result<(), String>> {
        match self {
            Backend::Udev(u) => u.set_hdr(output, light),
            _ => Some(Ok(())),
        }
    }

    /// Whether frames can go to an output without waiting for its refresh (tearing.rs).
    pub fn can_tear(&self, output: &str) -> bool {
        match self {
            Backend::Headless(_) => true,
            Backend::Udev(u) => u.can_tear(output),
            _ => false,
        }
    }

    /// Which lights the keyboards have on.
    pub fn set_leds(&mut self, leds: smithay::input::keyboard::LedState) {
        if let Backend::Udev(u) = self {
            u.set_leds(leds);
        }
    }

    /// The input devices, where they are ours to name.
    pub fn inputs(&self) -> Vec<crate::protocol::Input> {
        match self {
            Backend::Udev(u) => u.inputs(),
            _ => Vec::new(),
        }
    }

    pub fn config_changed(&mut self, config: &Config) {
        if let Backend::Udev(u) = self {
            u.config_changed(config);
        }
    }
}

/// A frame was drawn and, on a backend without a vblank to wait for (winit, headless, an unchanged udev
/// output), counts as shown now: answer presentation feedback, send frame callbacks and let fifo barriers
/// and timed commits through.
pub fn frame_done(state: &mut Uwc, output: &Output) {
    let feedback = state.take_feedback(output);
    state.send_frame_callbacks(output);
    let seq = state.captures.frames_drawn;
    state.frame_presented(
        output,
        feedback,
        None,
        seq,
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind::empty(),
    );
}
