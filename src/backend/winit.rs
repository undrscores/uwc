//! Nested backend: uwc as a window in another Wayland (or X11) session. Mouse and keyboard come from
//! that window. uwc draws its own pointer (as in a real session), so the host's is hidden.

use smithay::{
    backend::{
        egl::EGLContext,
        renderer::{damage::OutputDamageTracker, gles::GlesRenderer, ImportDma},
        winit::{self, WinitEvent, WinitGraphicsBackend},
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::calloop::LoopHandle,
    utils::Transform,
};

use super::Backend;
use crate::state::Uwc;

pub struct WinitData {
    pub backend: WinitGraphicsBackend<GlesRenderer>,
    output: Output,
    tracker: OutputDamageTracker,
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
    output.change_current_state(Some(mode), Some(Transform::Flipped180), None, Some((0, 0).into()));
    output.set_preferred(mode);
    state.add_monitor(output.clone());
    backend.window().set_cursor_visible(false);

    // GL clients need linux-dmabuf (Mesa's EGL has no other way in).
    let formats = backend.renderer().dmabuf_formats();
    state.buffers.dmabuf_global = Some(state.buffers.dmabuf.create_global::<Uwc>(&state.display_handle, formats));

    let tracker = OutputDamageTracker::from_output(&output);
    state.backend = Backend::Winit(Box::new(WinitData { backend, output, tracker }));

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
            w.show_on_window();
            let age = w.backend.buffer_age().unwrap_or(0);
            let damage = match w.backend.bind() {
                Ok((renderer, mut fb)) => {
                    let elements = self.frame_elements(renderer, 0);
                    match w.tracker.render_output(renderer, &mut fb, age, &elements, self.tag_look().0) {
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
            if let Err(e) = w.backend.submit(damage.as_deref()) {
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
