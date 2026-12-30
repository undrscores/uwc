//! Drawing into a client's buffer, for the capture protocols (window previews, screenshots): render
//! elements into an offscreen texture with the backend's renderer, read it back, copy it into the
//! client's shm buffer; or straight into a dmabuf of the client, on the GPU (`capture-dmabuf`). A
//! headless uwc has no renderer, so captures there fail cleanly.

use smithay::{
    backend::{
        allocator::{dmabuf::Dmabuf, Buffer as _, Format, Fourcc, Modifier},
        renderer::{
            damage::OutputDamageTracker,
            element::memory::MemoryRenderBuffer,
            element::RenderElement,
            gles::{GlesRenderer, GlesTexture},
            Bind, Blit, ExportMem, Offscreen, TextureFilter,
        },
    },
    reexports::wayland_server::{
        protocol::{wl_buffer::WlBuffer, wl_shm},
        Resource,
    },
    utils::{Buffer, Physical, Point, Rectangle, Size, Transform},
    wayland::{dmabuf::get_dmabuf, shm::with_buffer_contents_mut},
};

use crate::{
    backend::Backend,
    ghosts::Ghost,
    stack::{Pass, Plane},
    state::Uwc,
};

/// Everything that takes pictures of the screen or of a window.
pub struct Captures {
    pub ext: crate::ext_capture::ExtCapture,
    pub export: crate::export::ToplevelExport,
    pub screencopy: crate::screencopy::Screencopy,
    pub watchers: crate::watchers::Watchers,
    /// The render node and formats captures can be written to as dmabufs; set by the udev backend.
    pub dmabuf: Option<DmabufOffer>,
    /// How many pictures in a row could not be drawn into a dmabuf.
    refused: u32,
    /// The picture being drawn is for a capture, not for the screen.
    pub drawing: bool,
    /// Frames the output has drawn (with damage), for screencopy's copy_with_damage.
    pub frames_drawn: u64,
}

impl Captures {
    pub fn new(dh: &smithay::reexports::wayland_server::DisplayHandle) -> Captures {
        Captures {
            ext: crate::ext_capture::ExtCapture::new(dh),
            export: crate::export::ToplevelExport::new(dh),
            screencopy: crate::screencopy::Screencopy::new(dh),
            watchers: Default::default(),
            dmabuf: None,
            refused: 0,
            drawing: false,
            frames_drawn: 0,
        }
    }
}

/// The shm format captures are offered in (ARGB8888, which every client supports).
pub const FORMAT: wl_shm::Format = wl_shm::Format::Argb8888;

/// `capture-dmabuf`: which programs may have their pictures in the memory of the video card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd)]
pub enum Dmabufs {
    Off,
    /// Those that use wlr-screencopy: xdg-desktop-portal-wlr before 0.8 shares nothing without.
    Auto,
    All,
}

/// The dmabuf buffers a capture can be written into: the render node and what the renderer can
/// draw to. Only the udev backend knows them (`Captures::dmabuf`); offered when `capture-dmabuf` is on.
#[derive(Debug, Clone)]
pub struct DmabufOffer {
    /// The DRM device (dev_t) the buffers must be allocated on.
    pub device: u64,
    /// Fourcc codes with the modifiers the renderer can render to.
    pub formats: Vec<(Fourcc, Vec<Modifier>)>,
}

impl DmabufOffer {
    /// The 8-bit RGB formats of `render_formats`, grouped by fourcc (what every capture client handles).
    pub fn new(device: u64, render_formats: impl IntoIterator<Item = Format>) -> DmabufOffer {
        let mut formats: Vec<(Fourcc, Vec<Modifier>)> = Vec::new();
        for f in render_formats {
            if !matches!(f.code, Fourcc::Argb8888 | Fourcc::Xrgb8888 | Fourcc::Abgr8888 | Fourcc::Xbgr8888) {
                continue;
            }
            match formats.iter_mut().find(|(c, _)| *c == f.code) {
                Some((_, m)) => m.push(f.modifier),
                None => formats.push((f.code, vec![f.modifier])),
            }
        }
        DmabufOffer { device, formats }
    }

    /// The one format for protocols whose clients take only one, with or without transparency.
    pub fn best(&self, alpha: bool) -> Option<Fourcc> {
        let first = if alpha { Fourcc::Argb8888 } else { Fourcc::Xrgb8888 };
        self.formats.iter().map(|f| f.0).find(|f| *f == first).or(self.formats.first().map(|f| f.0))
    }

