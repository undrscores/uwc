//! Turning the canvas into render elements for one frame.
//!
//! Smithay draws a list of elements front to back, so zoom is a `RescaleRenderElement` around each
//! window (no scene graph to fight, unlike wlroots). Decoration (corners, border, shadow, dim,
//! backdrop) comes from the shaders in `deco.rs`; without them, borders are four solid rects.

use std::{collections::HashMap, time::Instant};

use smithay::{
    backend::renderer::{
        element::{
            memory::MemoryRenderBufferRenderElement,
            render_elements,
            solid::SolidColorRenderElement,
            surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
            utils::RescaleRenderElement,
            AsRenderElements, Element, Id, Kind,
        },
        gles::{GlesPixelProgram, GlesRenderer},
        utils::CommitCounter,
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Physical, Point, Rectangle, Scale, Size},
};

use crate::{
    client::Client,
    color::Colors,
    config::Color,
    deco::{compile_user, spin_degrees, uses_time, Paint, RoundedElement, ShaderElement, Shaders, UserShader, GL_LOG},
    rules::Deco,
    stack::{Pass, Plane},
    state::Uwc,
};

render_elements! {
    pub UwcElement<=GlesRenderer>;
    Surface=RescaleRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>,
    Rounded=RoundedElement,
    Blur=crate::blur::BlurElement,
    Shader=ShaderElement,
    Picture=crate::picture::PictureElement,
    Solid=SolidColorRenderElement,
    Cursor=MemoryRenderBufferRenderElement<GlesRenderer>,
    Layer=WaylandSurfaceRenderElement<GlesRenderer>,
    Ghost=RescaleRenderElement<MemoryRenderBufferRenderElement<GlesRenderer>>,
    Monitor=crate::backend::across::Shown,
    RoundedGhost=RoundedElement<RescaleRenderElement<MemoryRenderBufferRenderElement<GlesRenderer>>>,
}

impl Client {
    /// The top-left of the window geometry inside its surface (client-side shadows and such).
    pub fn geo_loc(&self) -> Point<i32, smithay::utils::Logical> {
        match &self.shell {
            crate::client::Shell::Wayland(w) => w.geometry().loc,
            // The surface is the window; `X11Surface::geometry` says where on the X screen it is.
            crate::client::Shell::X11(_) => (0, 0).into(),
        }
    }

    /// The window's content as render elements at `origin` (physical px).
    pub fn render_content(
        &self,
        renderer: &mut GlesRenderer,
        origin: Point<i32, Physical>,
        scale: f64,
        alpha: f32,
    ) -> Vec<WaylandSurfaceRenderElement<GlesRenderer>> {
        match &self.shell {
            crate::client::Shell::Wayland(w) => {
                AsRenderElements::<GlesRenderer>::render_elements(w, renderer, origin, Scale::from(scale), alpha)
            }
            crate::client::Shell::X11(_) => self.render_window(renderer, origin, scale, alpha),
        }
    }

    /// The same without its menus, for who draws those above it themselves.
    pub fn render_window(
        &self,
        renderer: &mut GlesRenderer,
        origin: Point<i32, Physical>,
        scale: f64,
        alpha: f32,
    ) -> Vec<WaylandSurfaceRenderElement<GlesRenderer>> {
        let Some(surface) = self.surface() else { return Vec::new() };
        render_elements_from_surface_tree(renderer, &surface, origin, Scale::from(scale), alpha, Kind::Unspecified)
    }
}

impl Uwc {
    /// A surface with nothing around it (a pointer, the lock screen, a menu) on monitor `m`, `zoom` times as large.
    #[allow(clippy::too_many_arguments)]
    pub fn bare_surface(
        &self,
        renderer: &mut GlesRenderer,
        m: usize,
        surface: &WlSurface,
        at: Point<i32, Physical>,
        scale: f64,
        zoom: f64,
        kind: Kind,
    ) -> Vec<UwcElement> {
        let (scale, shaders) = (Scale::from(scale), Shaders::get(renderer));
        let colors = self.colors_on(renderer, m, surface);
        let parts: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(renderer, surface, at, scale, 1.0, kind);
        parts
            .into_iter()
            .map(|e| RescaleRenderElement::from_element(e, at, zoom))
            .map(|e| RoundedElement::wrap(e, shaders.as_ref(), &colors, Rectangle::default(), 0.0, scale))
            .collect()
    }
}

