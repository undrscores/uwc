//! A monitor on another video card than the one that draws. The card that draws makes the whole picture in a buffer
//! both can use, and the other one puts it on the monitor as if it were a window that covers everything. When the
//! two have no such buffer (or `UWC_GPU_COPY=memory` says not to try), the picture goes by way of main memory.

use smithay::{
    backend::{
        allocator::{
            dmabuf::{AsDmabuf, Dmabuf},
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
            Allocator, Fourcc, Modifier,
        },
        drm::DrmDeviceFd,
        renderer::{
            damage::OutputDamageTracker,
            element::{Element, Id, Kind, RenderElement},
            gles::{GlesError, GlesFrame, GlesRenderer, GlesTexProgram, GlesTexture, Uniform},
            utils::{CommitCounter, DamageBag, DamageSet, DamageSnapshot, OpaqueRegions},
            Bind, ExportMem, ImportDma, ImportMem, Offscreen, Renderer,
        },
    },
    utils::{Buffer, Physical, Point, Rectangle, Scale, Size, Transform},
};

/// What is drawn on the monitor: its size in pixels (upright), its scale and what is behind everything.
#[derive(Debug, Clone, Copy)]
pub struct Picture {
    pub size: Size<i32, Physical>,
    pub scale: f64,
    pub clear: [f32; 4],
}

/// The pictures of one monitor on their way from the card that draws them to the one that shows them.
pub struct Across {
    size: Size<i32, Physical>,
    scale: f64,
    /// For a monitor in HDR mode: 10 bits a color.
    fine: bool,
    way: Way,
    tracker: OutputDamageTracker,
    /// What is in the buffers cannot be built on: nothing was drawn yet, or something went wrong on the way.
    fresh: bool,
    id: Id,
    damage: DamageBag<i32, Buffer>,
}

enum Way {
    /// A buffer of the card that draws, and what it is for the other one.
    Shared { buffer: Dmabuf, texture: GlesTexture },
    /// A picture of the card that draws, the same in main memory (of this format), and in the other card.
    Copied { drawn: GlesTexture, format: Fourcc, pixels: Vec<u8>, texture: GlesTexture },
}

/// Of the buffer they share, the first that both can use: without transparency, as it is all there is on the monitor.
const FORMATS: &[Fourcc] = &[Fourcc::Xrgb8888];
const FINE: &[Fourcc] = &[Fourcc::Xrgb2101010, Fourcc::Xbgr2101010];
/// In the card that draws, and in main memory: what can be read back everywhere. 4 bytes a pixel.
const COPY: (Fourcc, Fourcc) = (Fourcc::Abgr8888, Fourcc::Argb8888);
const FINE_COPY: (Fourcc, Fourcc) = (Fourcc::Abgr2101010, Fourcc::Abgr2101010);

impl Across {
    /// `from` draws, with buffers of `gbm`, and `to` shows; in 10 bits if `fine`.
    pub fn new(
        from: &mut GlesRenderer,
        gbm: &GbmDevice<DrmDeviceFd>,
        to: &mut GlesRenderer,
        picture: Picture,
        fine: bool,
    ) -> Result<Across, String> {
        let Picture { size, scale, .. } = picture;
        let shared = if std::env::var("UWC_GPU_COPY").is_ok_and(|v| v == "memory") {
            Err("UWC_GPU_COPY says so".to_string())
        } else {
            Way::shared(from, gbm, to, size, if fine { FINE } else { FORMATS })
        };
        let way = match shared {
            Ok(way) => {
                tracing::info!("the cards share a buffer of {}x{}", size.w, size.h);
                way
            }
            Err(e) => {
                tracing::info!("the picture goes from card to card through main memory: {e}");
                let copied = Way::copied(from, to, size, if fine { FINE_COPY } else { COPY });
                // (Better coarse than nothing.)
                copied.or_else(|e| if fine { Way::copied(from, to, size, COPY) } else { Err(e) })?
            }
        };
        let tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
        Ok(Across { size, scale, fine, way, tracker, fresh: true, id: Id::new(), damage: DamageBag::default() })
    }

    pub fn fits(&self, picture: Picture, fine: bool) -> bool {
        self.size == picture.size && self.scale == picture.scale && self.fine == fine
    }

