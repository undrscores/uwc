//! wlr-layer-shell: bars, panels, docks, launchers, notifications, wallpaper programs.
//!
//! Layer surfaces belong to the screen, not the canvas: they never pan or zoom. Background and
//! bottom layers are drawn under the windows, top and overlay above them. Exclusive zones shrink
//! the work area, which is where new windows are centred and what reveal / center / fit aim at.
//!
//! Keyboard: a mapped top/overlay surface asking for exclusive interactivity takes the keyboard
//! until it unmaps or gives it up; on-demand surfaces take it when clicked. While a layer surface
//! has the keyboard, window focus changes are remembered but not applied.

use std::cell::Cell;

use smithay::{
    backend::renderer::{
        element::{
            surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
            utils::RescaleRenderElement,
            Id, Kind,
        },
        gles::GlesRenderer,
        utils::with_renderer_surface_state,
    },
    delegate_layer_shell,
    desktop::{layer_map_for_output, LayerSurface, PopupKind, WindowSurfaceType},
    output::Output,
    reexports::wayland_server::protocol::{wl_output::WlOutput, wl_surface::WlSurface},
    utils::{Logical, Physical, Point, Rectangle, Scale, SERIAL_COUNTER},
    wayland::{
        compositor::with_states,
        shell::{
            wlr_layer::{
                KeyboardInteractivity, Layer as WlrLayer, LayerSurface as WlrLayerSurface, LayerSurfaceData,
                WlrLayerShellHandler, WlrLayerShellState,
            },
            xdg::PopupSurface,
        },
    },
};

use crate::{
    blur::{BlurElement, BlurParams, WindowBlur},
    canvas::Area,
    deco::{RoundedElement, Shaders},
    focus::KeyTarget,
    ghosts::Ghost,
    render::{Framed, UwcElement},
    rules::Deco,
    stack::{Pass, Plane},
    state::Uwc,
};

/// What drawing a layer surface's decoration needs to remember (in its user data).
struct Drawn {
    ids: [Id; 4],
    /// Of the textures for the blur behind it.
    blur_key: u32,
    /// It has something to show; how far it is faded in (`layer-ms`).
    mapped: Cell<bool>,
    fade: Cell<f64>,
}

/// What is under a screen point.
pub enum Under {
    /// A window's surface; `origin` and `location` are in the window's space (canvas px for canvas windows, screen px
    /// for pinned and fullscreen ones), so surface-local coordinates come out right whatever the zoom.
    Window { idx: usize, surface: WlSurface, origin: Point<f64, Logical>, location: Point<f64, Logical> },
    /// The tab of window `tab`, on the strip above the window at `idx` (tabs.rs).
    Tab { idx: usize, tab: u32 },
    /// A layer surface (or one of its popups / subsurfaces); `origin` is in screen px.
    Layer { root: WlSurface, surface: WlSurface, origin: Point<f64, Logical>, interactive: bool, background: bool },
}

impl Under {
    pub fn window(&self) -> Option<usize> {
        match self {
            Under::Window { idx, .. } | Under::Tab { idx, .. } => Some(*idx),
            Under::Layer { .. } => None,
        }
    }
}

pub fn layer_name(l: WlrLayer) -> &'static str {
    match l {
        WlrLayer::Background => "background",
        WlrLayer::Bottom => "bottom",
        WlrLayer::Top => "top",
        WlrLayer::Overlay => "overlay",
    }
}

impl Uwc {
    /// The cursor monitor's output.
    pub fn output(&self) -> Option<Output> {
        self.output_of(self.cur)
    }

    pub fn output_of(&self, m: usize) -> Option<Output> {
        self.monitors.get(m).map(|x| x.output.clone())
    }

    /// The monitor an output belongs to.
    pub fn mon_by_output(&self, o: &Output) -> Option<usize> {
        self.monitors.iter().position(|m| m.output.name() == o.name())
    }

    /// The screen minus what layer surfaces reserve (logical px), on the cursor monitor.
    pub fn work_area(&self) -> Area {
        self.work_area_of(self.cur)
    }