    /// `device` as the byte array the protocols send (a dev_t in native byte order).
    pub fn device_bytes(&self) -> Vec<u8> {
        self.device.to_ne_bytes().to_vec()
    }

    /// The modifiers of one format as the byte array the protocols send (u64s in native byte order).
    pub fn modifier_bytes(mods: &[Modifier]) -> Vec<u8> {
        mods.iter().flat_map(|m| u64::from(*m).to_ne_bytes()).collect()
    }
}

/// Whether `buffer` is a dmabuf a capture of `size` can be rendered into (the client may only use a format that
/// was offered). `Ok(None)`: it is not a dmabuf at all (the caller checks it as shm).
fn check_dmabuf(
    buffer: &WlBuffer,
    size: Size<i32, Physical>,
    offer: Option<&DmabufOffer>,
) -> Result<Option<Dmabuf>, String> {
    let Ok(dmabuf) = get_dmabuf(buffer) else { return Ok(None) };
    let Some(offer) = offer else { return Err("dmabuf buffers are not offered".into()) };
    let have = dmabuf.size();
    if have.w != size.w || have.h != size.h {
        return Err(format!("buffer is {}x{}, expected {}x{}", have.w, have.h, size.w, size.h));
    }
    let f = dmabuf.format();
    // (Not every protocol says which modifiers are right: with a wrong one drawing fails, and with it the capture.)
    if !offer.formats.iter().any(|(code, _)| *code == f.code) {
        return Err(format!("buffer format {:?} was not offered", f.code));
    }
    Ok(Some(dmabuf.clone()))
}

/// A client may still have a dmabuf from when they were offered: its frame fails then, and it is told what to use now.
pub fn no_longer_offered(buffer: &WlBuffer, offer: Option<&DmabufOffer>) -> bool {
    offer.is_none() && get_dmabuf(buffer).is_ok()
}

/// Whether `buffer` can take a capture of `size`: a dmabuf that was offered, else shm.
pub fn check_buffer(buffer: &WlBuffer, size: Size<i32, Physical>, offer: Option<&DmabufOffer>) -> Result<(), String> {
    match check_dmabuf(buffer, size, offer)? {
        Some(_) => Ok(()),
        None => check_shm(buffer, size),
    }
}

/// How elements are to be drawn into a client's buffer.
#[derive(Debug, Clone, Copy)]
pub struct Picture {
    /// The size and scale of the output they are laid out for.
    pub size: Size<i32, Physical>,
    pub scale: f64,
    /// The part of it that is wanted; the buffer is as large as that.
    pub region: Rectangle<i32, Physical>,
    /// How the buffer is turned, like a monitor.
    pub turn: Transform,
    /// What is behind them.
    pub clear: [f32; 4],
}

/// Render `elements` (front to back) into the client's `buffer`.
pub fn render_into<E: RenderElement<GlesRenderer>>(
    r: &mut GlesRenderer,
    elements: &[E],
    picture: Picture,
    buffer: &WlBuffer,
    offer: Option<&DmabufOffer>,
) -> Result<(), String> {
    match check_dmabuf(buffer, picture.turn.transform_size(picture.region.size), offer)? {
        Some(dmabuf) => render_region_to_dmabuf(r, elements, picture, dmabuf),
        None => render_region_to_shm(r, elements, picture, buffer),
    }
}