/// The parts of a surface as they are, but for their colors.
pub fn in_colors(
    parts: Vec<WaylandSurfaceRenderElement<GlesRenderer>>,
    shaders: Option<&Shaders>,
    colors: &Colors,
    scale: f64,
) -> Vec<UwcElement> {
    let part = |e: WaylandSurfaceRenderElement<GlesRenderer>| {
        if colors.of(e.id()).is_none() {
            return UwcElement::Layer(e);
        }
        let e = RescaleRenderElement::from_element(e, (0, 0).into(), 1.0);
        RoundedElement::wrap(e, shaders, colors, Rectangle::default(), 0.0, Scale::from(scale))
    };
    parts.into_iter().map(part).collect()
}

/// `from` moved `t` of the way to `to` (the focus crossfade, `focus-ms`).
fn lerp_look(from: &Look, to: &Look, t: f64) -> Look {
    let l = |a: f64, b: f64| a + (b - a) * t;
    let lc = |a: [f32; 4], b: [f32; 4]| {
        [
            l(a[0] as f64, b[0] as f64) as f32,
            l(a[1] as f64, b[1] as f64) as f32,
            l(a[2] as f64, b[2] as f64) as f32,
            l(a[3] as f64, b[3] as f64) as f32,
        ]
    };
    let border = match (&from.border, &to.border) {
        (Paint::Solid(a), Paint::Solid(b)) => Paint::Solid(lc(*a, *b)),
        (Paint::Gradient(a, s), Paint::Gradient(b, _)) if a.colors.len() == b.colors.len() => Paint::Gradient(
            crate::config::Gradient {
                colors: a.colors.iter().zip(&b.colors).map(|(x, y)| lc(*x, *y)).collect(),
                angle: l(a.angle, b.angle),
            },
            *s,
        ),
        _ => {
            if t >= 0.5 {
                to.border.clone()
            } else {
                from.border.clone()
            }
        }
    };
    Look {
        border,
        alpha: l(from.alpha as f64, to.alpha as f64) as f32,
        dim: l(from.dim, to.dim),
        shadow_size: l(from.shadow_size, to.shadow_size),
        shadow_color: lc(from.shadow_color, to.shadow_color),
    }
}

/// A box on the output with decoration around it: a window, the last picture of a closed one, a bar.
pub struct Framed<'a> {
    o: &'a Deco,
    look: &'a Look,
    /// For the dimming, the backdrop, the border and the shadow.
    ids: &'a [Id; 4],
    pub focused: bool,
    /// How far it has faded in or out (1 = all there).
    pub fade: f64,
    /// Physical px per px of the options; all the rest is physical px.
    k: f64,
    content: Rectangle<f64, Physical>,
    /// With the border.
    outer: Rectangle<f64, Physical>,
    border: f64,
    radius: f64,
    /// The corners of the content follow the inner edge of the border.
    pub inner_radius: f64,
}

impl<'a> Framed<'a> {
    pub fn new(o: &'a Deco, look: &'a Look, ids: &'a [Id; 4], content: Rectangle<f64, Physical>, k: f64) -> Framed<'a> {
        // Whole px around where the content is drawn, so that it is as wide on every side, and there at any zoom.
        let border = whole_border(o, k);
        let at: Rectangle<i32, Physical> = content.to_i32_round();
        let outer = Rectangle::new(
            (at.loc.x as f64 - border, at.loc.y as f64 - border).into(),
            Size::from((at.size.w as f64 + 2.0 * border, at.size.h as f64 + 2.0 * border)),
        );
        let radius = o.corner_radius * k;
        let inner_radius = (radius - border).max(0.0);
        Framed { o, look, ids, focused: false, fade: 1.0, k, content, outer, border, radius, inner_radius }
    }

    /// Not all there yet.
    pub fn faded(self, fade: f64) -> Framed<'a> {
        Framed { fade, ..self }
    }

    /// Without its border and corners, if `on`.
    fn undecorated(self, on: bool) -> Framed<'a> {
        if !on {
            return self;
        }
        Framed { outer: self.content, border: 0.0, radius: 0.0, inner_radius: 0.0, ..self }
    }
}

/// How wide the border is on the screen, at `k` physical px per px of the options.
fn whole_border(o: &Deco, k: f64) -> f64 {
    if o.border_width > 0 {
        (o.border_width as f64 * k).round().max(1.0)
    } else {
        0.0
    }
}

/// How one window looks right now, resolved from the options and its focus.
pub struct Look {
    border: Paint,
    pub alpha: f32,
    dim: f64,
    shadow_size: f64,
    shadow_color: [f32; 4],
}