    /// Draw what changed in `elements` (front to back) with `from`, and hand it to `to`. The buffer must not be on its
    /// way to the monitor any more.
    pub fn draw<E: RenderElement<GlesRenderer>>(
        &mut self,
        from: &mut GlesRenderer,
        to: &mut GlesRenderer,
        elements: &[E],
        picture: Picture,
    ) -> Result<Shown, String> {
        // (True until all went well.)
        let age = usize::from(!std::mem::replace(&mut self.fresh, true));
        let all = Rectangle::from_size(self.size);
        let (texture, changed) = match &mut self.way {
            Way::Shared { buffer, texture } => {
                let mut fb = from.bind(buffer).map_err(|e| format!("bind: {e}"))?;
                let drawn = self.tracker.render_output(from, &mut fb, age, elements, picture.clear);
                let drawn = drawn.map_err(|e| format!("render: {e:?}"))?;
                if drawn.damage.is_some() {
                    to.wait(&drawn.sync).map_err(|e| format!("waiting for the other card: {e}"))?;
                }
                (texture, drawn.damage.cloned())
            }
            Way::Copied { drawn: target, format, pixels, texture } => {
                let mut fb = from.bind(target).map_err(|e| format!("bind: {e}"))?;
                let drawn = self.tracker.render_output(from, &mut fb, age, elements, picture.clear);
                let changed = drawn.map_err(|e| format!("render: {e:?}"))?.damage.cloned();
                if let Some(changed) = &changed {
                    // One piece, with all that changed in it.
                    let piece = changed.iter().copied().reduce(Rectangle::merge).unwrap_or(all);
                    let piece = to_buffer(piece.intersection(all).unwrap_or(all));
                    let mapping = from.copy_framebuffer(&fb, piece, *format).map_err(|e| format!("read: {e}"))?;
                    let read = from.map_texture(&mapping).map_err(|e| format!("map: {e}"))?;
                    paste(pixels, self.size.w, read, piece);
                    to.update_memory(texture, pixels, piece).map_err(|e| format!("write: {e}"))?;
                }
                (texture, changed)
            }
        };
        self.fresh = false;
        if let Some(changed) = changed {
            self.damage.add(changed.into_iter().filter_map(|r| r.intersection(all)).map(to_buffer));
        }
        let (id, damage) = (self.id.clone(), self.damage.snapshot());
        Ok(Shown::new(id, texture.clone(), self.size, all, damage))
    }
}

impl Way {
    fn shared(
        from: &mut GlesRenderer,
        gbm: &GbmDevice<DrmDeviceFd>,
        to: &mut GlesRenderer,
        size: Size<i32, Physical>,
        formats: &[Fourcc],
    ) -> Result<Way, String> {
        // (Not `Invalid`: that is whatever a driver likes, and here there are two.)
        let read = to.dmabuf_formats();
        let write = from.egl_context().dmabuf_render_formats();
        let modifiers = |code: Fourcc| -> Vec<Modifier> {
            let both = read.intersection(write).filter(|f| f.code == code && f.modifier != Modifier::Invalid);
            both.map(|f| f.modifier).collect()
        };
        let can = |code: &Fourcc| Some((*code, modifiers(*code))).filter(|(_, m)| !m.is_empty());
        let (format, modifiers) = formats.iter().find_map(can).ok_or("there is no kind of buffer that both can use")?;
        let mut buffer = GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING)
            .create_buffer(size.w as u32, size.h as u32, format, &modifiers)
            .map_err(|e| format!("allocating: {e}"))?
            .export()
            .map_err(|e| format!("exporting: {e}"))?;
        from.bind(&mut buffer).map_err(|e| format!("drawing into it: {e}"))?;
        let texture = to.import_dmabuf(&buffer, None).map_err(|e| format!("importing it: {e}"))?;
        Ok(Way::Shared { buffer, texture })
    }

    fn copied(
        from: &mut GlesRenderer,
        to: &mut GlesRenderer,
        size: Size<i32, Physical>,
        (there, format): (Fourcc, Fourcc),
    ) -> Result<Way, String> {
        let whole = to_buffer(Rectangle::from_size(size)).size;
        let drawn = from.create_buffer(there, whole).map_err(|e| format!("a texture: {e}"))?;
        let pixels = vec![0; size.w as usize * size.h as usize * 4];
        let texture = to.import_memory(&pixels, format, whole, false).map_err(|e| format!("a texture: {e}"))?;
        Ok(Way::Copied { drawn, format, pixels, texture })
    }
}

