//! wlr-screencopy-unstable-v1: pictures of the output, for screenshot tools (grim), screen
//! recorders and shells (Quickshell's monitor ScreencopyView). The whole output or a region of it,
//! with or without the pointer, into an shm buffer, through the same capture core as window
//! previews. `copy_with_damage` waits for the next frame the output actually draws, so a recorder
//! gets one picture per change instead of spinning.

use std::sync::Mutex;

use smithay::{
    output::Output,
    reexports::{
        wayland_protocols_wlr::screencopy::v1::server::{
            zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
            zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
        },
        wayland_server::{
            backend::ClientId, protocol::wl_buffer::WlBuffer, Client, DataInit, Dispatch, DisplayHandle,
            GlobalDispatch, New, Resource,
        },
    },
    utils::{Logical, Physical, Rectangle, Size, Transform},
};

use crate::{
    capture::{self, Dmabufs},
    state::Uwc,
    watchers::Seen,
};

/// What a picture is of.
#[derive(Debug, Clone)]
pub struct Shot {
    /// The monitor. (Not its number: by the time that the picture is made, another one may have that.)
    pub output: Output,
    /// The part of it, physical px of its picture.
    pub region: Rectangle<i32, Physical>,
    /// How the picture is turned: not at all, or as the monitor itself has it.
    pub turn: Transform,
    /// With the pointer.
    pub cursor: bool,
}

impl Shot {
    /// How large the picture is.
    fn size(&self) -> Size<i32, Physical> {
        self.turn.transform_size(self.region.size)
    }
}

pub struct FrameData {
    /// None: there is nothing to give, and the program has been told.
    shot: Option<Shot>,
    used: Mutex<bool>,
}

struct Pending {
    frame: ZwlrScreencopyFrameV1,
    buffer: WlBuffer,
    shot: Shot,
    /// Answered once more frames than this have been drawn.
    after: u64,
}

#[derive(Default)]
pub struct Screencopy {
    pending: Vec<Pending>,
}

impl Screencopy {
    pub fn new(dh: &DisplayHandle) -> Screencopy {
        dh.create_global::<Uwc, ZwlrScreencopyManagerV1, ()>(3, ());
        Screencopy::default()
    }

    pub fn waits(&self, client: &ClientId, seen: &Seen) -> bool {
        let same = |p: &Pending| Seen::Monitor(p.shot.output.name()) == *seen;
        self.pending.iter().any(|p| same(p) && p.frame.client().is_some_and(|c| c.id() == *client))
    }
}

impl Uwc {
    /// A monitor's size in physical px.
    pub fn output_pixels(&self, m: usize) -> Size<i32, Physical> {
        let (w, h) = self.monitors.get(m).map(|x| (x.size.w as f64, x.size.h as f64)).unwrap_or((1280.0, 720.0));
        let s = self.output_scale_of(m);
        ((w * s).round() as i32, (h * s).round() as i32).into()
    }

    /// Draw `shot` into the client's `buffer`.
    pub fn capture_output(&mut self, shot: Shot, buffer: &WlBuffer) -> Result<(), String> {
        let Shot { output, region, turn, cursor } = shot;
        let mon = self.mon_by_output(&output).ok_or("the monitor is gone")?;
        let size = self.output_pixels(mon);
        if !Rectangle::from_size(size).contains_rect(region) {
            return Err("the monitor is smaller now".into());
        }
        // The root color is the real output's clear color, not an element: the picture needs it too.
        let clear = self.tag_look().0;
        let picture = capture::Picture { size, scale: self.output_scale_of(mon), region, turn, clear };
        let offer = self.dmabuf_offer(Dmabufs::Auto).cloned();
        let res = self.with_renderer(|state, r| {
            state.captures.drawing = true;
            let elements = state.scene_elements(r, mon, cursor);
            state.captures.drawing = false;
            capture::render_into(r, &elements, picture, buffer, offer.as_ref())
        });
        res.unwrap_or_else(|| Err("this backend cannot render (headless)".into()))
    }

    fn screencopy_now(&mut self, frame: &ZwlrScreencopyFrameV1, buffer: &WlBuffer, shot: Shot, damage: bool) {
        let size = shot.size();
        let went = self.capture_output(shot, buffer);
        self.capture_went(buffer, &went);
        match went {
            Ok(()) => {
                frame.flags(zwlr_screencopy_frame_v1::Flags::empty());
                if damage && frame.version() >= 2 {
                    frame.damage(0, 0, size.w as u32, size.h as u32);
                }
                let (secs, nsec) = capture::now();
                frame.ready((secs >> 32) as u32, secs as u32, nsec);
            }
            Err(e) => {
                tracing::debug!("screencopy failed: {e}");
                frame.failed();
            }
        }
    }

