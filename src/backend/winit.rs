//! Nested backend: uwc as a window in another Wayland (or X11) session. Mouse and keyboard come from
//! that window. uwc draws its own pointer (as in a real session), so the host's is hidden.

use std::time::Instant;

use smithay::{
    backend::{
        egl::EGLContext,
        renderer::{damage::OutputDamageTracker, gles::GlesRenderer, ImportDma},
        winit::{self, WinitEvent, WinitGraphicsBackend},
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::calloop::LoopHandle,
    utils::{Physical, Size, Transform},
};

use super::Backend;
use crate::state::Uwc;

pub struct WinitData {
    pub backend: WinitGraphicsBackend<GlesRenderer>,
    output: Output,
    tracker: OutputDamageTracker,
    /// What the tracker was made for: the output's size, scale and how it is turned.
    tracked: (Size<i32, Physical>, f64, Transform),
    /// `UWC_DEBUG_HDR=1`: draw as for a monitor in HDR mode, if the settings say so.
    encoder: Option<crate::hdr::Encoder>,
}

/// GL has a window upside down, on top of how the output is turned.
fn upside_down(turn: Transform) -> Transform {
    match turn {
        Transform::Normal => Transform::Flipped180,
        Transform::_90 => Transform::Flipped90,
        Transform::_180 => Transform::Flipped,
        Transform::_270 => Transform::Flipped270,
        Transform::Flipped => Transform::_180,
        Transform::Flipped90 => Transform::_90,
        Transform::Flipped180 => Transform::Normal,
        Transform::Flipped270 => Transform::_270,
    }
}

pub fn init(state: &mut Uwc, handle: &LoopHandle<'static, Uwc>) -> anyhow::Result<()> {
    let (mut backend, winit) = winit::init::<GlesRenderer>().map_err(|e| anyhow::anyhow!("winit: {e}"))?;
    let size = backend.window_size();
    let mode = Mode { size, refresh: 60_000 };
    let output = Output::new(
        "winit".into(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "uwc".into(),
            model: "winit".into(),
        },
    );
    output.create_global::<Uwc>(&state.display_handle);
    output.change_current_state(Some(mode), Some(Transform::Normal), None, Some((0, 0).into()));
    output.set_preferred(mode);
    state.add_monitor(output.clone());
    backend.window().set_cursor_visible(false);

    // GL clients need linux-dmabuf (Mesa's EGL has no other way in).
    let formats = backend.renderer().dmabuf_formats();
    state.buffers.dmabuf_global = Some(state.buffers.dmabuf.create_global::<Uwc>(&state.display_handle, formats));

    let tracked = (size, 1.0, Transform::Normal);
    let tracker = OutputDamageTracker::new(size, 1.0, upside_down(Transform::Normal));
    state.backend = Backend::Winit(Box::new(WinitData { backend, output, tracker, tracked, encoder: None }));

    handle
        .insert_source(winit, move |event, _, state| match event {
            WinitEvent::Resized { size, .. } => {
                if let Backend::Winit(w) = &state.backend {
                    w.output.change_current_state(Some(Mode { size, refresh: 60_000 }), None, None, None);
                }
                if let Some(m) = state.monitors.first_mut() {
                    m.size = crate::monitors::logical_size(&m.output);
                }
                state.monitors_changed();
            }
            WinitEvent::Input(event) => state.process_input_event(event),
            WinitEvent::CloseRequested => state.loop_signal.stop(),
            WinitEvent::Focus(_) => state.damage(),
            WinitEvent::Redraw => state.winit_redraw(),
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(())
}

impl WinitData {
    /// Draw to the window again. Drawing into a texture (blur, captures) leaves the GL context on that, and EGL
    /// neither tells the age of a window's buffer nor swaps it while the context is elsewhere: the frame was lost.
    fn show_on_window(&mut self) {
        let context = self.backend.renderer().egl_context() as *const EGLContext;
        // SAFETY: the context belongs to the renderer, which `self` owns and nothing here touches; it is only used
        // on this thread.
        if let Err(e) = unsafe { (*context).make_current_with_surface(self.backend.egl_surface()) } {
            tracing::error!("window surface: {e}");
        }
    }
}

impl Uwc {
    fn winit_redraw(&mut self) {
        // Check before taking: a failed match must not leave the backend taken.
        if !matches!(self.backend, Backend::Winit(_)) {
            return;
        }
        let Backend::Winit(mut w) = std::mem::take(&mut self.backend) else { unreachable!() };
        if std::mem::take(&mut self.redraw) {
            let size = w.output.current_mode().map_or(w.tracked.0, |m| m.size);
            let now = (size, w.output.current_scale().fractional_scale(), w.output.current_transform());
            if w.tracked != now {
                w.tracked = now;
                w.tracker = OutputDamageTracker::new(now.0, now.1, upside_down(now.2));
            }
            w.show_on_window();
            let age = w.backend.buffer_age().unwrap_or(0);
            let damage = match w.backend.bind() {
                Ok((renderer, mut fb)) => {
                    let mut elements = self.frame_elements(renderer, 0);
                    let clear = self.tag_look().0;
                    let started = Instant::now();
                    if let Some(light) = self.monitors[0].hdr.on {
                        // (Drawing into a texture leaves the renderer there, but the frame binds its target itself.)
                        let left = self.white_point(&w.output.name()).unwrap_or([1.0; 3]);
                        match super::udev::hdr_picture(
                            &mut w.encoder,
                            renderer,
                            &w.output,
                            &elements,
                            clear,
                            light,
                            left,
                        ) {
                            Ok(picture) => elements = vec![crate::render::UwcElement::Monitor(picture)],
                            Err(e) => tracing::error!("the HDR picture: {e}"),
                        }
                    }
                    let drawn = w.tracker.render_output(renderer, &mut fb, age, &elements, clear);
                    self.timing.draw.since(started);
                    match drawn {
                        Ok(r) => {
                            if r.damage.is_some_and(|d| !d.is_empty()) {
                                self.captures.frames_drawn += 1;
                            }
                            r.damage.cloned()
                        }
                        Err(e) => {
                            tracing::error!("render: {e}");
                            None
                        }
                    }
                }
                Err(e) => {
                    tracing::error!("bind: {e}");
                    None
                }
            };
            w.show_on_window();
            // (What was drawn is told in px of the picture, so not where that is turned.)
            if let Err(e) = w.backend.submit(damage.as_deref().filter(|_| w.tracked.2 == Transform::Normal)) {
                tracing::error!("submit: {e}");
            }
            super::frame_done(self, &w.output);
            if std::mem::take(&mut self.animating) {
                self.redraw = true;
            }
        }
        self.popups.cleanup();
        self.backend = Backend::Winit(w);
    }

    /// Ask the host for a frame if there is something to draw. (Asked for all the time, it answers all the time.)
    pub fn winit_wake(&self) {
        if let (Backend::Winit(w), true) = (&self.backend, self.redraw) {
            w.backend.window().request_redraw();
        }
    }
}