    pub fn work_area_of(&self, m: usize) -> Area {
        let (sw, sh) = self.monitors.get(m).map(|x| (x.size.w as f64, x.size.h as f64)).unwrap_or((1280.0, 720.0));
        let Some(o) = self.output_of(m) else { return (0.0, 0.0, sw, sh) };
        let z = layer_map_for_output(&o).non_exclusive_zone();
        if z.size.w <= 0 || z.size.h <= 0 {
            return (0.0, 0.0, sw, sh);
        }
        (z.loc.x as f64, z.loc.y as f64, z.size.w as f64, z.size.h as f64)
    }

    fn layer_under(o: &Output, layer: WlrLayer, p: Point<f64, Logical>) -> Option<Under> {
        let map = layer_map_for_output(o);
        let l = map.layer_under(layer, p)?;
        let geo = map.layer_geometry(l)?;
        let (surface, loc) = l.surface_under(p - geo.loc.to_f64(), WindowSurfaceType::ALL)?;
        let interactive = l.cached_state().keyboard_interactivity != KeyboardInteractivity::None;
        Some(Under::Layer {
            root: l.wl_surface().clone(),
            surface,
            origin: (geo.loc + loc).to_f64(),
            interactive,
            background: matches!(layer, WlrLayer::Background | WlrLayer::Bottom),
        })
    }

    /// Topmost thing under global point `p` (the monitors side by side), in drawing order: overlay
    /// layer, top layer, windows over a fullscreen one, fullscreen windows, the other windows, bottom and
    /// background layers — all on the monitor the point is on, in that monitor's coordinates. A fullscreen window
    /// that nothing is over covers the top layer too. Nothing, on a locked screen (see `lock_surface_on`).
    pub fn under(&self, p: Point<f64, Logical>) -> Option<Under> {
        if self.is_locked() {
            return None;
        }
        let p_global = p;
        let m = self.mon_at(p);
        let o = self.output_of(m);
        let p = p - self.monitors.get(m).map(|x| x.origin).unwrap_or((0.0, 0.0).into());
        // Override-redirect X11 windows (menus, tooltips) are on top of everything.
        if let Some(u) = self.or_under(m, p) {
            return Some(u);
        }
        if let Some(mut u) = self.ime_popup_under(p_global) {
            if let Under::Layer { origin, .. } = &mut u {
                *origin -= self.origin_of(m);
            }
            return Some(u);
        }
        if let Some(u) = o.as_ref().and_then(|o| Self::layer_under(o, WlrLayer::Overlay, p)) {
            return Some(u);
        }
        if !self.covered(m) {
            if let Some(u) = o.as_ref().and_then(|o| Self::layer_under(o, WlrLayer::Top, p)) {
                return Some(u);
            }
        }
        if let Some(u) = self.window_under(m, p, Pass::Over).or_else(|| self.window_under(m, p, Pass::Fullscreen)) {
            return Some(u);
        }
        // Under a fullscreen window everything is covered by fullscreen-bg: nothing there takes the pointer.
        if self.in_pass(m, Pass::Fullscreen).next().is_some() {
            return None;
        }
        if let Some(u) = self.window_under(m, p, Pass::Canvas) {
            return Some(u);
        }
        if let Some(o) = &o {
            for l in [WlrLayer::Bottom, WlrLayer::Background] {
                if let Some(u) = Self::layer_under(o, l, p) {
                    return Some(u);
                }
            }
        }
        None
    }

    /// Point the keyboard at the focused layer surface if there is one, else at the focused window.
    /// A session lock takes it over: what covers the pointer's monitor gets every key.
    pub fn update_keyboard_focus(&mut self) {
        let target = if self.is_locked() {
            self.lock_surface_for_keys().map(|s| KeyTarget::new(s.wl_surface().clone(), None))
        } else if let Some(layer) = &self.layer_focus {
            Some(KeyTarget::new(layer.clone(), None))
        } else {
            let c = self.focus.and_then(|id| self.client_index(id)).map(|i| &self.clients[i]);
            c.and_then(|c| Some(KeyTarget::new(c.surface()?, c.x11())))
        };
        let kb = self.keyboard();
        if kb.current_focus() != target {
            let next = target.as_ref().and_then(KeyTarget::client);
            self.shortcuts_before_focus(next.as_ref());
            kb.set_focus(self, target, SERIAL_COUNTER.next_serial());
        }
        self.ipc.dirty = true;
    }

    pub fn set_layer_focus(&mut self, surface: Option<WlSurface>) {
        if self.layer_focus != surface {
            self.layer_focus = surface;
            self.update_keyboard_focus();
        }
    }