/// The shade over a window that is dimmed.
fn dim_box(
    s: &Shaders,
    id: &Id,
    commit: CommitCounter,
    at: Rectangle<f64, Physical>,
    radius: f64,
    dim: f64,
) -> UwcElement {
    let shade = Paint::Solid([0.0, 0.0, 0.0, dim as f32]);
    ShaderElement::rounded_box(s, id, commit, at.to_i32_round(), radius, 0.0, &shade).into()
}

/// What a capture shows for a window with `hide-from-capture`.
pub fn black_box(
    shaders: Option<&Shaders>,
    id: &Id,
    commit: CommitCounter,
    at: Rectangle<f64, Physical>,
    radius: f64,
) -> UwcElement {
    let black = [0.0, 0.0, 0.0, 1.0];
    match shaders {
        Some(s) => {
            ShaderElement::rounded_box(s, id, commit, at.to_i32_round(), radius, 0.0, &Paint::Solid(black)).into()
        }
        None => SolidColorRenderElement::new(id.clone(), at.to_i32_round(), commit, black, Kind::Unspecified).into(),
    }
}

impl Uwc {
    /// Everything on one monitor for one frame, front to back: the pointer, overlay and top layer
    /// surfaces, the canvas, then bottom and background layer surfaces.
    pub fn frame_elements(&mut self, renderer: &mut GlesRenderer, m: usize) -> Vec<UwcElement> {
        let started = Instant::now();
        let scene = self.scene_elements(renderer, m, true);
        self.timing.scene.since(started);
        scene
    }

    /// The whole picture of monitor `m`; `with_cursor` false leaves the pointer out (screencopy).
    pub fn scene_elements(&mut self, renderer: &mut GlesRenderer, m: usize, with_cursor: bool) -> Vec<UwcElement> {
        let scale = self.output_scale_of(m);
        // A monitor asked to be off draws nothing.
        if !self.monitors.get(m).is_some_and(|x| x.powered) {
            return Vec::new();
        }
        // A session lock covers everything: only the lock surface and the pointer are drawn.
        if self.is_locked() {
            let mut out = if with_cursor && self.mon_at(self.cursor) == m {
                self.cursor_elements_at(renderer, m, scale, self.cursor - self.origin_of(m))
            } else {
                Vec::new()
            };
            out.extend(self.lock_surface_elements(renderer, m, scale));
            return out;
        }
        if self.step_animations() {
            self.animating = true;
        }
        self.decos.get_mut().begin();
        let scene = self.whole_scene(renderer, m, with_cursor, scale);
        self.decos.get_mut().end();
        scene
    }