/// Render `elements` (front to back) into the client's `dmabuf`. Waits for the GPU, so the client can read it at once.
fn render_region_to_dmabuf<E: RenderElement<GlesRenderer>>(
    r: &mut GlesRenderer,
    elements: &[E],
    picture: Picture,
    mut dmabuf: Dmabuf,
) -> Result<(), String> {
    // `UWC_DEBUG_REFUSE=1`: like a driver that cannot draw into the memory of a client.
    if std::env::var_os("UWC_DEBUG_REFUSE").is_some() {
        return Err("refused for a test".into());
    }
    let Picture { size, region, turn, scale, clear } = picture;
    if region == Rectangle::from_size(size) {
        let mut fb = r.bind(&mut dmabuf).map_err(|e| format!("bind the client's dmabuf: {e}"))?;
        let mut tracker = OutputDamageTracker::new(turn.transform_size(size), scale, turn);
        let result = tracker.render_output(r, &mut fb, 0, elements, clear).map_err(|e| format!("render: {e:?}"))?;
        return result.sync.wait().map_err(|e| format!("waiting for the GPU: {e:?}"));
    }
    // A part goes by way of a picture of everything: moving the elements instead would leave behind what their
    // shaders cut off (rounded corners).
    let (mut whole, part) = render_whole(r, elements, picture)?;
    let from = r.bind(&mut whole).map_err(|e| format!("bind: {e}"))?;
    let mut to = r.bind(&mut dmabuf).map_err(|e| format!("bind the client's dmabuf: {e}"))?;
    r.blit(&from, &mut to, part, Rectangle::from_size(part.size), TextureFilter::Nearest)
        .map_err(|e| format!("copy: {e}"))?;
    // Safety: it only waits for what was drawn so far.
    r.with_context(|gl| unsafe { gl.Finish() }).map_err(|e| format!("waiting for the GPU: {e}"))
}

/// Render `elements` (front to back) for the whole output into a texture; also where in it the wanted part is.
fn render_whole<E: RenderElement<GlesRenderer>>(
    r: &mut GlesRenderer,
    elements: &[E],
    picture: Picture,
) -> Result<(GlesTexture, Rectangle<i32, Physical>), String> {
    let Picture { size, scale, region, turn, clear } = picture;
    // (Turned the other way: smithay's transforms are those of the panel, not of the picture.)
    let region = turn.invert().transform_rect_in(region, &size);
    let size = turn.transform_size(size);
    let mut tex: GlesTexture =
        r.create_buffer(Fourcc::Abgr8888, (size.w, size.h).into()).map_err(|e| format!("offscreen buffer: {e}"))?;
    let mut fb = r.bind(&mut tex).map_err(|e| format!("bind: {e}"))?;
    let mut tracker = OutputDamageTracker::new(size, scale, turn);
    tracker.render_output(r, &mut fb, 0, elements, clear).map_err(|e| format!("render: {e:?}"))?;
    drop(fb);
    Ok((tex, region))
}

/// A time for `ready` events: CLOCK_MONOTONIC as (seconds, nanoseconds).
pub fn now() -> (u64, u32) {
    let t = smithay::utils::Clock::<smithay::utils::Monotonic>::new().now();
    let d: std::time::Duration = t.into();
    (d.as_secs(), d.subsec_nanos())
}

/// Whether `buffer` is an shm buffer a capture of `size` can be written into.
fn check_shm(buffer: &WlBuffer, size: Size<i32, Physical>) -> Result<(), String> {
    with_buffer_contents_mut(buffer, |_, len, d| {
        if !matches!(d.format, wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888) {
            return Err(format!("buffer format {:?}, expected Argb8888 or Xrgb8888", d.format));
        }
        if d.width != size.w || d.height != size.h {
            return Err(format!("buffer is {}x{}, expected {}x{}", d.width, d.height, size.w, size.h));
        }
        // Every number here came from the client: no overflow, nothing negative, all of it inside the pool.
        let end = (d.stride as i64)
            .checked_mul(d.height as i64)
            .and_then(|n| n.checked_add(d.offset as i64))
            .filter(|&e| d.offset >= 0 && d.stride >= 0 && e <= len as i64);
        if d.stride < size.w.saturating_mul(4) || end.is_none() {
            return Err("buffer stride or size too small".into());
        }
        Ok(())
    })
    .map_err(|_| "not an shm buffer".to_string())?
}

/// After this many pictures in a row that a driver did not draw into a dmabuf, there are no more of those.
const REFUSALS: u32 = 3;

impl Uwc {
    /// How drawing into `buffer` went. A driver that keeps refusing the memory of a client is not offered any more, so
    /// that programs go on with shared memory instead of failing forever.
    pub fn capture_went(&mut self, buffer: &WlBuffer, how: &Result<(), String>) {
        if get_dmabuf(buffer).is_err() {
            return;
        }
        let Err(e) = how else {
            self.captures.refused = 0;
            return;
        };
        self.captures.refused += 1;
        if self.captures.refused == REFUSALS && self.captures.dmabuf.take().is_some() {
            tracing::warn!("captures go through shared memory from now on, drawing into dmabufs keeps failing: {e}");
        }
    }

