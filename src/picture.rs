//! `background-image`: a picture behind everything that is part of the canvas, so it pans and zooms with it (a
//! wallpaper program's picture stays put), tiled or once, or at a pace of its own (`background-image-parallax`), as
//! if it lay farther away. `fill` is the plain wallpaper: it covers each monitor and does not move.
//!
//! PNG and JPEG files are read and scaled down in a thread; what was there stays until the new one can be drawn, and
//! then fades over (`layer-ms`). A picture is kept at full size, half, a quarter and so on, and drawn from the one
//! nearest to its size on the screen: zoomed out it would shimmer otherwise. Each has a frame of one pixel, the
//! opposite edge's when it is tiled, so no seam shows where the tiles meet.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{Element, Id, Kind, RenderElement, UnderlyingStorage},
            gles::{ffi, GlesError, GlesFrame, GlesRenderer, GlesTexProgram, GlesTexture},
            utils::CommitCounter,
            ImportMem,
        },
    },
    reexports::calloop::channel,
    utils::{Buffer, Physical, Rectangle, Scale, Size, Transform},
};

use crate::{
    canvas::TAGCOUNT,
    config::{stamp, Stamp},
    deco::{u1, u2, Shaders},
    render::UwcElement,
    state::Uwc,
};

/// Pixels a picture may have: half a gigabyte once it is unpacked.
const MAX_PIXELS: usize = 1 << 27;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Tile,
    Once,
    Fill,
}

/// A file, and whether its frame is made for tiling.
type Key = (PathBuf, bool);

/// RGBA, premultiplied.
#[derive(Debug, PartialEq)]
struct Pixels {
    w: usize,
    h: usize,
    data: Vec<u8>,
}

/// A picture as the thread hands it over: at full size, half, a quarter..., each with its frame.
pub struct Decoded {
    size: (f64, f64),
    opaque: bool,
    levels: Vec<Pixels>,
}

struct Loaded {
    size: (f64, f64),
    opaque: bool,
    /// Level (0 = full size) and texture; the largest are left out if the GPU cannot hold them.
    levels: Vec<(i32, GlesTexture)>,
}

#[derive(Default)]
struct Entry {
    /// The file's time when it was read.
    stamp: Option<Stamp>,
    /// Reading it is over, whether it worked or not.
    done: bool,
    /// Read, for the next frame to give to the GPU.
    fresh: Option<Decoded>,
    loaded: Option<Loaded>,
    /// Counts what was given to the GPU.
    serial: u32,
}

type Answer = (Key, Option<Stamp>, Result<Decoded, String>);

#[derive(Default)]
pub struct Pictures {
    of: HashMap<Key, Entry>,
    /// Over IPC: of tags that have none of their own in the config.
    of_tags: [Option<String>; TAGCOUNT],
    /// The one drawn, the one it takes the place of, and how far that is (0 to 1).
    now: Option<Key>,
    before: Option<Key>,
    fade: f64,
    ids: Option<[Id; 2]>,
    /// What was drawn last per monitor and slot: another picture, place or fade is new content.
    drawn: HashMap<(usize, usize), (Drawn, CommitCounter)>,
    sender: Option<channel::Sender<Answer>>,
}

/// How a picture lies on a monitor.
#[derive(Debug, Clone, PartialEq)]
struct Drawn {
    key: Key,
    serial: u32,
    level: usize,
    /// Where in the picture the monitor's top-left corner is, and how much of it the monitor shows (1 = all).
    from: (f64, f64),
    span: (f64, f64),
    /// Its size on the monitor, physical px.
    size: (f64, f64),
    tile: bool,
    alpha: f32,
}

impl Uwc {
    fn picture_key(&self) -> Option<Key> {
        let tag = crate::canvas::lowest_tag(self.tagset);
        let own = self.config.tag_looks[tag].background_image.as_ref().or(self.pictures.of_tags[tag].as_ref());
        let file = own.unwrap_or(&self.config.background_image);
        self.picture_key_of(file)
    }

    fn picture_key_of(&self, file: &str) -> Option<Key> {
        let tile = self.config.background_image_mode == Mode::Tile;
        (!file.is_empty()).then(|| (crate::config::resolve(file, &self.config.dir), tile))
    }

    /// IPC `tag-picture`: the one behind this tag, if the config has none for it.
    pub fn set_tag_picture(&mut self, tag: usize, file: Option<String>) {
        self.pictures.of_tags[tag] = file;
        self.pictures_refresh();
        self.damage();
    }

