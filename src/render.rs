//! Turning the canvas into render elements for one frame.
//!
//! Smithay draws a list of elements front to back, so zoom is a `RescaleRenderElement` around each
//! window (no scene graph to fight, unlike wlroots). Decoration (corners, border, shadow, dim,
//! backdrop) comes from the shaders in `deco.rs`; without them, borders are four solid rects.

use crate::config::Color;
use smithay::{
    backend::renderer::{
        element::{
            memory::MemoryRenderBufferRenderElement,
            render_elements,
            solid::SolidColorRenderElement,
            surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
            utils::RescaleRenderElement,
            AsRenderElements, Id, Kind,
        },
        gles::GlesRenderer,
        utils::CommitCounter,
    },
    utils::{Physical, Point, Rectangle, Scale, Size},
};

use std::collections::HashMap;

use smithay::backend::renderer::gles::GlesPixelProgram;

use crate::{
    deco::{compile_user, spin_degrees, uses_time, Paint, RoundedElement, ShaderElement, Shaders, UserShader, GL_LOG},
    rules::Deco,
    state::{Client, Ghost, Pass, Uwc},
};

render_elements! {
    pub UwcElement<=GlesRenderer>;
    Surface=RescaleRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>,
    Rounded=RoundedElement,
    Blur=crate::blur::BlurElement,
    Shader=ShaderElement,
    Solid=SolidColorRenderElement,
    Cursor=MemoryRenderBufferRenderElement<GlesRenderer>,
    Layer=WaylandSurfaceRenderElement<GlesRenderer>,
    Ghost=RescaleRenderElement<MemoryRenderBufferRenderElement<GlesRenderer>>,
    RoundedGhost=RoundedElement<RescaleRenderElement<MemoryRenderBufferRenderElement<GlesRenderer>>>,
}

impl crate::state::Client {
    /// The top-left of the window geometry inside its surface (client-side shadows and such).
    pub fn geo_loc(&self) -> Point<i32, smithay::utils::Logical> {
        match &self.shell {
            crate::state::Shell::Wayland(w) => w.geometry().loc,
            // The surface is the window; `X11Surface::geometry` says where on the X screen it is.
            crate::state::Shell::X11(_) => (0, 0).into(),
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
            crate::state::Shell::Wayland(w) => {
                AsRenderElements::<GlesRenderer>::render_elements(w, renderer, origin, Scale::from(scale), alpha)
            }
            crate::state::Shell::X11(s) => s
                .wl_surface()
                .map(|surf| {
                    render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
                        renderer,
                        &surf,
                        origin,
                        Scale::from(scale),
                        alpha,
                        Kind::Unspecified,
                    )
                })
                .unwrap_or_default(),
        }
    }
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

