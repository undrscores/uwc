//! The pointer image. A real session has no host cursor, so uwc draws it: an xcursor theme image
//! (the config's `cursor-theme` / `cursor-size`), a built-in arrow when no theme has one, or the
//! surface a client set with `wl_pointer.set_cursor`.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use smithay::{
    backend::renderer::gles::GlesRenderer,
    backend::{
        allocator::Fourcc,
        renderer::element::{
            memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
            surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
            utils::RescaleRenderElement,
            Kind,
        },
    },
    input::pointer::{CursorIcon, CursorImageStatus, CursorImageSurfaceData},
    reexports::calloop::timer::{TimeoutAction, Timer},
    utils::{IsAlive, Logical, Physical, Point, Scale, Transform},
    wayland::compositor::with_states,
};

use crate::{render::UwcElement, state::Uwc};

/// What the pointer looks like.
pub struct Look {
    /// What the client under it asked for.
    pub status: CursorImageStatus,
    /// The xcursor theme, loaded lazily per image.
    pub theme: CursorTheme,
    presence: Presence,
}

impl Look {
    pub fn new(config: &crate::config::Config) -> Look {
        Look {
            status: CursorImageStatus::default_named(),
            theme: CursorTheme::new(&config.cursor_theme, config.cursor_size),
            presence: Default::default(),
        }
    }
}

pub struct CursorImage {
    pub buffer: MemoryRenderBuffer,
    /// In image pixels.
    pub hotspot: (i32, i32),
}

/// An icon's frames: one for a plain cursor, several (with their delays) for an animated one.
pub struct CursorFrames {
    frames: Vec<CursorImage>,
    /// How long each frame shows, ms.
    delays: Vec<u32>,
    total: u32,
}

impl CursorFrames {
    /// The frame to show `ms` into the animation (looping).
    fn at(&self, ms: u64) -> &CursorImage {
        if self.frames.len() == 1 {
            return &self.frames[0];
        }
        let mut left = (ms % self.total.max(1) as u64) as u32;
        for (i, d) in self.delays.iter().enumerate() {
            if left < *d {
                return &self.frames[i];
            }
            left -= *d;
        }
        &self.frames[0]
    }

    fn animated(&self) -> bool {
        self.frames.len() > 1
    }
}

pub struct CursorTheme {
    name: String,
    size: u32,
    theme: xcursor::CursorTheme,
    /// (icon name, pixel size) -> frames; `None` means the theme has no such icon.
    cache: HashMap<(String, u32), Option<CursorFrames>>,
    fallback: HashMap<u32, CursorImage>,
}

impl CursorTheme {
    pub fn new(name: &str, size: u32) -> CursorTheme {
        let theme_name = theme_name(name);
        CursorTheme {
            theme: xcursor::CursorTheme::load(&theme_name),
            name: theme_name,
            size,
            cache: HashMap::new(),
            fallback: HashMap::new(),
        }
    }

    /// Reload when the config changed the theme or size.
    pub fn configure(&mut self, name: &str, size: u32) {
        if theme_name(name) != self.name || size != self.size {
            *self = CursorTheme::new(name, size);
        }
    }

    /// The image for `icon` at `scale` (under its older X names too, falling back to the theme's default,
    /// then to a built-in arrow), `ms` into the animation for an animated cursor.
    pub fn image(&mut self, icon: CursorIcon, scale: f64, ms: u64) -> (&CursorImage, bool) {
        let px = ((self.size as f64) * scale).round().max(1.0) as u32;
        let names = || [icon.name()].into_iter().chain(icon.alt_names().iter().copied()).chain(["default", "left_ptr"]);
        // Load first, so the lookups below borrow the cache only immutably.
        for name in names() {
            let key = (name.to_string(), px);
            if !self.cache.contains_key(&key) {
                let img = load(&self.theme, name, px);
                self.cache.insert(key, img);
            }
        }
        for name in names() {
            let key = &(name.to_string(), px);
            if let Some(f) = self.cache[key].as_ref() {
                return (f.at(ms), f.animated());
            }
        }
        self.fallback.entry(px).or_insert_with(|| arrow(px));
        (&self.fallback[&px], false)
    }
}