    /// The focused layer surface wants the keyboard for itself (exclusive, on top or overlay).
    pub fn layer_focus_is_exclusive(&self) -> bool {
        let Some(f) = &self.layer_focus else { return false };
        self.monitors.iter().any(|m| Self::layer_exclusive_on(&m.output, f))
    }

    fn layer_exclusive_on(o: &Output, f: &WlSurface) -> bool {
        let map = layer_map_for_output(o);
        map.layer_for_surface(f, WindowSurfaceType::TOPLEVEL).is_some_and(|l| {
            l.cached_state().keyboard_interactivity == KeyboardInteractivity::Exclusive
                && matches!(l.layer(), WlrLayer::Top | WlrLayer::Overlay)
        })
    }

    /// A commit on a layer surface: lay the layers out again, configure, and follow its keyboard wishes.
    /// Returns false if `root` is not a layer surface.
    pub fn layer_commit(&mut self, root: &WlSurface) -> bool {
        clamp_layer_state(root);
        let Some(o) = self
            .monitors
            .iter()
            .map(|m| m.output.clone())
            .find(|o| layer_map_for_output(o).layer_for_surface(root, WindowSurfaceType::TOPLEVEL).is_some())
        else {
            return false;
        };
        let mut map = layer_map_for_output(&o);
        let Some(layer) = map.layer_for_surface(root, WindowSurfaceType::TOPLEVEL).cloned() else {
            return false;
        };
        let initial = with_states(root, |s| {
            s.data_map.get::<LayerSurfaceData>().map(|d| d.lock().unwrap().initial_configure_sent).unwrap_or(true)
        });
        map.arrange();
        if !initial {
            layer.layer_surface().send_configure();
        }
        let mapped = map.layer_geometry(&layer).is_some_and(|g| !g.is_empty())
            && with_states(root, |s| {
                s.data_map
                    .get::<smithay::backend::renderer::utils::RendererSurfaceStateUserData>()
                    .is_some_and(|d| d.lock().unwrap().buffer().is_some())
            });
        drop(map);
        if let Some(d) = layer.user_data().get::<Drawn>() {
            if mapped && !d.mapped.replace(mapped) && self.deco_for_layer(&layer).layer_ms > 0.0 {
                if !self.anim_running() {
                    self.begin_anim();
                }
                d.fade.set(0.0);
            }
            d.mapped.set(mapped);
        }

        let wants = layer.cached_state().keyboard_interactivity;
        let on_top = matches!(layer.layer(), WlrLayer::Top | WlrLayer::Overlay);
        if mapped && wants == KeyboardInteractivity::Exclusive && on_top {
            self.set_layer_focus(Some(root.clone()));
        } else if self.layer_focus.as_ref() == Some(root) && (wants == KeyboardInteractivity::None || !mapped) {
            self.set_layer_focus(None);
        }
        self.refit();
        self.refresh_pointer();
        self.damage();
        true
    }