    fn whole_scene(&mut self, renderer: &mut GlesRenderer, m: usize, with_cursor: bool, scale: f64) -> Vec<UwcElement> {
        use smithay::wayland::shell::wlr_layer::Layer;
        // A spinning gradient border changes every frame: new content, and another frame after this one.
        if self.spinning_border_visible() {
            self.deco_commit.increment();
            self.animating = true;
        }
        let shaders = Shaders::get(renderer);
        // Stable texture keys for every blurred surface (windows, layer surfaces that asked for a
        // background effect, closing ghosts), and eviction of the ones gone — once per scene, with
        // the union over all monitors, so multi-monitor blurs do not evict each other (blur.rs).
        let blurred = self.blur_keys();
        self.blur.cache.ensure(&blurred);
        self.blur.cache.keep(&blurred);
        // User border shaders the visible windows use, compiled (once) before drawing.
        let mut user: HashMap<String, GlesPixelProgram> = HashMap::new();
        let wanted: Vec<String> = self
            .clients
            .iter()
            .filter(|c| !c.fullscreen && self.drawn_on(m, c))
            .map(|c| self.deco_for(c).border_shader.clone())
            .chain(
                self.ghosts
                    .fading
                    .iter()
                    .filter(|g| !g.fullscreen && g.visible_on(m))
                    .map(|g| g.deco.border_shader.clone()),
            )
            .filter(|s| !s.is_empty())
            .collect();
        let mut animated = false;
        for path in wanted {
            if let Some((p, anim)) = self.user_shader(renderer, UserShader::Border, &path) {
                animated |= anim;
                user.insert(path, p);
            }
        }
        let background = self.tag_look().1;
        let background = self.user_shader(renderer, UserShader::Background, &background);
        animated |= background.as_ref().is_some_and(|b| b.1);
        if animated {
            self.deco_commit.increment();
            self.animating = true;
        }
        // The pointer is drawn by the monitor it is on, in that monitor's coordinates.
        let mut out = if with_cursor && self.mon_at(self.cursor) == m {
            self.cursor_elements_at(renderer, m, scale, self.cursor - self.origin_of(m))
        } else {
            Vec::new()
        };
        if with_cursor {
            out.extend(self.dnd_icon_elements(renderer, m, scale));
        }
        out.extend(self.ime_popup_elements(renderer, m, scale));
        // Override-redirect X11 windows (menus, tooltips) sit on top of everything, under the input method's popup.
        for w in self.x11.menus.iter().rev() {
            let (Some(pl), Some(surface)) = (self.or_place(m, w), w.surface.wl_surface()) else { continue };
            let at = Point::<f64, Physical>::from((pl.origin.x * scale, pl.origin.y * scale)).to_i32_round();
            out.extend(self.bare_surface(renderer, m, &surface, at, scale, pl.zoom, Kind::Unspecified));
        }
        out.extend(self.switcher_elements(renderer, shaders.as_ref(), m, scale));
        out.extend(self.notice_elements(renderer, m, scale));
        out.extend(self.hint_elements(renderer, m, scale));
        out.extend(self.guide_elements(m, scale));
        out.extend(self.layer_elements_on(m, renderer, scale, &[Layer::Overlay]));
        out.extend(self.mark_elements(m, scale));
        // A fullscreen window covers the top layer (bars), over the fullscreen-bg color, unless a window is over it.
        if !self.covered(m) {
            out.extend(self.layer_elements_on(m, renderer, scale, &[Layer::Top]));
        }
        out.extend(self.render_elements(renderer, shaders.as_ref(), &user, scale, m, Pass::Over));
        out.extend(self.ghost_elements(renderer, shaders.as_ref(), &user, scale, m, Plane::Pass(Pass::Over)));
        let mut fullscreen = self.render_elements(renderer, shaders.as_ref(), &user, scale, m, Pass::Fullscreen);
        let ghosts = self.ghost_elements(renderer, shaders.as_ref(), &user, scale, m, Plane::Pass(Pass::Fullscreen));
        fullscreen.extend(ghosts);
        if !fullscreen.is_empty() {
            out.extend(fullscreen);
            let (w, h) = self.screen_size_of(m);
            let geo = Rectangle::from_size(Size::from(((w * scale).round() as i32, (h * scale).round() as i32)));
            out.push(UwcElement::from(SolidColorRenderElement::new(
                self.ids.fullscreen_bg.clone(),
                geo,
                self.deco_commit,
                self.config.fullscreen_bg,
                Kind::Unspecified,
            )));
        }
        if self.covered(m) {
            out.extend(self.layer_elements_on(m, renderer, scale, &[Layer::Top]));
        }
        out.extend(self.render_elements(renderer, shaders.as_ref(), &user, scale, m, Pass::Canvas));
        out.extend(self.ghost_elements(renderer, shaders.as_ref(), &user, scale, m, Plane::Pass(Pass::Canvas)));
        out.extend(self.zone_elements(renderer, m, scale));
        out.extend(self.layer_elements_on(m, renderer, scale, &[Layer::Bottom, Layer::Background]));
        out.extend(self.grid_element(shaders.as_ref(), m, scale));
        if let Some((program, animated)) = background {
            out.push(self.background_element(&program, animated, m, scale));
        }
        out.extend(self.picture_elements(renderer, shaders.as_ref(), m, scale));
        // Blurred backdrops need the whole scene, so they are made last (blur.rs).
        let clear = self.tag_look().0;
        self.fill_blurs(renderer, &mut out, scale, clear);
        out
    }

    /// What is in a window, with its menus, for a picture of it in ordinary colors.
    pub fn content_elements(
        &self,
        renderer: &mut GlesRenderer,
        c: &Client,
        origin: Point<i32, Physical>,
        scale: f64,
    ) -> Vec<UwcElement> {
        let colors = c.surface().map(|s| self.colors(renderer, &s, 1.0)).unwrap_or_default();
        let parts = c.render_content(renderer, origin, scale, 1.0);
        in_colors(parts, Shaders::get(renderer).as_ref(), &colors, scale)
    }