    /// The config was applied: read files again that changed or could not be read, and forget the ones not in use.
    pub fn pictures_refresh(&mut self) {
        let looks = self.config.tag_looks.iter().filter_map(|l| l.background_image.as_ref());
        let looks = looks.chain(self.pictures.of_tags.iter().flatten());
        let mut used: Vec<Key> =
            looks.chain([&self.config.background_image]).filter_map(|f| self.picture_key_of(f)).collect();
        used.extend(self.pictures.now.clone());
        used.extend(self.pictures.before.clone());
        self.pictures.of.retain(|k, e| used.contains(k) && (!e.done || e.fresh.is_some() || e.loaded.is_some()));
        let changed = |(k, e): (&Key, &Entry)| (e.stamp != stamp(&k.0)).then(|| k.clone());
        for key in self.pictures.of.iter().filter_map(changed).collect::<Vec<_>>() {
            self.picture_load(key);
        }
    }

    /// Read a file in a thread. What it showed before stays until then.
    fn picture_load(&mut self, key: Key) {
        if self.pictures.sender.is_none() {
            let (tx, rx) = channel::channel::<Answer>();
            let handler = |e, _: &mut (), state: &mut Uwc| {
                if let channel::Event::Msg(m) = e {
                    state.picture_read(m);
                }
            };
            if let Err(e) = self.loop_handle.insert_source(rx, handler) {
                tracing::warn!("background-image: {e}");
                return;
            }
            self.pictures.sender = Some(tx);
        }
        let Some(tx) = self.pictures.sender.clone() else { return };
        let stamp = stamp(&key.0);
        let e = self.pictures.of.entry(key.clone()).or_default();
        (e.stamp, e.done) = (stamp, false);
        std::thread::spawn(move || {
            let res = read(&key.0).map(|p| decoded(p, key.1));
            let _ = tx.send((key, stamp, res));
        });
    }

    fn picture_read(&mut self, (key, stamp, res): Answer) {
        // (Unless the file changed again meanwhile, or is not wanted any more.)
        let Some(e) = self.pictures.of.get_mut(&key).filter(|e| e.stamp == stamp) else { return };
        e.done = true;
        let file = key.0.display().to_string();
        match res {
            Ok(d) => {
                e.fresh = Some(d);
                self.shaders.errors.remove(&file);
            }
            Err(msg) => {
                tracing::warn!("background-image {file}: {msg}");
                e.loaded = None;
                self.shaders.errors.insert(file, msg);
            }
        }
        self.damage();
    }

    /// Another picture takes the place of the one that is drawn once it can be drawn itself.
    fn picture_change(&mut self) {
        let want = self.picture_key();
        if let Some(key) = want.as_ref().filter(|k| !self.pictures.of.contains_key(k)) {
            self.picture_load(key.clone());
        }
        let p = &mut self.pictures;
        if p.now == want || !want.as_ref().is_none_or(|k| p.of.get(k).is_some_and(|e| e.done)) {
            return;
        }
        // Going back to the one that is still fading out: the other way round from here.
        let back = p.before == want && p.fade < 1.0;
        p.before = std::mem::replace(&mut p.now, want);
        p.fade = if back { 1.0 - p.fade } else { 0.0 };
        if self.config.deco.layer_ms <= 0.0 {
            (p.fade, p.before) = (1.0, None);
        }
        self.begin_anim();
    }

    pub fn picture_fading(&self) -> bool {
        self.pictures.fade < 1.0 && (self.pictures.now.is_some() || self.pictures.before.is_some())
    }

    pub fn step_picture(&mut self, dt: f64) -> bool {
        if !self.picture_fading() {
            return false;
        }
        let p = &mut self.pictures;
        p.fade = (p.fade + dt * 1000.0 / self.config.deco.layer_ms.max(1.0)).min(1.0);
        if p.fade >= 1.0 {
            p.before = None;
            self.pictures_refresh();
        }
        self.redraw = true;
        self.picture_fading()
    }