    /// Layer surfaces of `layers` (in that order, each topmost first) as elements, popups above their parent.
    pub fn layer_elements_on(
        &self,
        m: usize,
        renderer: &mut GlesRenderer,
        scale: f64,
        layers: &[WlrLayer],
    ) -> Vec<UwcElement> {
        let Some(o) = self.output_of(m) else { return vec![] };
        let map = layer_map_for_output(&o);
        let shaders = Shaders::get(renderer);
        let mut out = Vec::new();
        for &which in layers {
            let ghosts = Plane::Layer(which);
            out.extend(self.ghost_elements(renderer, shaders.as_ref(), &Default::default(), scale, m, ghosts));
            for l in map.layers_on(which).rev() {
                let Some(geo) = map.layer_geometry(l) else { continue };
                let deco = self.deco_for_layer(l);
                if self.captures.drawing && deco.hide_from_capture {
                    continue;
                }
                let loc = geo.loc.to_f64().to_physical(scale).to_i32_round();
                let fade = l.user_data().get::<Drawn>().map_or(1.0, |d| d.fade.get());
                let o = crate::menus::Owner {
                    mon: m,
                    at: loc,
                    scale,
                    zoom: 1.0,
                    inset: (0, 0).into(),
                    alpha: 1.0,
                    fade: 1.0,
                };
                out.extend(self.menu_elements(renderer, shaders.as_ref(), l.wl_surface(), o, &deco));
                // (Before its first buffer there is nothing to decorate.)
                let drawn = l.user_data().get::<Drawn>().filter(|_| with_buffer(l.wl_surface()));
                if let (Some(s), Some(drawn), true) = (&shaders, drawn, decorated(&deco)) {
                    let look = self.look_of(false, false, fade, 1.0, &deco);
                    let content = geo.to_f64().to_physical(scale);
                    let f = Framed::new(&deco, &look, &drawn.ids, content, scale).faded(fade);
                    let els = own_elements(renderer, l, loc, scale, look.alpha);
                    let colors = self.colors_on(renderer, m, l.wl_surface());
                    out.extend(els.into_iter().map(|e| {
                        let e = RescaleRenderElement::from_element(e, loc, 1.0);
                        RoundedElement::wrap(e, Some(s), &colors, content, f.inner_radius, Scale::from(scale))
                    }));
                    let all = (deco.blur_radius > 0.0 && s.blur.is_some()).then(|| {
                        let p = BlurParams::from_deco(&deco, deco.blur_radius * scale, f.inner_radius, fade as f32);
                        BlurElement::new(&self.blur.cache, s, drawn.blur_key, content.to_i32_round(), p)
                    });
                    if all.is_none() {
                        out.extend(self.surface_blur(Some(s), l.wl_surface(), content.loc, scale, &deco, fade as f32));
                    }
                    out.extend(self.behind(s, &Default::default(), &f, all, false));
                    continue;
                }
                let colors = self.colors_on(renderer, m, l.wl_surface());
                let els = own_elements(renderer, l, loc, scale, fade as f32);
                out.extend(crate::render::in_colors(els, shaders.as_ref(), &colors, scale));
                // Elements are topmost first, so the blur goes after (under) the surface and its popups.
                // A surface that asked for a background effect (ext-background-effect) gets the
                // blur of what is behind it, under itself, like a blurred window (blur.rs). The
                // region is surface-local; the layer geometry places the surface on the screen.
                // No region (the initial state, or a null/empty region) means nothing is blurred.
                let at = geo.loc.to_f64().to_physical(scale);
                out.extend(self.surface_blur(shaders.as_ref(), l.wl_surface(), at, scale, &deco, fade as f32));
            }
        }
        out
    }

    /// A layer surface that is going away, as it looks now, to fade out over `layer-ms`. None when there is nothing to
    /// draw it with (headless), or the program took its picture away already.
    fn layer_ghost(&mut self, l: &LayerSurface, m: usize, geo: Rectangle<i32, Logical>) -> Option<Ghost> {
        let shown = with_buffer(l.wl_surface()) && !geo.is_empty() && !self.is_locked();
        let deco = self.deco_for_layer(l);
        if deco.layer_ms <= 0.0 || !shown {
            return None;
        }
        let k = self.output_of(m)?.current_scale().fractional_scale();
        let px = geo.size.to_f64().to_physical(k).to_i32_round();
        let buffer = self.with_renderer(|_, r| {
            let els = own_elements(r, l, (0, 0).into(), k, 1.0);
            crate::capture::render_to_memory(r, &els, px, k)
        })?;
        let drawn = l.user_data().get::<Drawn>()?;
        let blur = if deco.blur_radius > 0.0 {
            Some(WindowBlur { key: drawn.blur_key, radius: deco.blur_radius, parts: None })
        } else {
            let asked = self.bg_effect_of(l.wl_surface()).filter(|_| deco.requested_blur_radius > 0.0);
            asked.map(|(key, parts)| WindowBlur { key, radius: deco.requested_blur_radius, parts: Some(parts) })
        };
        Some(Ghost {
            buffer: buffer.ok()?,
            k,
            size: geo.size,
            canvas: (0.0, 0.0).into(),
            pin: Some(geo.loc.to_f64()),
            pin_mon: m,
            scale: 1.0,
            fullscreen: false,
            fs_mon: m,
            plane: Plane::Layer(l.layer()),
            fade_ms: deco.layer_ms,
            deco,
            focused: false,
            alpha: drawn.fade.get(),
            scale_fx: 1.0,
            shrink_to: 1.0,
            deco_ids: std::array::from_fn(|_| Id::new()),
            blur,
        })
    }

    /// A layer surface is still fading in.
    pub fn layers_fading(&self) -> bool {
        let fading = |l: &LayerSurface| l.user_data().get::<Drawn>().is_some_and(|d| d.fade.get() < 1.0);
        self.monitors.iter().any(|m| layer_map_for_output(&m.output).layers().any(fading))
    }