/// How one window looks right now, resolved from the options and its focus.
struct Look {
    border: Paint,
    alpha: f32,
    dim: f64,
    shadow_size: f64,
    shadow_color: [f32; 4],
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
        self.scene_elements(renderer, m, true)
    }

    /// The whole picture of monitor `m`; `with_cursor` false leaves the pointer out (screencopy).
    pub fn scene_elements(&mut self, renderer: &mut GlesRenderer, m: usize, with_cursor: bool) -> Vec<UwcElement> {
        use smithay::wayland::shell::wlr_layer::Layer;
        let scale = self.output_scale_of(m);
        // A monitor asked to be off draws nothing.
        if !self.monitors.get(m).is_some_and(|x| x.powered) {
            return Vec::new();
        }
        // A session lock covers everything: only the lock surface and the pointer are drawn.
        if self.is_locked() {
            let mut out = if with_cursor && self.mon_at(self.cursor) == m {
                self.cursor_elements_at(renderer, scale, self.cursor - self.origin_of(m))
            } else {
                Vec::new()
            };
            out.extend(self.lock_surface_elements(renderer, m, scale));
            return out;
        }
        if self.step_animations() {
            self.animating = true;
        }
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
        self.blur.ensure(&blurred);
        self.blur.keep(&blurred);
        // User border shaders the visible windows use, compiled (once) before drawing.
        let mut user: HashMap<String, GlesPixelProgram> = HashMap::new();
        let wanted: Vec<String> = self
            .clients
            .iter()
            .filter(|c| self.visible_on(m, c) && !c.fullscreen)
            .map(|c| self.deco_for(c).border_shader)
            .chain(
                self.ghosts.iter().filter(|g| !g.fullscreen && g.visible_on(m)).map(|g| g.deco.border_shader.clone()),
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
            self.cursor_elements_at(renderer, scale, self.cursor - self.origin_of(m))
        } else {
            Vec::new()
        };
        if with_cursor {
            out.extend(self.dnd_icon_elements(renderer, m, scale));
        }
        out.extend(self.ime_popup_elements(renderer, m, scale));
        // Override-redirect X11 windows (menus, tooltips) sit on top of everything, under the input method's popup.
        for w in self.or_windows.iter().rev() {
            let Some(r) = self.or_geometry(w) else { continue };
            let at = (r.loc.x - self.origin_of(m).x, r.loc.y - self.origin_of(m).y);
            out.extend(
                render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
                    renderer,
                    &w.wl_surface().expect("or window with a surface"),
                    Point::<f64, Physical>::from((at.0 * scale, at.1 * scale)).to_i32_round(),
                    Scale::from(scale),
                    1.0,
                    Kind::Unspecified,
                )
                .into_iter()
                .map(UwcElement::Layer),
            );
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
        out.extend(self.ghost_elements(renderer, shaders.as_ref(), &user, scale, m, Pass::Over));
        let mut fullscreen = self.render_elements(renderer, shaders.as_ref(), &user, scale, m, Pass::Fullscreen);
        fullscreen.extend(self.ghost_elements(renderer, shaders.as_ref(), &user, scale, m, Pass::Fullscreen));
        if !fullscreen.is_empty() {
            out.extend(fullscreen);
            let (w, h) = self.screen_size_of(m);
            let geo = Rectangle::from_size(Size::from(((w * scale).round() as i32, (h * scale).round() as i32)));
            out.push(UwcElement::from(SolidColorRenderElement::new(
                self.fullscreen_bg_id.clone(),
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
        out.extend(self.ghost_elements(renderer, shaders.as_ref(), &user, scale, m, Pass::Canvas));
        out.extend(self.layer_elements_on(m, renderer, scale, &[Layer::Bottom, Layer::Background]));
        if let Some((program, _)) = background {
            let (w, h) = self.screen_size_of(m);
            let vp = self.viewport_of(m);
            out.push(UwcElement::from(ShaderElement::user_background(
                &program,
                &self.background_id,
                self.deco_commit,
                Rectangle::from_size(Size::from(((w * scale).round() as i32, (h * scale).round() as i32))),
                self.start_time.elapsed().as_secs_f64(),
                (vp.x, vp.y),
                vp.zoom * scale,
            )));
        }
        // Blurred backdrops need the whole scene, so they are made last (blur.rs).
        let clear = self.tag_look().0;
        self.fill_blurs(renderer, &mut out, scale, clear);
        out
    }

    /// A user shader file, compiled once per config (`None` if it is unset or does not compile;
    /// then the reason is in `shader_errors`). The bool: it uses its time parameter.
    fn user_shader(&mut self, r: &mut GlesRenderer, kind: UserShader, file: &str) -> Option<(GlesPixelProgram, bool)> {
        if file.is_empty() {
            return None;
        }
        let path = crate::config::resolve(file, &self.config.dir);
        let key = (kind, path.clone());
        if let Some(v) = self.user_shaders.get(&key) {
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
                self.shader_errors.remove(file);
                Some(p)
            }
            Err(msg) => {
                tracing::warn!("shader {file}: {msg}");
                self.shader_errors.insert(file.to_string(), msg);
                // The next frame shows it (notice.rs).
                self.animating = true;
                None
            }
        };
        self.ipc.dirty = true;
        self.user_shaders.insert(key, v.clone());
        v
    }

    /// Some visible window shows a gradient border that turns (rules can turn it on per window).
    fn spinning_border_visible(&self) -> bool {
        self.clients.iter().filter(|w| self.visible(w) && !w.fullscreen).any(|w| {
            let d = self.deco_for(w);
            let gradient = d.border_gradient.is_some() || (d.focus_gradient.is_some() && self.focus == Some(w.id));
            d.border_spin_ms != 0.0 && d.border_width > 0 && gradient
        })
    }

    fn look(&self, c: &Client, o: &Deco) -> Look {
        self.look_of(self.focus == Some(c.id), c.urgent, c.fx.alpha, c.fx.focus_fade, o)
    }

    /// A window's look for a given focus and fade (the same for a ghost, with its own fade),
    /// crossfading from the other focus state over `focus_fade` (0..1, `focus-ms`).
    fn look_of(&self, focused: bool, urgent: bool, fade: f64, focus_fade: f64, o: &Deco) -> Look {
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
            (true, Some(g), _) => Paint::Gradient(g.clone(), spin),
            (true, None, _) => Paint::Solid(o.focus_color),
            (false, _, Some(g)) => Paint::Gradient(g.clone(), spin),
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

        for c in self.in_pass(m, pass) {
            // The options with this window's rules applied.
            let deco = self.deco_for(c);
            let o = &deco;
            let look = self.look(c, o);
            let pl = self.place_on(m, c, &c.fx);
            // Window px to physical output px.
            let z = pl.zoom;
            let k = z * scale;
            let g = c.geo_loc();
            let size = c.size();
            // The content box (the window geometry) and the outer (border) box, physical px.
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
            let bw = if decorated { o.border_width as f64 * k } else { 0.0 };
            let outer = Rectangle::new(
                (content.loc.x - bw, content.loc.y - bw).into(),
                Size::from((content.size.w + 2.0 * bw, content.size.h + 2.0 * bw)),
            );
            let radius = if decorated { o.corner_radius * k } else { 0.0 };
            // Content corners follow the border's inner edge.
            let inner_radius = (radius - bw).max(0.0);
            let [dim_id, backdrop_id, border_id, shadow_id] = &c.deco_ids;

            // Nobody who looks at a capture gets to see it, or its menus.
            let secret = self.capturing && o.hide_from_capture;
            // Popups sit above their toplevel; `Space` does the same placement.
            let g = c.geo_loc();
            if let Some(surface) = c.surface().filter(|_| !secret) {
                for (popup, offset) in smithay::desktop::PopupManager::popups_for_surface(&surface) {
                    let rel: Point<i32, smithay::utils::Logical> = g + offset - popup.geometry().loc;
                    let at = origin + rel.to_f64().to_physical(scale).to_i32_round();
                    let els = render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
                        renderer,
                        popup.wl_surface(),
                        at,
                        Scale::from(scale),
                        look.alpha,
                        Kind::Unspecified,
                    );
                    out.extend(
                        els.into_iter().map(|e| UwcElement::from(RescaleRenderElement::from_element(e, origin, z))),
                    );
                    let at = origin.to_f64() + (at - origin).to_f64().upscale(z);
                    out.extend(self.surface_blur(shaders, popup.wl_surface(), at, k, o, c.fx.alpha as f32));
                }
            }

            if let (Some(s), true) = (shaders, decorated && look.dim > 0.0) {
                out.push(UwcElement::from(ShaderElement::rounded_box(
                    s,
                    dim_id,
                    commit,
                    content.to_i32_round(),
                    inner_radius,
                    0.0,
                    &Paint::Solid([0.0, 0.0, 0.0, look.dim as f32]),
                )));
            }

            if secret {
                out.push(black_box(shaders, backdrop_id, commit, content, inner_radius));
            } else {
                let els = c.render_content(renderer, origin, scale, look.alpha);
                for e in els {
                    let e = RescaleRenderElement::from_element(e, origin, z);
                    out.push(RoundedElement::wrap(e, shaders, content, inner_radius, Scale::from(scale)));
                }
            }

            if !decorated {
                continue;
            }
            let Some(s) = shaders else {
                out.extend(self.solid_border(m, c, o, &look, scale));
                continue;
            };
            if o.backdrop_color[3] > 0.0 && c.fx.alpha > 0.0 && !secret {
                out.push(UwcElement::from(ShaderElement::rounded_box(
                    s,
                    backdrop_id,
                    commit,
                    content.to_i32_round(),
                    inner_radius,
                    0.0,
                    &Paint::Solid({
                        let mut b = o.backdrop_color;
                        b[3] *= c.fx.alpha as f32;
                        b
                    }),
                )));
            }
            if bw > 0.0 {
                out.push(UwcElement::from(match user.get(&o.border_shader) {
                    Some(program) => ShaderElement::user_box(
                        program,
                        border_id,
                        commit,
                        outer.to_i32_round(),
                        radius,
                        bw,
                        &look.border,
                        self.start_time.elapsed().as_secs_f64(),
                        self.focus == Some(c.id),
                    ),
                    None => {
                        ShaderElement::rounded_box(s, border_id, commit, outer.to_i32_round(), radius, bw, &look.border)
                    }
                }));
            }
            // The blurred backdrop sits under the content, border and backdrop colour, over the shadow;
            // `fill_blurs` makes it once the whole scene is known.
            if let Some(b) = self.window_blur(c, o).filter(|_| c.fx.alpha > 0.0 && s.blur.is_some() && !secret) {
                let p = crate::blur::BlurParams::from_deco(o, b.radius * k, inner_radius, c.fx.alpha as f32);
                out.push(UwcElement::from(crate::blur::BlurElement::of_window(&self.blur, s, &b, content, k, p)));
            }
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
        pass: Pass,
    ) -> Vec<UwcElement> {
        let mut out: Vec<UwcElement> = Vec::new();
        let commit = self.deco_commit;
        let vp = self.viewport_of(m);

        let its = |g: &Ghost| match (g.fullscreen, g.over) {
            (true, _) => Pass::Fullscreen,
            (_, true) => Pass::Over,
            _ => Pass::Canvas,
        };
        for g in self.ghosts.iter().filter(|g| its(g) == pass && g.visible_on(m)) {
            let o = &g.deco;
            if self.capturing && o.hide_from_capture {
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
            let bw = if decorated { o.border_width as f64 * k } else { 0.0 };
            let outer = Rectangle::new(
                (content.loc.x - bw, content.loc.y - bw).into(),
                Size::from((content.size.w + 2.0 * bw, content.size.h + 2.0 * bw)),
            );
            let radius = if decorated { o.corner_radius * k } else { 0.0 };
            let inner_radius = (radius - bw).max(0.0);
            let [dim_id, backdrop_id, border_id, shadow_id] = &g.deco_ids;

            if let (Some(s), true) = (shaders, decorated && look.dim > 0.0) {
                out.push(UwcElement::from(ShaderElement::rounded_box(
                    s,
                    dim_id,
                    commit,
                    content.to_i32_round(),
                    inner_radius,
                    0.0,
                    &Paint::Solid([0.0, 0.0, 0.0, look.dim as f32]),
                )));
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
                    out.push(RoundedElement::wrap(e, shaders, content, inner_radius, Scale::from(scale)));
                }
                Err(e) => tracing::warn!("ghost: {e}"),
            }

            if !decorated {
                continue;
            }
            let Some(s) = shaders else { continue };
            if o.backdrop_color[3] > 0.0 && g.alpha > 0.0 {
                out.push(UwcElement::from(ShaderElement::rounded_box(
                    s,
                    backdrop_id,
                    commit,
                    content.to_i32_round(),
                    inner_radius,
                    0.0,
                    &Paint::Solid({
                        let mut b = o.backdrop_color;
                        b[3] *= g.alpha as f32;
                        b
                    }),
                )));
            }
            if bw > 0.0 {
                out.push(UwcElement::from(match user.get(&o.border_shader) {
                    Some(program) => ShaderElement::user_box(
                        program,
                        border_id,
                        commit,
                        outer.to_i32_round(),
                        radius,
                        bw,
                        &look.border,
                        self.start_time.elapsed().as_secs_f64(),
                        g.focused,
                    ),
                    None => {
                        ShaderElement::rounded_box(s, border_id, commit, outer.to_i32_round(), radius, bw, &look.border)
                    }
                }));
            }
            // The blurred backdrop under the ghost's last frame, over the shadow (like a window's).
            if let Some(b) = g.blur.as_ref().filter(|_| g.alpha > 0.0 && s.blur.is_some()) {
                let p = crate::blur::BlurParams::from_deco(o, b.radius * k, inner_radius, g.alpha as f32);
                out.push(UwcElement::from(crate::blur::BlurElement::of_window(&self.blur, s, b, content, k, p)));
            }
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
        }
        out
    }

    /// Square solid borders, for when the shaders are not available.
    fn solid_border(&self, m: usize, c: &Client, o: &Deco, look: &Look, scale: f64) -> Vec<UwcElement> {
        let bw = o.border_width;
        if bw <= 0 {
            return vec![];
        }
        let pl = self.place_on(m, c, &c.fx);
        // Window px (relative to the geometry's top-left) to physical px.
        let phys = |x: f64, y: f64| -> Point<i32, Physical> {
            (((pl.origin.x + x * pl.zoom) * scale).round() as i32, ((pl.origin.y + y * pl.zoom) * scale).round() as i32)
                .into()
        };
        let s = c.size();
        let (w, h, b) = (s.w as f64, s.h as f64, bw as f64);
        let (o0, o1) = (phys(-b, -b), phys(w + b, h + b));
        let (i0, i1) = (phys(0.0, 0.0), phys(w, h));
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