    /// The picture on monitor `m`, and the one it takes the place of. Front to back.
    pub fn picture_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: Option<&Shaders>,
        m: usize,
        scale: f64,
    ) -> Vec<UwcElement> {
        self.picture_change();
        let (Some(program), true) =
            (shaders.and_then(|s| s.picture.as_ref()), self.pictures.now.is_some() || self.pictures.before.is_some())
        else {
            return Vec::new();
        };
        if self.picture_fading() {
            self.animating = true;
        }
        let (w, h) = self.screen_size_of(m);
        let screen = (w * scale, h * scale);
        let geo = Rectangle::from_size(Size::from((screen.0.round() as i32, screen.1.round() as i32)));
        let mode = self.config.background_image_mode;
        let vp = self.viewport_of(m);
        let far = seen(&vp, (w, h), self.config.background_image_parallax);
        let p = &mut self.pictures;
        let mut out = Vec::new();
        let fade = p.fade as f32;
        // The old one stays as it is under a new one that covers it, else both would let the colour behind through.
        let covers = mode != Mode::Once && p.now.as_ref().is_some_and(|k| p.of.get(k).is_some_and(Entry::opaque));
        let under = if covers { 1.0 } else { 1.0 - fade };
        for (slot, key, alpha) in [(0, p.now.clone(), fade), (1, p.before.clone(), under)] {
            let Some(key) = key else { continue };
            let Some(e) = p.of.get_mut(&key) else { continue };
            e.upload(renderer);
            let Some(l) = e.loaded.as_ref().filter(|l| !l.levels.is_empty()) else { continue };
            let px = match mode {
                Mode::Fill => (screen.0 / l.size.0).max(screen.1 / l.size.1),
                _ => self.config.background_image_scale * far.2 * scale,
            };
            let size = (l.size.0 * px, l.size.1 * px);
            let from = match mode {
                Mode::Fill => ((1.0 - screen.0 / size.0) / 2.0, (1.0 - screen.1 / size.1) / 2.0),
                _ => (far.0 * far.2 * scale / size.0, far.1 * far.2 * scale / size.1),
            };
            let from = if mode == Mode::Tile { (from.0.rem_euclid(1.0), from.1.rem_euclid(1.0)) } else { from };
            let span = (screen.0 / size.0, screen.1 / size.1);
            if mode == Mode::Once
                && (from.0 >= 1.0 || from.1 >= 1.0 || from.0 + span.0 <= 0.0 || from.1 + span.1 <= 0.0)
            {
                continue;
            }
            let level = nearest(px, l.levels.iter().map(|l| l.0));
            let (now, texture) = (
                Drawn { serial: e.serial, level, from, span, size, tile: mode == Mode::Tile, alpha, key },
                l.levels[level].1.clone(),
            );
            let (was, commit) = p.drawn.entry((m, slot)).or_insert_with(|| (now.clone(), CommitCounter::default()));
            if *was != now {
                commit.increment();
                *was = now.clone();
            }
            let id = p.ids.get_or_insert_with(|| [Id::new(), Id::new()])[slot].clone();
            let program = program.clone();
            out.push(UwcElement::from(PictureElement { id, commit: *commit, geo, texture, program, now }));
        }
        out
    }
}

/// The part of the picture's plane a monitor of `size` logical px shows: its top-left corner and the zoom. With a
/// parallax of 1 that is the canvas, with 0 it never moves from what the home view shows.
fn seen(vp: &crate::canvas::Viewport, size: (f64, f64), parallax: f64) -> (f64, f64, f64) {
    let zoom = vp.zoom.powf(parallax);
    let along = |at: f64, size: f64| {
        let middle = size / 2.0;
        middle + parallax * (at + middle / vp.zoom - middle) - middle / zoom
    };
    (along(vp.x, size.0), along(vp.y, size.1), zoom)
}

/// The index of the smallest level that is not smaller than it is drawn, at `px` screen px per picture px.
fn nearest(px: f64, levels: impl Iterator<Item = i32>) -> usize {
    let want = (1.0 / px.max(1e-9)).log2().floor() as i32;
    levels.enumerate().take_while(|(i, l)| *i == 0 || *l <= want).last().map_or(0, |(i, _)| i)
}

impl Entry {
    fn opaque(&self) -> bool {
        match (&self.fresh, &self.loaded) {
            (Some(d), _) => d.opaque,
            (_, l) => l.as_ref().is_some_and(|l| l.opaque),
        }
    }