    /// A user shader file, compiled once per config (`None` if it is unset or does not compile;
    /// then the reason is in `shader_errors`). The bool: it uses its time parameter.
    fn user_shader(&mut self, r: &mut GlesRenderer, kind: UserShader, file: &str) -> Option<(GlesPixelProgram, bool)> {
        if file.is_empty() {
            return None;
        }
        let path = crate::config::resolve(file, &self.config.dir);
        let key = (kind, path.clone());
        if let Some(v) = self.shaders.programs.get(&key) {
            return v.clone();
        }
        let res = match std::fs::read_to_string(&path) {
            Err(e) => Err(format!("{}: {e}", path.display())),
            Ok(src) => {
                if let Ok(mut log) = GL_LOG.lock() {
                    *log = None;
                }
                match compile_user(r, kind, &src) {
                    Ok(p) => Ok((p, uses_time(kind, &src))),
                    Err(e) => Err(GL_LOG.lock().ok().and_then(|mut l| l.take()).unwrap_or_else(|| e.to_string())),
                }
            }
        };
        let v = match res {
            Ok(p) => {
                self.shaders.errors.remove(file);
                Some(p)
            }
            Err(msg) => {
                tracing::warn!("shader {file}: {msg}");
                self.shaders.errors.insert(file.to_string(), msg);
                // The next frame shows it (notice.rs).
                self.animating = true;
                None
            }
        };
        self.ipc.dirty = true;
        self.shaders.programs.insert(key, v.clone());
        v
    }

    /// Some visible window shows a gradient border that turns (rules can turn it on per window).
    fn spinning_border_visible(&self) -> bool {
        self.clients.iter().filter(|w| !w.fullscreen && self.drawn(w)).any(|w| {
            let d = self.deco_for(w);
            let gradient = d.border_gradient.is_some() || (d.focus_gradient.is_some() && self.focus == Some(w.id));
            d.border_spin_ms != 0.0 && d.border_width > 0 && gradient
        })
    }

    /// The window's content box and everything uwc and the program draw around it, on monitor `m` (px of its picture),
    /// without its menus.
    fn drawn_box(&self, m: usize, c: &Client) -> Rectangle<f64, Physical> {
        let (pl, scale) = (self.place_on(m, c, &c.fx), self.output_scale_of(m));
        let k = pl.zoom * scale;
        // The program's own shadows are outside its geometry.
        let of = match &c.shell {
            crate::client::Shell::Wayland(w) => {
                let mut b = w.bbox();
                b.loc -= c.geo_loc();
                b.merge(Rectangle::from_size(c.size()))
            }
            crate::client::Shell::X11(_) => Rectangle::from_size(c.size()),
        };
        let o = self.deco_for(c);
        let shadow = o.shadow_size.max(o.focus_shadow_size.unwrap_or(0.0)) + o.shadow_spread.max(0.0);
        let shadow = shadow + o.shadow_offset_x.abs().max(o.shadow_offset_y.abs());
        // (And a pixel or two of rounding.)
        let strip = self.tab_strip(c);
        let around = if c.fullscreen { 0.0 } else { (o.border_width as f64 + shadow.max(strip)) * k } + 2.0;
        Rectangle::new(
            (
                (pl.origin.x * scale + of.loc.x as f64 * k) - around,
                (pl.origin.y * scale + of.loc.y as f64 * k) - around,
            )
                .into(),
            (of.size.w as f64 * k + 2.0 * around, of.size.h as f64 * k + 2.0 * around).into(),
        )
    }

    /// The picture of monitor `m`, in its own px.
    fn picture_box(&self, m: usize) -> Rectangle<f64, Physical> {
        let ((w, h), scale) = (self.screen_size_of(m), self.output_scale_of(m));
        Rectangle::from_size((w * scale, h * scale).into())
    }

    /// Some of the window, its border or its shadow is in view on monitor `m`.
    fn drawn_on(&self, m: usize, c: &Client) -> bool {
        self.visible_on(m, c) && self.drawn_box(m, c).overlaps(self.picture_box(m))
    }

    /// The same on any monitor.
    pub fn drawn(&self, c: &Client) -> bool {
        (0..self.monitors.len()).any(|m| self.drawn_on(m, c))
    }

    fn look(&self, c: &Client, o: &Deco) -> Look {
        self.look_of(self.focus == Some(c.id), c.urgent, c.fx.alpha, c.fx.focus_fade, o)
    }

    /// A window's look for a given focus and fade (the same for a ghost, with its own fade),
    /// crossfading from the other focus state over `focus_fade` (0..1, `focus-ms`).
    pub fn look_of(&self, focused: bool, urgent: bool, fade: f64, focus_fade: f64, o: &Deco) -> Look {
        let look = self.look_plain(focused, urgent, fade, o);
        if focus_fade >= 1.0 {
            return look;
        }
        lerp_look(&self.look_plain(!focused, urgent, fade, o), &look, focus_fade)
    }