fn theme_name(name: &str) -> String {
    if !name.is_empty() {
        return name.into();
    }
    std::env::var("XCURSOR_THEME").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "default".into())
}

fn load(theme: &xcursor::CursorTheme, name: &str, px: u32) -> Option<CursorFrames> {
    let path = theme.load_icon(name)?;
    let data = std::fs::read(path).ok()?;
    let images = xcursor::parser::parse_xcursor(&data)?;
    // The nominal size nearest to what we want; every image of that size is a frame of the
    // animation (one for a plain cursor).
    let best = images.iter().min_by_key(|i| (i.size as i64 - px as i64).abs())?;
    let frames: Vec<&xcursor::parser::Image> = images.iter().filter(|i| i.size == best.size).collect();
    let mut out = Vec::new();
    let mut delays = Vec::new();
    for img in frames {
        let buffer = MemoryRenderBuffer::from_slice(
            &img.pixels_rgba,
            Fourcc::Abgr8888,
            (img.width as i32, img.height as i32),
            1,
            Transform::Normal,
            None,
        );
        out.push(CursorImage { buffer, hotspot: (img.xhot as i32, img.yhot as i32) });
        delays.push(img.delay.max(1));
    }
    let total = delays.iter().sum::<u32>().max(1);
    Some(CursorFrames { frames: out, delays, total })
}

/// A plain arrow (white with a black outline) for systems without a cursor theme.
fn arrow(px: u32) -> CursorImage {
    let n = px.max(8) as i32;
    let (w, h) = (n * 2 / 3, n);
    let inside = |x: i32, y: i32| -> bool {
        // A triangle with its tip at the hotspot, and a short tail.
        let f = (x as f64 + 0.5) / w as f64;
        let g = (y as f64 + 0.5) / h as f64;
        (g < 0.78 && f <= g * 0.9) || (g >= 0.55 && (f - 0.3).abs() < 0.11 && f < g * 0.9)
    };
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            if !inside(x, y) {
                continue;
            }
            let edge =
                [(-1, 0), (1, 0), (0, -1), (0, 1)].iter().any(|(dx, dy)| !inside(x + dx, y + dy)) || x == 0 || y == 0;
            let c = if edge { 0 } else { 255 };
            let i = ((y * w + x) * 4) as usize;
            rgba[i..i + 4].copy_from_slice(&[c, c, c, 255]);
        }
    }
    let buffer = MemoryRenderBuffer::from_slice(&rgba, Fourcc::Abgr8888, (w, h), 1, Transform::Normal, None);
    CursorImage { buffer, hotspot: (0, 0) }
}

/// Whether the pointer image is out of the way, and when the pointer was last used.
pub struct Presence {
    /// Not shown until the pointer is used again.
    pub away: bool,
    last: Instant,
    /// A timer runs that will look at `last`.
    armed: bool,
}

impl Default for Presence {
    fn default() -> Self {
        Presence { away: false, last: Instant::now(), armed: false }
    }
}

impl Uwc {
    /// A mouse, touchpad or pen moved or pressed something: the pointer is there again.
    pub fn cursor_used(&mut self) {
        self.pointer_look.presence.last = Instant::now();
        if std::mem::take(&mut self.pointer_look.presence.away) {
            self.damage();
        }
        if self.config.cursor_hide_ms > 0.0 && !self.pointer_look.presence.armed {
            self.pointer_look.presence.armed = true;
            let wait = Duration::from_millis(self.config.cursor_hide_ms as u64);
            let _ = self.loop_handle.insert_source(Timer::from_duration(wait), |_, _, state| {
                // The option as it is by now: 0 turned it off.
                let wait = Duration::from_millis(state.config.cursor_hide_ms as u64);
                if !wait.is_zero() {
                    let left = wait.saturating_sub(state.pointer_look.presence.last.elapsed());
                    if !left.is_zero() || !state.buttons.down.is_empty() {
                        return TimeoutAction::ToDuration(left.max(Duration::from_millis(100)));
                    }
                    state.cursor_hide();
                }
                state.pointer_look.presence.armed = false;
                TimeoutAction::Drop
            });
        }
    }

