//! Backends: where outputs and input come from and where frames go.
//!
//! - `udev`: a real session on a TTY (DRM/KMS, GBM, libinput, libseat).
//! - `winit`: uwc as a window inside another session, for development.
//! - `headless`: no output at all; what the integration tests run against.
//!
//! The state holds the backend (`Uwc.backend`) so actions and protocol handlers can reach it
//! (VT switching, dmabuf import). Code that needs the state and the backend's renderer at the same
//! time takes the backend out with `std::mem::take` and puts it back.

pub mod headless;
pub mod udev;
pub mod winit;

use std::time::Duration;

use smithay::{backend::allocator::dmabuf::Dmabuf, output::Output};

use crate::{config::Config, state::Uwc};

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
    send_frame_callbacks(state, output);
    let seq = state.frames_drawn;
    state.frame_presented(
        output,
        feedback,
        None,
        seq,
        smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind::empty(),
    );
}

/// Tell every visible window a frame was drawn so clients can produce the next one.
pub fn send_frame_callbacks(state: &Uwc, output: &Output) {
    let time = state.start_time.elapsed();
    for c in state.clients.iter().filter(|c| state.visible(c)) {
        match &c.shell {
            crate::state::Shell::Wayland(w) => {
                w.send_frame(output, time, Some(Duration::ZERO), |_, _| Some(output.clone()))
            }
            crate::state::Shell::X11(s) => {
                if let Some(surface) = s.wl_surface() {
                    smithay::desktop::utils::send_frames_surface_tree(
                        &surface,
                        output,
                        time,
                        Some(Duration::ZERO),
                        |_, _| Some(output.clone()),
                    );
                }
            }
        }
        if let Some(surface) = c.surface() {
            for (popup, _) in smithay::desktop::PopupManager::popups_for_surface(&surface) {
                smithay::desktop::utils::send_frames_surface_tree(
                    popup.wl_surface(),
                    output,
                    time,
                    Some(Duration::ZERO),
                    |_, _| Some(output.clone()),
                );
            }
        }
    }
    let map = smithay::desktop::layer_map_for_output(output);
    for l in map.layers() {
        l.send_frame(output, time, Some(Duration::ZERO), |_, _| Some(output.clone()));
        for (popup, _) in smithay::desktop::PopupManager::popups_for_surface(l.wl_surface()) {
            smithay::desktop::utils::send_frames_surface_tree(
                popup.wl_surface(),
                output,
                time,
                Some(Duration::ZERO),
                |_, _| Some(output.clone()),
            );
        }
    }
    drop(map);
    let cursor = match &state.cursor_status {
        smithay::input::pointer::CursorImageStatus::Surface(s) => Some(s),
        _ => None,
    };
    let menus = state.or_windows.iter().filter_map(|w| w.wl_surface());
    let menus: Vec<_> = menus.chain(state.ime_popups.iter().map(|p| p.wl_surface().clone())).collect();
    for s in cursor.into_iter().chain(state.dnd_icon.as_ref().map(|i| &i.surface)).chain(&menus) {
        smithay::desktop::utils::send_frames_surface_tree(s, output, time, Some(Duration::ZERO), |_, _| {
            Some(output.clone())
        });
    }
}