    /// A window's look for a given focus and fade, without any focus crossfade.
    fn look_plain(&self, focused: bool, urgent: bool, fade: f64, o: &Deco) -> Look {
        let spin = spin_degrees(o.border_spin_ms, self.start_time.elapsed().as_secs_f64() * 1000.0);
        let border = match (focused, &o.focus_gradient, &o.border_gradient) {
            // It wants attention (focusing it is the answer to that).
            (false, ..) if urgent => match &o.urgent_gradient {
                Some(g) => Paint::Gradient(g.clone(), spin),
                None => Paint::Solid(o.urgent_color),
            },
            (true, Some(g), _) | (false, _, Some(g)) => Paint::Gradient(g.clone(), spin),
            (true, None, _) => Paint::Solid(o.focus_color),
            (false, _, None) => Paint::Solid(o.border_color),
        };
        let (shadow_size, shadow_color) = if focused {
            (
                o.focus_shadow_size.unwrap_or(o.shadow_size),
                if o.focus_shadow_color[3] == 0.0 { o.shadow_color } else { o.focus_shadow_color },
            )
        } else {
            (o.shadow_size, o.shadow_color)
        };
        let fade = fade as f32;
        let faded = |mut c: Color| {
            c[3] *= fade;
            c
        };
        let border = match border {
            Paint::Solid(c) => Paint::Solid(faded(c)),
            Paint::Gradient(mut g, spin) => {
                g.colors = g.colors.into_iter().map(faded).collect();
                Paint::Gradient(g, spin)
            }
        };
        Look {
            border,
            alpha: if focused { o.opacity } else { o.inactive_opacity } as f32 * fade,
            dim: if focused { 0.0 } else { o.inactive_dim } * fade as f64,
            shadow_size,
            shadow_color: faded(shadow_color),
        }
    }

    /// The windows of one pass on monitor `m`, with their popups and decoration, topmost first.
    pub fn render_elements(
        &self,
        renderer: &mut GlesRenderer,
        shaders: Option<&Shaders>,
        user: &HashMap<String, GlesPixelProgram>,
        scale: f64,
        m: usize,
        pass: Pass,
    ) -> Vec<UwcElement> {
        let mut out: Vec<UwcElement> = Vec::new();
        let commit = self.deco_commit;
        // What is outside the picture is left out, but a blur at its edge takes in what is just beyond.
        let picture = self.picture_box(m);
        let beyond = if self.blur.cache.is_empty() { 0.0 } else { crate::blur::FARTHEST };
        let near = Rectangle::new(
            picture.loc - Point::from((beyond, beyond)),
            picture.size + Size::from((2.0 * beyond, 2.0 * beyond)),
        );

        for c in self.in_pass(m, pass) {
            // The options with this window's rules applied.
            let deco = self.deco_for(c);
            let o: &Deco = &deco;
            let is_near = self.drawn_box(m, c).overlaps(near);
            let look = self.look(c, o);
            let pl = self.place_on(m, c, &c.fx);
            // Window px to physical output px.
            let z = pl.zoom;
            let k = z * scale;
            let g = c.geo_loc();
            let size = c.size();
            // The content box (the window geometry), physical px.
            let content = Rectangle::new(
                Point::<f64, Physical>::from((pl.origin.x * scale, pl.origin.y * scale)),
                Size::from((size.w as f64 * k, size.h as f64 * k)),
            );
            // Where the surface origin goes; the geometry may start inside the surface (client shadows).
            let origin: Point<i32, Physical> =
                Point::<f64, Physical>::from((content.loc.x - g.x as f64 * k, content.loc.y - g.y as f64 * k))
                    .to_i32_round();
            // Fullscreen windows get no decoration.
            let decorated = !c.fullscreen;
            let f = Framed::new(o, &look, &c.deco_ids, content, k).undecorated(!decorated);
            let f = Framed { fade: c.fx.alpha, focused: self.focus == Some(c.id), ..f };
            let inner_radius = f.inner_radius;
            let [dim_id, backdrop_id, ..] = &c.deco_ids;

            // Nobody who looks at a capture gets to see it, or its menus.
            let secret = self.captures.drawing && o.hide_from_capture;
            // Popups sit above their toplevel.
            if let Some(surface) = c.surface().filter(|_| !secret) {
                let o = crate::menus::Owner {
                    mon: m,
                    at: origin,
                    scale,
                    zoom: z,
                    inset: g,
                    alpha: look.alpha,
                    fade: c.fx.alpha,
                };
                out.extend(self.menu_elements(renderer, shaders, &surface, o, &deco));
                if pl.on_canvas {
                    out.extend(self.title_element(renderer, c, m, content, scale));
                }
            }

            if !is_near {
                continue;
            }
            out.extend(self.strip_elements(renderer, c, m, &look.border, scale));
            if let (Some(s), true) = (shaders, decorated && look.dim > 0.0) {
                out.push(dim_box(s, dim_id, commit, content, inner_radius, look.dim));
            }

            if secret {
                out.push(black_box(shaders, backdrop_id, commit, content, inner_radius));
            } else {
                let els = c.render_window(renderer, origin, scale, look.alpha);
                let colors = c.surface().map(|s| self.colors_on(renderer, m, &s)).unwrap_or_default();
                for e in els {
                    let e = RescaleRenderElement::from_element(e, origin, z);
                    out.push(RoundedElement::wrap(e, shaders, &colors, content, inner_radius, Scale::from(scale)));
                }
            }

            if !decorated {
                continue;
            }
            let Some(s) = shaders else {
                out.extend(self.solid_border(m, c, o, &look, scale));
                continue;
            };
            let blurs = c.fx.alpha > 0.0 && s.blur.is_some() && content.overlaps(picture);
            let blur = self.window_blur(c, o).filter(|_| blurs).map(|b| {
                let p = crate::blur::BlurParams::from_deco(o, b.radius * k, inner_radius, c.fx.alpha as f32);
                crate::blur::BlurElement::of_window(&self.blur.cache, s, &b, content, k, p)
            });
            out.extend(self.behind(s, user, &f, blur, secret));
        }
        out
    }