    fn upload(&mut self, r: &mut GlesRenderer) {
        let Some(d) = self.fresh.take() else { return };
        let mut most = 0;
        // Safety: GL writes one number into `most`, which outlives the call.
        let asked = r.with_context(|gl| unsafe { gl.GetIntegerv(ffi::MAX_TEXTURE_SIZE, &mut most) });
        let most = if asked.is_ok() && most > 0 { most as usize } else { 4096 };
        let mut levels = Vec::new();
        for (i, p) in d.levels.iter().enumerate().filter(|(_, p)| p.w <= most && p.h <= most) {
            match r.import_memory(&p.data, Fourcc::Abgr8888, (p.w as i32, p.h as i32).into(), false) {
                Ok(t) => levels.push((i as i32, t)),
                Err(e) => tracing::warn!("background-image: {e}"),
            }
        }
        self.serial += 1;
        self.loaded = Some(Loaded { size: d.size, opaque: d.opaque, levels });
    }
}

// ---- reading files ------------------------------------------------------------------------

fn decoded(p: Pixels, tile: bool) -> Decoded {
    let size = (p.w as f64, p.h as f64);
    let opaque = p.data.as_chunks::<4>().0.iter().all(|c| c[3] == 255);
    let mut levels = vec![p.framed(tile)];
    let mut p = p;
    while p.w > 1 || p.h > 1 {
        p = p.halved();
        levels.push(p.framed(tile));
    }
    Decoded { size, opaque, levels }
}

fn read(path: &Path) -> Result<Pixels, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let p = if data.starts_with(b"\x89PNG") {
        read_png(&data)
    } else if data.starts_with(b"\xff\xd8") {
        read_jpeg(data)
    } else {
        Err("not a PNG or JPEG file".into())
    }?;
    Some(p).filter(|p| p.w > 0 && p.h > 0 && p.data.len() == p.w * p.h * 4).ok_or_else(|| "it is empty".into())
}

fn fits(w: usize, h: usize) -> Result<(), String> {
    match w.checked_mul(h) {
        Some(n) if n <= MAX_PIXELS => Ok(()),
        _ => Err(format!("{w}x{h} is too large")),
    }
}

fn read_png(data: &[u8]) -> Result<Pixels, String> {
    let mut d = png::Decoder::new(std::io::Cursor::new(data));
    d.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut r = d.read_info().map_err(|e| e.to_string())?;
    let (w, h) = (r.info().width as usize, r.info().height as usize);
    fits(w, h)?;
    let mut buf = vec![0; r.output_buffer_size().ok_or("it is too large")?];
    let info = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
    buf.truncate(info.buffer_size());
    let grey = |c: u8, a: u8| [c, c, c, a];
    let data: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf.as_chunks::<3>().0.iter().flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => buf.as_chunks().0.iter().flat_map(|&[c, a]| grey(c, a)).collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&c| grey(c, 255)).collect(),
        png::ColorType::Indexed => return Err("its colours are not understood".into()),
    };
    let mut p = Pixels { w, h, data };
    for c in p.data.as_chunks_mut::<4>().0.iter_mut().filter(|c| c[3] != 255) {
        for i in 0..3 {
            c[i] = ((c[i] as u32 * c[3] as u32 + 127) / 255) as u8;
        }
    }
    Ok(p)
}

fn read_jpeg(data: Vec<u8>) -> Result<Pixels, String> {
    use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    let options =
        DecoderOptions::default().set_max_width(65535).set_max_height(65535).jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(data), options);
    d.decode_headers().map_err(|e| e.to_string())?;
    let (w, h) = d.dimensions().ok_or("it has no size")?;
    fits(w, h)?;
    let data = d.decode().map_err(|e| e.to_string())?;
    let turn = d.exif().map_or(1, |e| orientation(e));
    let p = Pixels { w, h, data };
    // (`read` turns away one that is not all there.)
    Ok(if p.data.len() == w * h * 4 { p.turned(turn) } else { p })
}