    /// Layer surfaces fade in as windows do. True while one still does.
    pub fn step_layers(&mut self, dt: f64) -> bool {
        if !self.layers_fading() {
            return false;
        }
        for m in &self.monitors {
            for l in layer_map_for_output(&m.output).layers() {
                let Some(d) = l.user_data().get::<Drawn>().filter(|d| d.fade.get() < 1.0) else { continue };
                let k = (-dt / (self.deco_for_layer(l).layer_ms / 1000.0 / 4.0).max(1e-4)).exp();
                let left = (1.0 - d.fade.get()) * k;
                d.fade.set(if left < 0.01 { 1.0 } else { 1.0 - left });
            }
        }
        self.deco_commit.increment();
        self.redraw = true;
        self.layers_fading()
    }

    /// How a layer surface is decorated: not, unless a rule says so.
    pub fn deco_for_layer(&self, l: &LayerSurface) -> Deco {
        let rules: Vec<&crate::rules::Rule> = self.config.rules.iter().chain(&self.config_file.ipc_rules).collect();
        crate::rules::resolve_layer(&self.config.deco, &rules, l.namespace(), layer_name(l.layer()), &self.config.vars)
    }

    /// The texture keys of the layer surfaces that a rule blurs (see `blur_keys`).
    pub fn layer_blur_keys(&self) -> Vec<u32> {
        let mut keys = Vec::new();
        for m in &self.monitors {
            for l in layer_map_for_output(&m.output).layers() {
                if self.deco_for_layer(l).blur_radius > 0.0 {
                    keys.extend(l.user_data().get::<Drawn>().map(|d| d.blur_key));
                }
            }
        }
        keys
    }

    /// Move the layer surfaces of the old output to a new one (output hotplug, a new mode).
    pub fn move_layers(from: &Output, to: &Output) {
        if from == to {
            return;
        }
        let layers: Vec<LayerSurface> = layer_map_for_output(from).layers().cloned().collect();
        let mut old = layer_map_for_output(from);
        for l in &layers {
            old.unmap_layer(l);
        }
        drop(old);
        let mut new = layer_map_for_output(to);
        for l in &layers {
            let _ = new.map_layer(l);
        }
        new.arrange();
    }

    /// The output is going away: its layer surfaces are closed, as the protocol says.
    pub fn close_layers(&mut self, output: &Output) {
        let mut map = layer_map_for_output(output);
        let layers: Vec<LayerSurface> = map.layers().cloned().collect();
        for l in &layers {
            l.layer_surface().send_close();
            map.unmap_layer(l);
        }
        drop(map);
        if layers.iter().any(|l| self.layer_focus.as_ref() == Some(l.wl_surface())) {
            self.set_layer_focus(None);
        }
    }

    /// What a click at `p` would hit, for IPC: `window:ID`, `layer:NAMESPACE` or nothing.
    pub fn under_name(&self, p: Point<f64, Logical>) -> Option<String> {
        match self.under(p)? {
            Under::Window { idx, .. } => Some(format!("window:{}", self.clients[idx].id)),
            Under::Tab { tab, .. } => Some(format!("tab:{tab}")),
            Under::Layer { root, .. } => {
                let o = self.output_of(self.mon_at(p))?;
                let map = layer_map_for_output(&o);
                let ns = map.layers().find(|l| *l.wl_surface() == root).map(|l| l.namespace().to_string());
                Some(format!("layer:{}", ns.unwrap_or_else(|| "?".into())))
            }
        }
    }

    /// For IPC: the layer surfaces on every output.
    pub fn layer_info(&self) -> Vec<crate::protocol::Layer> {
        let mut out = Vec::new();
        for m in &self.monitors {
            let map = layer_map_for_output(&m.output);
            for l in map.layers() {
                let Some(g) = map.layer_geometry(l) else { continue };
                out.push(self.layer_details(l, g));
            }
        }
        out
    }

    /// Layer surface `l`, which is at `g`.
    pub fn layer_details(&self, l: &LayerSurface, g: Rectangle<i32, Logical>) -> crate::protocol::Layer {
        crate::protocol::Layer {
            namespace: l.namespace().to_string(),
            layer: layer_name(l.layer()),
            rect: crate::protocol::Rect {
                x: g.loc.x as i64,
                y: g.loc.y as i64,
                width: g.size.w as i64,
                height: g.size.h as i64,
            },
            keyboard: self.layer_focus.as_ref() == Some(l.wl_surface()),
        }
    }
}