    /// What captures may be written into besides shm: with a video card, and `capture-dmabuf` at least at `least`.
    pub fn dmabuf_offer(&self, least: Dmabufs) -> Option<&DmabufOffer> {
        self.captures.dmabuf.as_ref().filter(|_| self.config.capture_dmabuf >= least)
    }

    /// Run `f` with the backend's renderer, if this backend has one.
    pub fn with_renderer<T>(&mut self, f: impl FnOnce(&mut Uwc, &mut GlesRenderer) -> T) -> Option<T> {
        // Check before taking: a failed match must not leave the backend taken.
        if !matches!(self.backend, Backend::Winit(_) | Backend::Udev(_)) {
            return None;
        }
        let mut backend = std::mem::take(&mut self.backend);
        let out = match &mut backend {
            Backend::Winit(w) => Some(f(self, w.backend.renderer())),
            Backend::Udev(u) => u.renderer_mut().map(|r| f(self, r)),
            _ => None,
        };
        self.backend = backend;
        out
    }

    /// The pixel size a capture of window `id` has: its geometry at the output scale.
    pub fn window_capture_size(&self, id: u32) -> Option<Size<i32, Physical>> {
        let c = &self.clients[self.client_index(id)?];
        let s = c.size().to_f64().to_physical(self.output_scale()).to_i32_round();
        (c.mapped && s.w > 0 && s.h > 0).then_some(s)
    }

    /// A closing window's last frame, to fade out over `close-ms` (`crate::ghosts::Ghost`). None
    /// when the option is off, the window was not visible or had nothing to show, or this backend
    /// cannot render (headless), so closing there stays instant.
    pub fn closing_ghost(&mut self, i: usize) -> Option<Ghost> {
        let c = &self.clients[i];
        if self.config.close_ms <= 0.0 || !self.visible(c) || !c.surface().is_some_and(|s| s.is_alive()) {
            return None;
        }
        let pl = self.place(c);
        // What the window is drawn at now: its own scale on the view's zoom, at the output scale.
        let k = (pl.zoom * self.output_scale()).clamp(1.0, 8.0);
        let size = c.size();
        if size.w <= 0 || size.h <= 0 {
            return None;
        }
        let deco = self.deco_for(c);
        let focused = self.focus == Some(c.id);
        let blur = self.window_blur(c, &deco);
        let plane = Plane::Pass(match c.fullscreen {
            true => Pass::Fullscreen,
            _ if self.in_pass(self.mon_of(c), Pass::Over).any(|o| o.id == c.id) => Pass::Over,
            _ => Pass::Canvas,
        });
        let pin = if c.fullscreen { Some(self.fullscreen_at(c)) } else { c.pin };
        let (canvas, pin_mon, scale, fullscreen, fs_mon) = (c.canvas, c.pin_mon, c.scale, c.fullscreen, c.fs_mon);
        let px = Size::from(((size.w as f64 * k).round() as i32, (size.h as f64 * k).round() as i32));
        let buffer = self
            .with_renderer(|state, r| {
                let c = &state.clients[i];
                let g = c.geo_loc().to_f64();
                let at: Point<i32, Physical> = Point::<f64, Physical>::from((-g.x * k, -g.y * k)).to_i32_round();
                let elements = state.content_elements(r, c, at, k);
                render_to_memory(r, &elements, px, k)
            })
            .unwrap_or_else(|| Err("this backend cannot render (headless)".into()))
            .ok()?;
        Some(Ghost {
            buffer,
            k,
            size,
            canvas,
            pin,
            pin_mon,
            scale,
            fullscreen,
            fs_mon,
            plane,
            deco: (*deco).clone(),
            focused,
            alpha: 1.0,
            scale_fx: 1.0,
            shrink_to: self.config.open_scale,
            fade_ms: self.config.close_ms,
            deco_ids: std::array::from_fn(|_| smithay::backend::renderer::element::Id::new()),
            blur,
        })
    }