/// How a camera was held: the Orientation tag (1 to 8) of EXIF data, 1 if there is none.
fn orientation(exif: &[u8]) -> u16 {
    let exif = exif.strip_prefix(b"Exif\0\0").unwrap_or(exif);
    let little = exif.starts_with(b"II");
    let u16_at = |at: usize| {
        let b: [u8; 2] = exif.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if little { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let u32_at = |at: usize| {
        let b: [u8; 4] = exif.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if little { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    let find = || {
        let dir = u32_at(4)? as usize;
        let mut tags = (0..u16_at(dir)? as usize).map(|i| dir + 2 + i * 12);
        tags.find(|&t| u16_at(t) == Some(0x0112)).and_then(|t| u16_at(t + 8))
    };
    find().filter(|o| (1..=8).contains(o)).unwrap_or(1)
}

impl Pixels {
    fn new(w: usize, h: usize, at: impl Fn(usize, usize) -> [u8; 4]) -> Pixels {
        let mut data = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in 0..w {
                data.extend_from_slice(&at(x, y));
            }
        }
        Pixels { w, h, data }
    }

    fn at(&self, x: usize, y: usize) -> [u8; 4] {
        let i = (y * self.w + x) * 4;
        [self.data[i], self.data[i + 1], self.data[i + 2], self.data[i + 3]]
    }

    /// Upright, from how EXIF says it lies.
    fn turned(self, orientation: u16) -> Pixels {
        let (w, h) = (self.w, self.h);
        let (r, b) = (w - 1, h - 1);
        match orientation {
            2 => Pixels::new(w, h, |x, y| self.at(r - x, y)),
            3 => Pixels::new(w, h, |x, y| self.at(r - x, b - y)),
            4 => Pixels::new(w, h, |x, y| self.at(x, b - y)),
            5 => Pixels::new(h, w, |x, y| self.at(y, x)),
            6 => Pixels::new(h, w, |x, y| self.at(y, b - x)),
            7 => Pixels::new(h, w, |x, y| self.at(r - y, b - x)),
            8 => Pixels::new(h, w, |x, y| self.at(r - y, x)),
            _ => self,
        }
    }

    fn halved(&self) -> Pixels {
        // What part of three pixels in a row goes into pixel `i`: two halves, or if the size is odd a bit of the
        // third, so that nothing is left out.
        let parts = |i: usize, n: usize| match n {
            1 => ([1, 0, 0], 1),
            _ if n.is_multiple_of(2) => ([1, 1, 0], 2),
            _ => ([(n / 2 - i) as u64, (n / 2) as u64, (i + 1) as u64], n as u64),
        };
        Pixels::new((self.w / 2).max(1), (self.h / 2).max(1), |x, y| {
            let ((across, w), (down, h)) = (parts(x, self.w), parts(y, self.h));
            let mut sum = [0; 4];
            for (dy, b) in down.iter().enumerate().filter(|(_, b)| **b > 0) {
                for (dx, a) in across.iter().enumerate().filter(|(_, a)| **a > 0) {
                    let c = self.at(2 * x + dx, 2 * y + dy);
                    (0..4).for_each(|i| sum[i] += c[i] as u64 * a * b);
                }
            }
            sum.map(|s| ((s + w * h / 2) / (w * h)) as u8)
        })
    }

    /// With one pixel more on every side: the edge again, or the opposite one when it is tiled.
    fn framed(&self, tile: bool) -> Pixels {
        let from = |at: usize, n: usize| match at {
            0 if tile => n - 1,
            0 => 0,
            _ if at <= n => at - 1,
            _ if tile => 0,
            _ => n - 1,
        };
        Pixels::new(self.w + 2, self.h + 2, |x, y| self.at(from(x, self.w), from(y, self.h)))
    }
}

// ---- drawing ------------------------------------------------------------------------------

pub struct PictureElement {
    id: Id,
    commit: CommitCounter,
    geo: Rectangle<i32, Physical>,
    texture: GlesTexture,
    program: GlesTexProgram,
    now: Drawn,
}

impl Element for PictureElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        Rectangle::from_size(smithay::backend::renderer::Texture::size(&self.texture).to_f64())
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.geo
    }

    fn alpha(&self) -> f32 {
        self.now.alpha
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for PictureElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        let n = &self.now;
        let uniforms = [
            u2("u_from", n.from),
            u2("u_span", n.span),
            u2("u_size", n.size),
            u2("u_texels", (src.size.w - 2.0, src.size.h - 2.0)),
            u1("u_tile", if n.tile { 1.0 } else { 0.0 }),
        ];
        let program = Some(&self.program);
        frame.render_texture_from_to(
            &self.texture,
            src,
            dst,
            damage,
            &[],
            Transform::Normal,
            n.alpha,
            program,
            &uniforms,
        )
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Viewport;

    /// One byte per pixel, as grey.
    fn grey(w: usize, data: &[u8]) -> Pixels {
        Pixels::new(w, data.len() / w, |x, y| [data[y * w + x]; 4])
    }

    fn greys(p: &Pixels) -> Vec<u8> {
        p.data.as_chunks::<4>().0.iter().map(|c| c[0]).collect()
    }

    #[test]
    fn frames_and_halves() {
        let p = grey(2, &[1, 2, 3, 4]);
        assert_eq!(greys(&p.framed(true)), [4, 3, 4, 3, 2, 1, 2, 1, 4, 3, 4, 3, 2, 1, 2, 1]);
        assert_eq!(greys(&p.framed(false)), [1, 1, 2, 2, 1, 1, 2, 2, 3, 3, 4, 4, 3, 3, 4, 4]);
        assert_eq!(p.halved(), grey(1, &[3]));
        assert_eq!(grey(3, &[4, 8, 99]).halved(), grey(1, &[37]), "one row, all of it");
        assert_eq!(grey(5, &[10, 20, 30, 40, 50]).halved(), grey(2, &[18, 42]));
        let sizes: Vec<_> = decoded(grey(5, &[0; 15]), true).levels.iter().map(|l| (l.w - 2, l.h - 2)).collect();
        assert_eq!(sizes, [(5, 3), (2, 1), (1, 1)]);
    }

    #[test]
    fn photos_stand_upright() {
        // What the camera saved for 1 2 / 3 4 / 5 6, by how it was held.
        let upright = grey(2, &[1, 2, 3, 4, 5, 6]);
        for (orientation, w, saved) in [
            (1, 2, [1, 2, 3, 4, 5, 6]),
            (2, 2, [2, 1, 4, 3, 6, 5]),
            (3, 2, [6, 5, 4, 3, 2, 1]),
            (4, 2, [5, 6, 3, 4, 1, 2]),
            (5, 3, [1, 3, 5, 2, 4, 6]),
            (6, 3, [2, 4, 6, 1, 3, 5]),
            (7, 3, [6, 4, 2, 5, 3, 1]),
            (8, 3, [5, 3, 1, 6, 4, 2]),
        ] {
            assert_eq!(grey(w, &saved).turned(orientation), upright, "{orientation}");
        }
        let big = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0";
        assert_eq!(orientation(big), 6);
        assert_eq!(orientation(b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x08\0\0\0"), 8);
        assert_eq!([orientation(b""), orientation(b"II*\0\xff\xff\xff\xff"), orientation(&big[..20])], [1; 3]);
    }

    #[test]
    fn the_level_is_the_smallest_that_is_large_enough() {
        let at = |px| nearest(px, 0..5);
        assert_eq!([at(3.0), at(1.0), at(0.6), at(0.5), at(0.3), at(0.25), at(0.001)], [0, 0, 0, 1, 1, 2, 4]);
        assert_eq!(nearest(1.0, 2..5), 0, "the GPU could not hold the larger ones");
    }

    #[test]
    fn parallax() {
        let size = (1000.0, 600.0);
        let home = Viewport { x: 0.0, y: 0.0, zoom: 1.0 };
        let away = Viewport { x: 400.0, y: -200.0, zoom: 0.25 };
        assert_eq!(seen(&away, size, 1.0), (400.0, -200.0, 0.25), "it is the canvas");
        assert_eq!(seen(&away, size, 0.0), (0.0, 0.0, 1.0), "it never moves");
        for p in [0.0, 0.3, 1.0, 1.5] {
            assert_eq!(seen(&home, size, p), (0.0, 0.0, 1.0));
        }
        let panned = Viewport { x: 400.0, y: -200.0, zoom: 1.0 };
        assert_eq!(seen(&panned, size, 0.5), (200.0, -100.0, 1.0), "half as fast");
    }

    #[test]
    fn files_that_are_no_pictures() {
        let dir = std::env::temp_dir().join(format!("uwc-picture-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.png");
        assert!(read(&file).is_err());
        for bad in [&b"hello"[..], b"\x89PNG\r\n\x1a\n", b"\xff\xd8\xff\xe0"] {
            std::fs::write(&file, bad).unwrap();
            assert!(read(&file).is_err());
        }
        let mut out = Vec::new();
        {
            let mut e = png::Encoder::new(&mut out, 2, 1);
            e.set_color(png::ColorType::Rgba);
            e.write_header().unwrap().write_image_data(&[200, 100, 0, 255, 200, 100, 0, 128]).unwrap();
        }
        std::fs::write(&file, out).unwrap();
        assert_eq!(read(&file).unwrap().data, [200, 100, 0, 255, 100, 50, 0, 128], "premultiplied");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