    /// Closing windows fading out: their captured last frame drawn where the window is now, with
    /// the decoration it closed with. Mirrors `render_elements` without popups.
    pub fn ghost_elements(
        &self,
        renderer: &mut GlesRenderer,
        shaders: Option<&Shaders>,
        user: &HashMap<String, GlesPixelProgram>,
        scale: f64,
        m: usize,
        plane: Plane,
    ) -> Vec<UwcElement> {
        let mut out: Vec<UwcElement> = Vec::new();
        let commit = self.deco_commit;
        let vp = self.viewport_of(m);

        for g in self.ghosts.fading.iter().filter(|g| g.plane == plane && g.visible_on(m)) {
            let o = &g.deco;
            // (What selected a part of the screen is not in the screenshot that follows.)
            if self.captures.drawing && (o.hide_from_capture || matches!(plane, Plane::Layer(_))) {
                continue;
            }
            let look = self.look_of(g.focused, false, g.alpha, 1.0, o);
            let pl = g.place(vp);
            let size = g.size;
            let k = pl.zoom * scale;
            let content = Rectangle::new(
                Point::<f64, Physical>::from((pl.origin.x * scale, pl.origin.y * scale)),
                Size::from((size.w as f64 * k, size.h as f64 * k)),
            );
            let decorated = !g.fullscreen;
            let f = Framed::new(o, &look, &g.deco_ids, content, k).undecorated(!decorated);
            let f = Framed { fade: g.alpha, focused: g.focused, ..f };
            let inner_radius = f.inner_radius;
            let dim_id = &g.deco_ids[0];

            if let (Some(s), true) = (shaders, decorated && look.dim > 0.0) {
                out.push(dim_box(s, dim_id, commit, content, inner_radius, look.dim));
            }

            // The last frame. It was captured at `g.k` px per window px; the element is that many
            // physical px, rescaled to where the window is drawn now (so the view may have moved
            // or zoomed since, and the fade shrinks it, without it going soft).
            let origin: Point<i32, Physical> = content.loc.to_i32_round();
            let e = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                content.loc,
                &g.buffer,
                Some(look.alpha),
                None,
                None,
                Kind::Unspecified,
            );
            match e {
                Ok(e) => {
                    let e = RescaleRenderElement::from_element(e, origin, pl.zoom * scale / g.k);
                    let colors = Colors::default();
                    out.push(RoundedElement::wrap(e, shaders, &colors, content, inner_radius, Scale::from(scale)));
                }
                Err(e) => tracing::warn!("ghost: {e}"),
            }

            if !decorated {
                continue;
            }
            let Some(s) = shaders else { continue };
            let blur = g.blur.as_ref().filter(|_| g.alpha > 0.0 && s.blur.is_some()).map(|b| {
                let p = crate::blur::BlurParams::from_deco(o, b.radius * k, inner_radius, g.alpha as f32);
                crate::blur::BlurElement::of_window(&self.blur.cache, s, b, content, k, p)
            });
            out.extend(self.behind(s, user, &f, blur, false));
        }
        out
    }

    /// What goes around and behind the content of a decorated box, topmost first: the backdrop colour, the border,
    /// the blurred view of what is behind (`fill_blurs` makes that once the whole scene is known) and the shadow.
    /// A `secret` box shows nothing of what is in or behind it.
    pub fn behind(
        &self,
        s: &Shaders,
        user: &HashMap<String, GlesPixelProgram>,
        f: &Framed,
        blur: Option<crate::blur::BlurElement>,
        secret: bool,
    ) -> Vec<UwcElement> {
        let mut out: Vec<UwcElement> = Vec::new();
        let (o, look, k, radius, outer) = (f.o, f.look, f.k, f.radius, f.outer);
        let commit = self.deco_commit;
        let [_, backdrop_id, border_id, shadow_id] = f.ids;
        if o.backdrop_color[3] > 0.0 && f.fade > 0.0 && !secret {
            let mut color = o.backdrop_color;
            color[3] *= f.fade as f32;
            let at = f.content.to_i32_round();
            let paint = Paint::Solid(color);
            out.push(ShaderElement::rounded_box(s, backdrop_id, commit, at, f.inner_radius, 0.0, &paint).into());
        }
        if f.border > 0.0 {
            let at = outer.to_i32_round();
            out.push(UwcElement::from(match user.get(&o.border_shader) {
                Some(program) => ShaderElement::user_box(
                    program,
                    border_id,
                    commit,
                    at,
                    radius,
                    f.border,
                    &look.border,
                    self.start_time.elapsed().as_secs_f64(),
                    f.focused,
                ),
                None => ShaderElement::rounded_box(s, border_id, commit, at, radius, f.border, &look.border),
            }));
        }
        out.extend(blur.filter(|_| !secret).map(UwcElement::from));
        if look.shadow_size > 0.0 && look.shadow_color[3] > 0.0 {
            let spread = o.shadow_spread * k;
            let caster = Rectangle::new(
                (outer.loc.x - spread + o.shadow_offset_x * k, outer.loc.y - spread + o.shadow_offset_y * k).into(),
                Size::from(((outer.size.w + 2.0 * spread).max(1.0), (outer.size.h + 2.0 * spread).max(1.0))),
            );
            let size = look.shadow_size * k;
            out.push(UwcElement::from(ShaderElement::shadow(
                s,
                shadow_id,
                commit,
                caster,
                radius + spread.max(0.0),
                size / 3.0,
                size,
                look.shadow_color,
                outer,
                radius,
            )));
        }
        out
    }

    /// Square solid borders, for when the shaders are not available.
    fn solid_border(&self, m: usize, c: &Client, o: &Deco, look: &Look, scale: f64) -> Vec<UwcElement> {
        let pl = self.place_on(m, c, &c.fx);
        let b = whole_border(o, pl.zoom * scale) as i32;
        if b <= 0 {
            return vec![];
        }
        // Window px (relative to the geometry's top-left) to physical px.
        let phys = |x: f64, y: f64| -> Point<i32, Physical> {
            (((pl.origin.x + x * pl.zoom) * scale).round() as i32, ((pl.origin.y + y * pl.zoom) * scale).round() as i32)
                .into()
        };
        let s = c.size();
        let (i0, i1) = (phys(0.0, 0.0), phys(s.w as f64, s.h as f64));
        let (o0, o1) = (i0 - Point::from((b, b)), i1 + Point::from((b, b)));
        let color = match &look.border {
            Paint::Solid(c) => *c,
            Paint::Gradient(g, _) => g.colors[0],
        };
        let rect = |a: Point<i32, Physical>, b: Point<i32, Physical>| {
            Rectangle::new(a, Size::from(((b.x - a.x).max(0), (b.y - a.y).max(0))))
        };
        let strips = [
            rect(o0, (o1.x, i0.y).into()),
            rect((o0.x, i1.y).into(), o1),
            rect((o0.x, i0.y).into(), (i0.x, i1.y).into()),
            rect((i1.x, i0.y).into(), (o1.x, i1.y).into()),
        ];
        c.border_ids
            .iter()
            .zip(strips)
            .map(|(id, geo)| {
                UwcElement::from(SolidColorRenderElement::new(
                    id.clone(),
                    geo,
                    self.deco_commit,
                    color,
                    Kind::Unspecified,
                ))
            })
            .collect()
    }
}