    /// Draw window `id` alone (its surfaces, no decoration, unzoomed, at the output scale) into `buffer`.
    pub fn capture_window(&mut self, id: u32, buffer: &WlBuffer) -> Result<(), String> {
        let size = self.window_capture_size(id).ok_or("the window is gone or has no size")?;
        let offer = self.dmabuf_offer(Dmabufs::All).cloned();
        check_buffer(buffer, size, offer.as_ref())?;
        let scale = self.output_scale();
        // Transparent around the window.
        let region = Rectangle::from_size(size);
        let picture = Picture { size, scale, region, turn: Transform::Normal, clear: [0.0; 4] };
        let res = self.with_renderer(|state, r| {
            let Some(i) = state.client_index(id) else { return Err("the window is gone".to_string()) };
            let c = &state.clients[i];
            // The geometry's top-left at 0,0 (the surface may start further out, e.g. client shadows).
            let g = c.geo_loc().to_f64().to_physical(scale);
            let at: Point<i32, Physical> = Point::<f64, Physical>::from((-g.x, -g.y)).to_i32_round();
            if state.deco_for(c).hide_from_capture {
                let all = Rectangle::from_size(size).to_f64();
                let black = crate::render::black_box(None, &c.deco_ids[1], state.deco_commit, all, 0.0);
                return render_into(r, &[black], picture, buffer, offer.as_ref());
            }
            let elements = state.content_elements(r, c, at, scale);
            render_into(r, &elements, picture, buffer, offer.as_ref())
        });
        res.unwrap_or_else(|| Err("this backend cannot render (headless)".into()))
    }
}

/// Render `elements` (front to back) at `size` into a memory buffer (a closing window's last
/// frame): transparent around them, like a capture without the copy into the buffer of a client.
pub fn render_to_memory<E: RenderElement<GlesRenderer>>(
    r: &mut GlesRenderer,
    elements: &[E],
    size: Size<i32, Physical>,
    scale: f64,
) -> Result<MemoryRenderBuffer, String> {
    let bsize: Size<i32, Buffer> = (size.w, size.h).into();
    let mut tex: GlesTexture =
        r.create_buffer(Fourcc::Abgr8888, bsize).map_err(|e| format!("offscreen buffer: {e}"))?;
    let pixels = {
        let mut fb = r.bind(&mut tex).map_err(|e| format!("bind: {e}"))?;
        let mut tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
        tracker.render_output(r, &mut fb, 0, elements, [0.0; 4]).map_err(|e| format!("render: {e:?}"))?;
        let area = Rectangle::<i32, Buffer>::from_size(bsize);
        let mapping = r.copy_framebuffer(&fb, area, Fourcc::Argb8888).map_err(|e| format!("read back: {e}"))?;
        r.map_texture(&mapping).map_err(|e| format!("map: {e}"))?.to_vec()
    };
    // The read-back is in Argb8888 (GL_BGRA) byte order, like the shm captures, not Abgr8888.
    Ok(MemoryRenderBuffer::from_slice(&pixels, Fourcc::Argb8888, (size.w, size.h), 1, Transform::Normal, None))
}

/// Render `elements` (front to back) into the shm `buffer`, whose size was checked.
fn render_region_to_shm<E: RenderElement<GlesRenderer>>(
    r: &mut GlesRenderer,
    elements: &[E],
    picture: Picture,
    buffer: &WlBuffer,
) -> Result<(), String> {
    let (mut whole, region) = render_whole(r, elements, picture)?;
    let mapping = {
        let fb = r.bind(&mut whole).map_err(|e| format!("bind: {e}"))?;
        let area =
            Rectangle::<i32, Buffer>::new((region.loc.x, region.loc.y).into(), (region.size.w, region.size.h).into());
        r.copy_framebuffer(&fb, area, Fourcc::Argb8888).map_err(|e| format!("read back: {e}"))?
    };
    let pixels = r.map_texture(&mapping).map_err(|e| format!("map: {e}"))?;
    let (w, h) = (region.size.w, region.size.h);
    let row = (w * 4) as usize;
    with_buffer_contents_mut(buffer, |ptr, len, d| {
        for y in 0..h as usize {
            // smithay renders offscreen textures upright, so their read-back rows are already top-down
            // (its mapping says `flipped`, which holds for the GL framebuffer, not here; checked
            // with asymmetric pictures in tests/nested.py).
            let src_y = y;
            let dst = d.offset as usize + y * d.stride as usize;
            if dst + row > len {
                break;
            }
            // Safety: the shm pool is mapped for `len` bytes and we stay inside it.
            unsafe { std::ptr::copy_nonoverlapping(pixels[src_y * row..].as_ptr(), ptr.add(dst), row) };
        }
    })
    .map_err(|_| "not an shm buffer".to_string())
}