    /// Typing, a finger on the screen, or nothing for `cursor-hide-ms`: the image goes until the pointer is used.
    pub fn cursor_hide(&mut self) {
        if !self.pointer_look.presence.away && self.buttons.down.is_empty() {
            self.pointer_look.presence.away = true;
            self.damage();
        }
    }

    /// Nothing is drawn for the pointer now.
    pub fn cursor_hidden(&self) -> bool {
        self.pointer_look.presence.away
            || self.pointer_locked()
            || matches!(self.pointer_look.status, CursorImageStatus::Hidden)
    }

    /// The shape shown, unless a client draws the pointer itself or it is hidden.
    pub fn cursor_shape(&self) -> Option<&'static str> {
        if self.pointer_look.presence.away {
            return None;
        }
        let own = match &self.pointer_look.status {
            CursorImageStatus::Named(icon) => Some(*icon),
            _ => None,
        };
        self.pick_cursor().or(self.drag_cursor()).or(own).map(|i| i.name())
    }

    /// The pointer as render elements at output scale `scale` (empty when hidden, and while
    /// a locked pointer holds it still).
    pub fn cursor_elements_at(
        &mut self,
        renderer: &mut GlesRenderer,
        scale: f64,
        pos: Point<f64, Logical>,
    ) -> Vec<UwcElement> {
        if self.pointer_locked() || self.pointer_look.presence.away {
            return vec![];
        }
        let pos: Point<f64, Physical> = (pos.x * scale, pos.y * scale).into();
        // uwc's own drags show what they do, whatever the window under the pointer wants.
        let status = match self.pick_cursor().or(self.drag_cursor()) {
            Some(icon) => CursorImageStatus::Named(icon),
            None => self.pointer_look.status.clone(),
        };
        match &status {
            CursorImageStatus::Hidden => vec![],
            CursorImageStatus::Surface(surface) if surface.alive() => {
                let hotspot = with_states(surface, |s| {
                    s.data_map.get::<CursorImageSurfaceData>().map(|d| d.lock().unwrap().hotspot).unwrap_or_default()
                });
                let at = pos - hotspot.to_f64().to_physical(scale);
                let at: Point<i32, Physical> = at.to_i32_round();
                render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
                    renderer,
                    surface,
                    at,
                    Scale::from(scale),
                    1.0,
                    Kind::Cursor,
                )
                .into_iter()
                .map(|e| UwcElement::from(RescaleRenderElement::from_element(e, at, 1.0)))
                .collect()
            }
            status => {
                let icon = match status {
                    CursorImageStatus::Named(icon) => *icon,
                    _ => CursorIcon::Default,
                };
                let ms = self.start_time.elapsed().as_millis() as u64;
                let (img, animated) = self.pointer_look.theme.image(icon, scale, ms);
                if animated {
                    // Keep drawing frames while an animated cursor is showing.
                    self.animating = true;
                }
                let at = pos - Point::<f64, Physical>::from((img.hotspot.0 as f64, img.hotspot.1 as f64));
                match MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    at,
                    &img.buffer,
                    None,
                    None,
                    None,
                    Kind::Cursor,
                ) {
                    Ok(e) => vec![UwcElement::from(e)],
                    Err(e) => {
                        tracing::warn!("cursor: {e}");
                        vec![]
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fallback_arrow_has_a_tip_at_the_hotspot() {
        let a = super::arrow(24);
        assert_eq!(a.hotspot, (0, 0));
    }
}