/// (Upright and pixel for pixel, they are the same.)
pub fn to_buffer(r: Rectangle<i32, Physical>) -> Rectangle<i32, Buffer> {
    Rectangle::new((r.loc.x, r.loc.y).into(), (r.size.w, r.size.h).into())
}

/// Put the rows of `piece` in their place in a picture that is `width` pixels wide (4 bytes each).
fn paste(whole: &mut [u8], width: i32, piece: &[u8], at: Rectangle<i32, Buffer>) {
    let row = at.size.w as usize * 4;
    for (y, line) in piece.chunks_exact(row).take(at.size.h as usize).enumerate() {
        let start = ((at.loc.y as usize + y) * width as usize + at.loc.x as usize) * 4;
        whole[start..start + row].copy_from_slice(line);
    }
}

/// A picture of a whole monitor, to be drawn on another one.
pub struct Shown {
    id: Id,
    texture: GlesTexture,
    size: Size<i32, Physical>,
    /// Where on the monitor.
    at: Rectangle<i32, Physical>,
    damage: DamageSnapshot<i32, Buffer>,
    /// The shader that draws it, if not the ordinary one.
    through: Option<(GlesTexProgram, Vec<Uniform<'static>>)>,
    /// The table that one looks things up in (icc.rs).
    table: Option<GlesTexture>,
}

impl Shown {
    pub fn new(
        id: Id,
        texture: GlesTexture,
        size: Size<i32, Physical>,
        at: Rectangle<i32, Physical>,
        damage: DamageSnapshot<i32, Buffer>,
    ) -> Shown {
        Shown { id, texture, size, at, damage, through: None, table: None }
    }

    pub fn through(
        self,
        program: GlesTexProgram,
        uniforms: Vec<Uniform<'static>>,
        table: Option<GlesTexture>,
    ) -> Shown {
        Shown { through: Some((program, uniforms)), table, ..self }
    }

    /// Where on the monitor a piece of the picture is, relative to all of it. (Larger or smaller, a pixel is mixed
    /// with the ones next to it.)
    fn piece(&self, r: Rectangle<i32, Buffer>) -> Rectangle<i32, Physical> {
        let r = Rectangle::new((r.loc.x, r.loc.y).into(), (r.size.w, r.size.h).into());
        if self.at.size == self.size {
            return r;
        }
        let by = Scale::from((
            f64::from(self.at.size.w) / f64::from(self.size.w),
            f64::from(self.at.size.h) / f64::from(self.size.h),
        ));
        let mut r = r.to_f64().upscale(by).to_i32_up();
        let more = Point::from((by.x.ceil() as i32 + 1, by.y.ceil() as i32 + 1));
        r.loc -= more;
        r.size += more.to_size().upscale(2);
        r.intersection(Rectangle::from_size(self.at.size)).unwrap_or_default()
    }
}

impl Element for Shown {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.damage.current_commit()
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        to_buffer(Rectangle::from_size(self.size)).to_f64()
    }

    fn geometry(&self, _: Scale<f64>) -> Rectangle<i32, Physical> {
        self.at
    }

    fn damage_since(&self, _: Scale<f64>, commit: Option<CommitCounter>) -> DamageSet<i32, Physical> {
        let Some(damage) = self.damage.damage_since(commit) else {
            return DamageSet::from_slice(&[Rectangle::from_size(self.at.size)]);
        };
        damage.iter().map(|r| self.piece(*r)).collect()
    }

    fn opaque_regions(&self, _: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::from_slice(&[Rectangle::from_size(self.at.size)])
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for Shown {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        let (program, uniforms) = match &self.through {
            Some((program, uniforms)) => (Some(program), uniforms.as_slice()),
            None => (None, &[][..]),
        };
        if let Some(table) = &self.table {
            crate::icc::at_hand(frame, table)?;
        }
        let turn = Transform::Normal;
        frame.render_texture_from_to(&self.texture, src, dst, damage, opaque, turn, 1.0, program, uniforms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_piece_goes_in_its_place() {
        let mut whole = vec![0; 4 * 3 * 4];
        paste(&mut whole, 4, &[7; 2 * 2 * 4], Rectangle::new((1, 1).into(), (2, 2).into()));
        let pixels: Vec<u8> = whole.chunks(4).map(|p| p[0]).collect();
        assert_eq!(pixels, [0, 0, 0, 0, 0, 7, 7, 0, 0, 7, 7, 0]);
    }
}