    /// Once per event-loop turn: answer `copy_with_damage` requests once a new frame was drawn.
    pub fn screencopy_flush(&mut self) {
        if self.captures.screencopy.pending.is_empty() {
            return;
        }
        let drawn = self.captures.frames_drawn;
        let (now, rest): (Vec<Pending>, Vec<Pending>) =
            std::mem::take(&mut self.captures.screencopy.pending).into_iter().partition(|p| drawn > p.after);
        self.captures.screencopy.pending = rest;
        for p in now {
            self.screencopy_now(&p.frame, &p.buffer, p.shot, true);
        }
    }
}

impl GlobalDispatch<ZwlrScreencopyManagerV1, ()> for Uwc {
    fn can_view(client: Client, _: &()) -> bool {
        !crate::sandbox::is_sandboxed(&client)
    }

    fn bind(
        _: &mut Uwc,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ZwlrScreencopyManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Uwc>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, ()> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        _: &ZwlrScreencopyManagerV1,
        request: zwlr_screencopy_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Uwc>,
    ) {
        use zwlr_screencopy_manager_v1::Request as R;
        let (frame, cursor, output, part) = match request {
            R::CaptureOutput { frame, overlay_cursor, output } => (frame, overlay_cursor, output, None),
            R::CaptureOutputRegion { frame, overlay_cursor, output, x, y, width, height } => {
                (frame, overlay_cursor, output, Some(((x, y), (width, height))))
            }
            _ => return,
        };
        let output = Output::from_resource(&output);
        // (One that was just unplugged has none any more.)
        let shot = output.and_then(|o| Some((state.mon_by_output(&o)?, o))).and_then(|(mon, output)| {
            let full = Rectangle::from_size(state.output_pixels(mon));
            let region = match part {
                None => full,
                // Logical px of the output, to physical, kept inside it.
                Some((at, size)) => Rectangle::<i32, Logical>::new(at.into(), size.into())
                    .to_f64()
                    .to_physical(state.output_scale_of(mon))
                    .to_i32_round()
                    .intersection(full)?,
            };
            let turn = output.current_transform();
            (!region.is_empty()).then_some(Shot { output, region, turn, cursor: cursor != 0 })
        });
        // Nothing on screen can be captured while the session is locked.
        let shot = shot.filter(|_| !state.is_locked());
        let size = shot.as_ref().map(Shot::size);
        let frame = init.init(frame, FrameData { shot, used: Mutex::new(false) });
        let Some(size) = size else { return frame.failed() };
        let (w, h) = (size.w as u32, size.h as u32);
        frame.buffer(capture::FORMAT, w, h, w * 4);
        if frame.version() >= 3 {
            // The device is the one linux-dmabuf's feedback names.
            if let Some(format) = state.dmabuf_offer(Dmabufs::Auto).and_then(|o| o.best(false)) {
                frame.linux_dmabuf(format as u32, w, h);
            }
            frame.buffer_done();
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, FrameData> for Uwc {
    fn request(
        state: &mut Uwc,
        _: &Client,
        frame: &ZwlrScreencopyFrameV1,
        request: zwlr_screencopy_frame_v1::Request,
        data: &FrameData,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Uwc>,
    ) {
        let (buffer, with_damage) = match request {
            zwlr_screencopy_frame_v1::Request::Copy { buffer } => (buffer, false),
            zwlr_screencopy_frame_v1::Request::CopyWithDamage { buffer } => (buffer, true),
            _ => return,
        };
        let mut used = data.used.lock().unwrap();
        if *used {
            frame.post_error(zwlr_screencopy_frame_v1::Error::AlreadyUsed, "copy was already requested");
            return;
        }
        *used = true;
        drop(used);
        let Some(shot) = data.shot.clone() else { return };
        if capture::no_longer_offered(&buffer, state.dmabuf_offer(Dmabufs::Auto)) {
            return frame.failed();
        }
        if let Err(e) = capture::check_buffer(&buffer, shot.size(), state.dmabuf_offer(Dmabufs::Auto)) {
            frame.post_error(zwlr_screencopy_frame_v1::Error::InvalidBuffer, e);
            return;
        }
        state.watched_by(frame, Seen::Monitor(shot.output.name()));
        if with_damage {
            let after = state.captures.frames_drawn;
            state.captures.screencopy.pending.push(Pending { frame: frame.clone(), buffer, shot, after });
        } else {
            state.screencopy_now(frame, &buffer, shot, false);
        }
    }

    fn destroyed(state: &mut Uwc, _: ClientId, frame: &ZwlrScreencopyFrameV1, _: &FrameData) {
        state.captures.screencopy.pending.retain(|p| &p.frame != frame);
    }
}