impl WlrLayerShellHandler for Uwc {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.globals.layer_shell
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        output: Option<WlOutput>,
        _layer: WlrLayer,
        namespace: String,
    ) {
        // The output it asked for, else the pointer's.
        let asked = output.as_ref().and_then(Output::from_resource);
        let Some(o) = asked.filter(|o| self.mon_by_output(o).is_some()).or_else(|| self.output()) else {
            surface.send_close();
            return;
        };
        let l = LayerSurface::new(surface, namespace);
        let ids = std::array::from_fn(|_| Id::new());
        let blur_key = self.blur.next_key;
        l.user_data().insert_if_missing(|| Drawn { ids, blur_key, mapped: Cell::new(false), fade: Cell::new(1.0) });
        self.blur.next_key += 1;
        let res = layer_map_for_output(&o).map_layer(&l);
        if let Err(e) = res {
            tracing::warn!("layer surface: {e}");
        }
    }

    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: PopupSurface) {
        let _ = self.popups.track_popup(PopupKind::Xdg(popup));
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        for m in 0..self.monitors.len() {
            let output = self.monitors[m].output.clone();
            let map = layer_map_for_output(&output);
            let found = map.layers().find(|l| l.layer_surface() == &surface).cloned();
            let Some(l) = found else { continue };
            let geo = map.layer_geometry(&l);
            drop(map);
            let idle = !self.anim_running();
            if let Some(ghost) = geo.and_then(|geo| self.layer_ghost(&l, m, geo)) {
                self.ghosts.fading.push(ghost);
                if idle {
                    self.begin_anim();
                }
            }
            layer_map_for_output(&output).unmap_layer(&l);
        }
        if self.layer_focus.as_ref() == Some(surface.wl_surface()) {
            self.set_layer_focus(None);
        }
        self.refit();
        self.refresh_pointer();
        self.damage();
    }
}

delegate_layer_shell!(Uwc);

/// The surface and its subsurfaces, not its menus.
fn own_elements(
    renderer: &mut GlesRenderer,
    l: &LayerSurface,
    at: Point<i32, Physical>,
    scale: f64,
    alpha: f32,
) -> Vec<WaylandSurfaceRenderElement<GlesRenderer>> {
    render_elements_from_surface_tree(renderer, l.wl_surface(), at, Scale::from(scale), alpha, Kind::Unspecified)
}

fn with_buffer(s: &WlSurface) -> bool {
    with_renderer_surface_state(s, |s| s.buffer().is_some()) == Some(true)
}

/// Whether there is anything to draw differently.
fn decorated(d: &Deco) -> bool {
    let around = d.border_width > 0 || d.shadow_size > 0.0 || d.backdrop_color[3] > 0.0 || d.blur_radius > 0.0;
    around || d.corner_radius > 0.0 || d.opacity < 1.0
}

/// The numbers a layer surface asked for are the client's: margins, size and exclusive zone far beyond any
/// screen are cut back before the layout maths (smithay's, which overflows on them) sees them.
fn clamp_layer_state(root: &WlSurface) {
    use smithay::wayland::shell::wlr_layer::{ExclusiveZone, LayerSurfaceCachedState, LAYER_SURFACE_ROLE};
    const LIMIT: i32 = 100_000;
    if smithay::wayland::compositor::get_role(root) != Some(LAYER_SURFACE_ROLE) {
        return;
    }
    with_states(root, |s| {
        let mut guard = s.cached_state.get::<LayerSurfaceCachedState>();
        let st = guard.current();
        let c = |v: i32| v.clamp(-LIMIT, LIMIT);
        st.margin.top = c(st.margin.top);
        st.margin.bottom = c(st.margin.bottom);
        st.margin.left = c(st.margin.left);
        st.margin.right = c(st.margin.right);
        st.size = (st.size.w.clamp(0, LIMIT), st.size.h.clamp(0, LIMIT)).into();
        if let ExclusiveZone::Exclusive(z) = st.exclusive_zone {
            st.exclusive_zone = ExclusiveZone::Exclusive(z.min(LIMIT as u32));
        }
    });
}
