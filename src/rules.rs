//! Window rules and the decoration settings they can change.
//!
//! ```kdl
//! rule {
//!     match app-id="org.gnome.*"           // several `match` lines are alternatives
//!     match title="*YouTube*" focused=true // the properties of one match must all hold
//!     exclude app-id="org.gnome.Nautilus"  // a matching `exclude` takes the window back out
//!     open { tag 3; size 900 600; position 3000 0; pinned; fullscreen; maximized; minimized; above; widget; float; focus false }
//!     opacity 0.9                          // any decoration option, for these windows
//!     focus-gradient "#00aaff" "#aa00ff" angle=45
//! }
//! ```
//!
//! Differences from uwm, on purpose: app-id / title are exact strings or globs (`*`, `?`), not
//! unanchored regexes; what happens once when a window opens is in an explicit `open { }` block,
//! while decoration settings apply live and follow the window's state (`focused`, `tag`, `pinned`,
//! `fullscreen`, `maximized`, `above`, `widget`, `urgent`, `unused` matchers are re-checked whenever drawing); `exclude` exists.

use std::{collections::HashMap, rc::Rc};

use anyhow::{anyhow, bail, Context, Result};

use crate::{
    canvas::{EDGE, TAGCOUNT},
    config::{parse_color, range, Color, Gradient},
    kdl::{Node, Val},
};

/// Everything about how a window is decorated: the global options, and what rules override per window.
#[derive(Debug, Clone, PartialEq)]
pub struct Deco {
    pub border_width: i32,
    pub border_color: Color,
    pub focus_color: Color,
    pub urgent_color: Color,
    pub corner_radius: f64,
    pub shadow_size: f64,
    pub shadow_offset_x: f64,
    pub shadow_offset_y: f64,
    pub shadow_color: Color,
    pub shadow_spread: f64,
    /// Alpha 0 = the same as shadow_color.
    pub focus_shadow_color: Color,
    /// None = the same as shadow_size (-1 in the config and over IPC).
    pub focus_shadow_size: Option<f64>,
    pub backdrop_color: Color,
    pub opacity: f64,
    pub inactive_opacity: f64,
    pub inactive_dim: f64,
    /// Physical-ish px of canvas the background blur reaches; 0 = no blur (blur.rs).
    pub blur_radius: f64,
    /// The same for the parts of a window, menu or bar that ask for blur (background_effect.rs).
    pub requested_blur_radius: f64,
    /// How its menus look (menus.rs).
    pub menu_opacity: f64,
    pub menu_blur_radius: f64,
    pub menu_corner_radius: f64,
    /// What the blur does to the light behind: brightness and saturation multipliers, and how
    /// much noise to add (0-1). Defaults leave the backdrop as it is.
    pub blur_brightness: f64,
    pub blur_saturation: f64,
    pub blur_noise: f64,
    pub border_gradient: Option<Gradient>,
    pub focus_gradient: Option<Gradient>,
    pub urgent_gradient: Option<Gradient>,
    pub border_spin_ms: f64,
    /// A GLSL file drawing the border ("" = the built-in one).
    pub border_shader: String,
    /// Not a look, but it follows the same rules: the screen stays on while the window is in view (idle.rs).
    pub inhibit_idle: bool,
    /// Nor is this one: screenshots, recordings and shared screens show a black box in its place.
    pub hide_from_capture: bool,
    /// Nor this: a two-finger pinch over the window goes to its program, whatever `gestures` says (input.rs).
    pub client_pinch: bool,
    /// Whether a fullscreen window may skip the wait for the monitor (tearing.rs).
    pub tearing: crate::tearing::Tearing,
    /// This is a terminal, and a program started from it takes its place (swallow.rs).
    pub swallow: bool,
    /// When it asks to be fullscreen, it gets that inside its window (windowed.rs).
    pub windowed_fullscreen: bool,
    /// How high the tabs over a frame with several windows are, and the color of the ones behind (tabs.rs).
    pub tab_height: f64,
    pub tab_color: Color,
    /// How long bars, launchers and notifications take to fade in and out.
    pub layer_ms: f64,
}

impl Default for Deco {
    fn default() -> Self {
        Deco {
            border_width: 0,
            border_color: [0.267, 0.267, 0.267, 1.0],
            focus_color: [0.0, 0.333, 0.467, 1.0],
            urgent_color: [1.0, 0.0, 0.0, 1.0],
            corner_radius: 0.0,
            shadow_size: 0.0,
            shadow_offset_x: 0.0,
            shadow_offset_y: 6.0,
            shadow_color: [0.0, 0.0, 0.0, 0.6],
            shadow_spread: 0.0,
            focus_shadow_color: [0.0; 4],
            focus_shadow_size: None,
            backdrop_color: [0.0; 4],
            opacity: 1.0,
            inactive_opacity: 1.0,
            inactive_dim: 0.0,
            blur_radius: 0.0,
            requested_blur_radius: 12.0,
            menu_opacity: 1.0,
            menu_blur_radius: 0.0,
            menu_corner_radius: 0.0,
            blur_brightness: 1.0,
            blur_saturation: 1.0,
            blur_noise: 0.0,
            border_gradient: None,
            focus_gradient: None,
            urgent_gradient: None,
            border_spin_ms: 0.0,
            border_shader: String::new(),
            inhibit_idle: false,
            hide_from_capture: false,
            client_pinch: false,
            tearing: Default::default(),
            swallow: false,
            windowed_fullscreen: false,
            tab_height: 22.0,
            tab_color: [0.1, 0.1, 0.12, 1.0],
            layer_ms: 120.0,
        }
    }
}

impl Deco {
    /// Apply one decoration setting. `Ok(false)`: `n` is not a decoration setting at all.
    pub fn set(&mut self, n: &Node, vars: &HashMap<String, String>) -> Result<bool> {
        crate::options::set(crate::options::DECO, self, n, vars)
    }
}

pub fn parse_gradient(n: &Node, vars: &HashMap<String, String>) -> Result<Option<Gradient>> {
    let colors = n
        .args
        .iter()
        .map(|v| match v {
            Val::Str(s) => parse_color(s, vars),
            _ => Err(anyhow!("gradient colors are strings like \"#rrggbb\"")),
        })
        .collect::<Result<Vec<_>>>()?;
    // No colors turns the gradient off.
    if colors.is_empty() {
        return Ok(None);
    }
    if !(2..=6).contains(&colors.len()) {
        bail!("a gradient has 2 to 6 colors");
    }
    let mut angle = 90.0;
    for (k, v) in &n.props {
        match k.as_str() {
            "angle" => angle = range(v.as_num().ok_or_else(|| anyhow!("angle needs a number"))?, -3600.0, 3600.0)?,
            other => bail!("unknown gradient property `{other}` (angle)"),
        }
    }
    Ok(Some(Gradient { colors, angle }))
}

/// `*` matches any run of characters, `?` any one; everything else is literal. No wildcards = exact.
pub fn glob(pattern: &str, s: &str) -> bool {
    // (Every rule comes here for every window, often: no allocations.)
    let (mut pattern, mut rest) = (pattern.chars(), s.chars());
    // What comes after the last `*`, and where in the text that was tried.
    let mut star: Option<(std::str::Chars, std::str::Chars)> = None;
    loop {
        let here = rest.clone();
        match (pattern.next(), rest.next()) {
            (Some('*'), _) => {
                rest = here;
                star = Some((pattern.clone(), rest.clone()));
            }
            (None, None) => return true,
            (Some(p), Some(c)) if p == '?' || p == c => {}
            // It does not fit here: the `*` takes one more character, if there is one.
            _ => {
                let Some((after, tried)) = &mut star else { return false };
                if tried.next().is_none() {
                    return false;
                }
                (pattern, rest) = (after.clone(), tried.clone());
            }
        }
    }
}

/// What a rule can look at.
pub struct Facts<'a> {
    pub app_id: &'a str,
    pub title: &'a str,
    pub tags: u32,
    pub focused: bool,
    pub pinned: bool,
    pub fullscreen: bool,
    pub maximized: bool,
    pub above: bool,
    /// Part of the canvas rather than a window on it (widgets.rs).
    pub widget: bool,
    pub urgent: bool,
    /// Seconds since it had the keyboard; 0 while it does.
    pub unused: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Matcher {
    app_id: Option<String>,
    title: Option<String>,
    tag: Option<usize>,
    focused: Option<bool>,
    pinned: Option<bool>,
    fullscreen: Option<bool>,
    maximized: Option<bool>,
    above: Option<bool>,
    widget: Option<bool>,
    urgent: Option<bool>,
    unused: Option<f64>,
    /// These two are about bars, menus and other layer surfaces.
    namespace: Option<String>,
    layer: Option<String>,
}

/// The options a rule can set for a layer surface.
const LAYER_OPTIONS: &[&str] = &[
    "opacity",
    "corner-radius",
    "border-width",
    "border-color",
    "border-gradient",
    "shadow-size",
    "shadow-offset-x",
    "shadow-offset-y",
    "shadow-color",
    "shadow-spread",
    "backdrop-color",
    "blur-radius",
    "requested-blur-radius",
    "menu-opacity",
    "menu-blur-radius",
    "menu-corner-radius",
    "blur-brightness",
    "blur-saturation",
    "blur-noise",
    "hide-from-capture",
    "layer-ms",
];

impl Matcher {
    fn parse(n: &Node) -> Result<Matcher> {
        if !n.args.is_empty() {
            bail!("`{}` takes properties like app-id=\"foot\", not arguments", n.name);
        }
        let mut m = Matcher::default();
        for (k, v) in &n.props {
            let s = || v.as_str().map(str::to_string).ok_or_else(|| anyhow!("{k} needs a string"));
            let b = || v.as_bool().ok_or_else(|| anyhow!("{k} needs true or false"));
            match k.as_str() {
                "app-id" => m.app_id = Some(s()?),
                "title" => m.title = Some(s()?),
                "tag" => {
                    let t = v.as_num().ok_or_else(|| anyhow!("tag needs a number"))?;
                    if t.fract() != 0.0 || !(1.0..=TAGCOUNT as f64).contains(&t) {
                        bail!("tag must be 1 to {TAGCOUNT}");
                    }
                    m.tag = Some(t as usize - 1);
                }
                "focused" => m.focused = Some(b()?),
                "pinned" => m.pinned = Some(b()?),
                "fullscreen" => m.fullscreen = Some(b()?),
                "maximized" => m.maximized = Some(b()?),
                "above" => m.above = Some(b()?),
                "widget" => m.widget = Some(b()?),
                "urgent" => m.urgent = Some(b()?),
                "unused" => match v.as_num() {
                    Some(s) if s > 0.0 => m.unused = Some(s),
                    _ => bail!("unused needs a number of seconds"),
                },
                "namespace" => m.namespace = Some(s()?),
                "layer" => {
                    let l = s()?;
                    if !["background", "bottom", "top", "overlay"].contains(&l.as_str()) {
                        bail!("layer must be background, bottom, top or overlay");
                    }
                    m.layer = Some(l);
                }
                other => {
                    bail!("unknown match property `{other}` (app-id, title, tag, focused, pinned, fullscreen, maximized, above, widget, urgent, unused; namespace, layer)")
                }
            }
        }
        if m.for_layers()
            && m != (Matcher { namespace: m.namespace.clone(), layer: m.layer.clone(), ..Default::default() })
        {
            bail!("namespace and layer are for bars and menus, the rest is for windows: not both");
        }
        Ok(m)
    }

    fn for_layers(&self) -> bool {
        self.namespace.is_some() || self.layer.is_some()
    }

    fn fits_layer(&self, namespace: &str, layer: &str) -> bool {
        self.namespace.as_ref().is_none_or(|p| glob(p, namespace)) && self.layer.as_ref().is_none_or(|l| l == layer)
    }

    fn fits(&self, f: &Facts) -> bool {
        self.app_id.as_ref().is_none_or(|p| glob(p, f.app_id))
            && self.title.as_ref().is_none_or(|p| glob(p, f.title))
            && self.tag.is_none_or(|t| f.tags & (1 << t) != 0)
            && self.focused.is_none_or(|v| v == f.focused)
            && self.pinned.is_none_or(|v| v == f.pinned)
            && self.fullscreen.is_none_or(|v| v == f.fullscreen)
            && self.maximized.is_none_or(|v| v == f.maximized)
            && self.above.is_none_or(|v| v == f.above)
            && self.widget.is_none_or(|v| v == f.widget)
            && self.urgent.is_none_or(|v| v == f.urgent)
            && self.unused.is_none_or(|v| f.unused >= v)
    }
}

/// What happens once, when a matching window first appears.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Open {
    pub tags: Option<u32>,
    pub size: Option<(i32, i32)>,
    /// Canvas px; screen px for a window that also opens pinned.
    pub position: Option<(f64, f64)>,
    pub pinned: bool,
    pub fullscreen: bool,
    /// `maximized`, or `maximized false` to refuse the client's own wish.
    pub maximized: Option<bool>,
    /// What a restored maximized window goes back to; `position` and `size` are its maximized ones then.
    pub before: Option<crate::maximize::Maximized>,
    pub minimized: bool,
    /// Drawn over the other windows, whichever is used.
    pub above: bool,
    /// Part of the canvas rather than a window on it (widgets.rs).
    pub widget: bool,
    /// Keep it out of the tiling layouts (tiling.rs).
    pub float: bool,
    /// `focus false`: open without taking the keyboard.
    pub focus: Option<bool>,
    /// `swallow false`: do not take the place of the terminal it was started from (swallow.rs).
    pub swallow: Option<bool>,
    /// The window's own scale on the canvas.
    pub scale: Option<f64>,
    /// The monitor a pinned spot is on, and the one a fullscreen window covers (session restore).
    pub pin_mon: usize,
    pub fs_mon: usize,
    /// With whom it shared a frame (session restore).
    pub tab: Option<crate::tabs::SavedTab>,
}

impl Open {
    /// Later settings override earlier ones.
    fn merge(&mut self, o: &Open) {
        self.tags = o.tags.or(self.tags);
        self.size = o.size.or(self.size);
        self.position = o.position.or(self.position);
        self.pinned |= o.pinned;
        self.fullscreen |= o.fullscreen;
        self.maximized = o.maximized.or(self.maximized);
        self.minimized |= o.minimized;
        self.above |= o.above;
        self.widget |= o.widget;
        self.float |= o.float;
        self.focus = o.focus.or(self.focus);
        self.swallow = o.swallow.or(self.swallow);
        self.scale = o.scale.or(self.scale);
        self.pin_mon = o.pin_mon;
        self.fs_mon = o.fs_mon;
        self.tab = o.tab;
    }

    fn parse(n: &Node) -> Result<Open> {
        let mut o = Open::default();
        for s in &n.kids {
            let nums = || -> Result<Vec<f64>> {
                s.args.iter().map(|v| v.as_num().ok_or_else(|| anyhow!("`{}` needs numbers", s.name))).collect()
            };
            let flag = || -> Result<bool> {
                match s.args.first() {
                    None => Ok(true),
                    Some(Val::Bool(b)) => Ok(*b),
                    _ => bail!("`{}` takes nothing, true or false", s.name),
                }
            };
            match s.name.as_str() {
                "tag" => {
                    let mut mask = 0;
                    for t in nums()? {
                        if t.fract() != 0.0 || !(1.0..=TAGCOUNT as f64).contains(&t) {
                            bail!("tag must be 1 to {TAGCOUNT}");
                        }
                        mask |= 1 << (t as u32 - 1);
                    }
                    if mask == 0 {
                        bail!("tag needs at least one number");
                    }
                    o.tags = Some(mask);
                }
                "size" => {
                    let [w, h] = nums()?[..] else { bail!("size needs a width and a height") };
                    o.size = Some((range(w, 1.0, 1e5)? as i32, range(h, 1.0, 1e5)? as i32));
                }
                "position" => {
                    let [x, y] = nums()?[..] else { bail!("position needs x and y") };
                    o.position = Some((range(x, -EDGE, EDGE)?, range(y, -EDGE, EDGE)?));
                }
                "pinned" => o.pinned = flag()?,
                "fullscreen" => o.fullscreen = flag()?,
                "maximized" => o.maximized = Some(flag()?),
                "minimized" => o.minimized = flag()?,
                "above" => o.above = flag()?,
                "widget" => o.widget = flag()?,
                "float" => o.float = flag()?,
                "focus" => o.focus = Some(flag()?),
                "swallow" => o.swallow = Some(flag()?),
                "scale" => {
                    let [s] = nums()?[..] else { bail!("scale needs one number") };
                    o.scale = Some(range(s, 0.1, 4.0)?);
                }
                other => {
                    bail!("unknown open setting `{other}` (tag, size, position, pinned, fullscreen, maximized, minimized, above, widget, float, focus, swallow, scale)")
                }
            }
        }
        Ok(o)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    matches: Vec<Matcher>,
    excludes: Vec<Matcher>,
    pub open: Option<Open>,
    /// Decoration settings, checked when parsed, applied over the options for matching windows.
    deco: Vec<Node>,
}

impl Rule {
    /// After how many seconds without use something of this rule changes.
    pub fn waits(&self) -> Vec<f64> {
        self.matches.iter().chain(&self.excludes).filter_map(|m| m.unused).collect()
    }

    pub fn parse(n: &Node, vars: &HashMap<String, String>) -> Result<Rule> {
        let mut r = Rule { matches: vec![], excludes: vec![], open: None, deco: vec![] };
        let mut probe = Deco::default();
        for s in &n.kids {
            let at = || format!("`{}` (line {})", s.name, s.line);
            match s.name.as_str() {
                "match" => r.matches.push(Matcher::parse(s).with_context(at)?),
                "exclude" => r.excludes.push(Matcher::parse(s).with_context(at)?),
                "open" => r.open = Some(Open::parse(s).with_context(at)?),
                _ => {
                    if !probe.set(s, vars).with_context(at)? {
                        let known = crate::options::DECO.iter().map(|o| o.name).chain(["match", "exclude", "open"]);
                        bail!(
                            "{}: not a decoration setting (rules take match, exclude, open {{ }} and decoration options){}",
                            at(),
                            crate::completions::did_you_mean(&s.name, known)
                        );
                    }
                    r.deco.push(s.clone());
                }
            }
        }
        let all: Vec<&Matcher> = r.matches.iter().chain(&r.excludes).collect();
        if r.for_layers() {
            if !all.iter().all(|m| m.for_layers()) {
                bail!("a rule is for windows or for bars and menus (namespace, layer), not both");
            }
            if r.open.is_some() {
                bail!("open {{ }} is for windows");
            }
            if let Some(n) = r.deco.iter().find(|n| !LAYER_OPTIONS.contains(&n.name.as_str())) {
                bail!(
                    "`{}` (line {}) is for windows; bars and menus have: {}",
                    n.name,
                    n.line,
                    LAYER_OPTIONS.join(", ")
                );
            }
        } else if all.iter().any(|m| m.for_layers()) {
            bail!("a rule for bars and menus says which with `match namespace=\"...\"` or `match layer=\"...\"`");
        } else if let Some(n) = r.deco.iter().find(|n| n.name == "layer-ms") {
            bail!("`layer-ms` (line {}) is for bars and menus: `match namespace=\"...\"`", n.line);
        }
        Ok(r)
    }

    fn for_layers(&self) -> bool {
        self.matches.iter().any(Matcher::for_layers)
    }

    /// Whether it is about this layer surface.
    fn fits_layer(&self, namespace: &str, layer: &str) -> bool {
        self.for_layers()
            && self.matches.iter().any(|m| m.fits_layer(namespace, layer))
            && !self.excludes.iter().any(|m| m.fits_layer(namespace, layer))
    }

    /// No `match` line matches every window.
    pub fn fits(&self, f: &Facts) -> bool {
        if self.for_layers() {
            return false;
        }
        (self.matches.is_empty() || self.matches.iter().any(|m| m.fits(f))) && !self.excludes.iter().any(|m| m.fits(f))
    }
}

impl Rule {
    /// Whether it changes this option.
    pub fn sets(&self, option: &str) -> bool {
        self.deco.iter().any(|n| n.name == option)
    }
}

/// The decorations that were worked out, kept while a picture is put together: that asks for each several times, and
/// changes nothing they follow from.
#[derive(Default)]
pub struct DecoCache {
    known: Option<HashMap<u32, Rc<Deco>>>,
}

impl DecoCache {
    /// Start with nothing known; `end` it before anything changes.
    pub fn begin(&mut self) {
        self.known = Some(HashMap::new());
    }

    pub fn end(&mut self) {
        self.known = None;
    }

    pub fn get(&self, window: u32) -> Option<Rc<Deco>> {
        self.known.as_ref()?.get(&window).cloned()
    }

    pub fn put(&mut self, window: u32, deco: &Rc<Deco>) {
        if let Some(known) = &mut self.known {
            known.insert(window, deco.clone());
        }
    }
}

/// The decoration for a window: the options, then every fitting rule's settings in order.
pub fn resolve_deco(base: &Deco, rules: &[&Rule], f: &Facts, vars: &HashMap<String, String>) -> Deco {
    let mut d = base.clone();
    for r in rules.iter().filter(|r| !r.deco.is_empty() && r.fits(f)) {
        for n in &r.deco {
            // Checked at parse time; a failure here would only mean a var changed meaning.
            let _ = d.set(n, vars);
        }
    }
    d
}

/// The decoration of a layer surface: nothing of its own, but the style of the shadow, border and blur is that of the
/// windows, for the rules that want them.
pub fn resolve_layer(
    base: &Deco,
    rules: &[&Rule],
    namespace: &str,
    layer: &str,
    vars: &HashMap<String, String>,
) -> Deco {
    let mut d = Deco {
        border_width: 0,
        corner_radius: 0.0,
        shadow_size: 0.0,
        backdrop_color: [0.0; 4],
        opacity: 1.0,
        blur_radius: 0.0,
        // What it asks for itself reaches as far as that of the windows does.
        requested_blur_radius: if base.blur_radius > 0.0 { base.blur_radius } else { base.requested_blur_radius },
        hide_from_capture: false,
        border_spin_ms: 0.0,
        border_shader: String::new(),
        ..base.clone()
    };
    for r in rules.iter().filter(|r| r.fits_layer(namespace, layer)) {
        for n in &r.deco {
            let _ = d.set(n, vars);
        }
    }
    // It has no focus to look different for.
    d.inactive_opacity = d.opacity;
    d.inactive_dim = 0.0;
    d
}

/// What fitting rules say about a window that is opening.
pub fn resolve_open(rules: &[&Rule], f: &Facts) -> Open {
    let mut o = Open::default();
    for r in rules.iter().filter(|r| r.fits(f)) {
        if let Some(ro) = &r.open {
            o.merge(ro);
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kdl;

    fn facts<'a>(app_id: &'a str, title: &'a str) -> Facts<'a> {
        Facts {
            app_id,
            title,
            tags: 1,
            focused: false,
            pinned: false,
            fullscreen: false,
            maximized: false,
            above: false,
            widget: false,
            urgent: false,
            unused: 0.0,
        }
    }

    fn rule(src: &str) -> Result<Rule> {
        let n = kdl::parse(src).unwrap();
        Rule::parse(&n[0], &HashMap::new())
    }

    #[test]
    fn rules_for_bars_and_menus() {
        let vars = HashMap::new();
        let rule = |src: &str| Rule::parse(&kdl::parse(src).unwrap()[0], &vars);
        let bars = "rule {
            match namespace=\"way*\"
            match layer=\"overlay\"
            exclude namespace=\"waylock\"
            corner-radius 9
        }";
        let bars = rule(bars).unwrap();
        let windows = rule("rule { corner-radius 3; opacity 0.5; shadow-size 40 }").unwrap();
        let rules = [&windows, &bars];
        let base = Deco { border_width: 2, blur_radius: 20.0, ..Default::default() };
        let layer = |ns, l| resolve_layer(&base, &rules, ns, l, &vars);
        let bar = layer("waybar", "top");
        assert_eq!((bar.corner_radius, bar.border_width, bar.shadow_size, bar.opacity), (9.0, 0, 0.0, 1.0));
        assert_eq!((bar.blur_radius, bar.requested_blur_radius), (0.0, 20.0), "only where it asks for it");
        assert_eq!(layer("rofi", "overlay").corner_radius, 9.0);
        assert_eq!(layer("rofi", "top").corner_radius, 0.0);
        assert_eq!(layer("waylock", "overlay").corner_radius, 0.0);
        let f = facts("waybar", "");
        assert_eq!(resolve_deco(&base, &rules, &f, &vars).corner_radius, 3.0, "windows have their own");
        for bad in [
            "rule { match namespace=\"a\"; match app-id=\"b\" }",
            "rule { match namespace=\"a\" title=\"b\" }",
            "rule { exclude namespace=\"a\"; opacity 0.5 }",
            "rule { match layer=\"middle\" }",
            "rule { match namespace=\"a\"; focus-color \"#ffffff\" }",
            "rule { match namespace=\"a\"; open { pinned } }",
        ] {
            assert!(rule(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn globs() {
        assert!(glob("foot", "foot"));
        assert!(!glob("foot", "footclient"), "no wildcard means exact");
        assert!(glob("org.gnome.*", "org.gnome.Nautilus"));
        assert!(glob("*YouTube*", "Video - YouTube - Firefox"));
        assert!(glob("f??t", "foot"));
        assert!(!glob("f??t", "fot"));
        assert!(glob("*", ""));
        assert!(glob("a*b*c", "aXXbYYc"));
        assert!(!glob("a*b*c", "aXXbYY"));
        assert!(glob("*", "*starred*") && glob("?ñ*", "eñe"));
        // Every pattern and text of up to five characters, against the definition.
        fn slow(p: &[char], s: &[char]) -> bool {
            match (p, s) {
                ([], _) => s.is_empty(),
                (['*', p @ ..], _) => (0..=s.len()).any(|n| slow(p, &s[n..])),
                (_, []) => false,
                ([a, p @ ..], [b, s @ ..]) => (*a == '?' || a == b) && slow(p, s),
            }
        }
        let all = |of: &[char]| {
            let mut words = vec![String::new()];
            let mut from = 0;
            for _ in 0..5 {
                let longer: Vec<String> =
                    words[from..].iter().flat_map(|w| of.iter().map(move |c| format!("{w}{c}"))).collect();
                from = words.len();
                words.extend(longer);
            }
            words
        };
        for p in all(&['a', 'b', '*', '?']) {
            for s in all(&['a', 'b']) {
                let (pc, sc): (Vec<char>, Vec<char>) = (p.chars().collect(), s.chars().collect());
                assert_eq!(glob(&p, &s), slow(&pc, &sc), "{p} on {s}");
            }
        }
    }

    #[test]
    fn matches_are_alternatives_and_excludes_win() {
        let r = rule("rule { match app-id=\"org.gnome.*\"; match title=\"*YouTube*\"; exclude app-id=\"org.gnome.Nautilus\"; opacity 0.9 }").unwrap();
        assert!(r.fits(&facts("org.gnome.Calculator", "")));
        assert!(r.fits(&facts("firefox", "x - YouTube")));
        assert!(!r.fits(&facts("org.gnome.Nautilus", "")));
        assert!(!r.fits(&facts("foot", "")));
        // No match line: every window.
        assert!(rule("rule { opacity 0.5 }").unwrap().fits(&facts("anything", "")));
    }

    #[test]
    fn state_matchers_and_deco_resolution() {
        let r = rule("rule { match app-id=\"foot\" focused=false; inactive-dim 0.4; border-width 7 }").unwrap();
        let base = Deco::default();
        let mut f = facts("foot", "");
        let d = resolve_deco(&base, &[&r], &f, &HashMap::new());
        assert_eq!((d.inactive_dim, d.border_width), (0.4, 7));
        f.focused = true;
        assert_eq!(resolve_deco(&base, &[&r], &f, &HashMap::new()), base, "a state matcher follows the state");
        let r = rule("rule { match unused=600; exclude app-id=\"mpv\"; inactive-dim 0.3 }").unwrap();
        assert_eq!(r.waits(), [600.0]);
        let mut f = facts("foot", "");
        f.unused = 599.0;
        assert!(!r.fits(&f));
        f.unused = 600.0;
        assert!(r.fits(&f));
        assert!(rule("rule { match unused=true; opacity 0.5 }").is_err());
        assert!(rule("rule { match unused=0; opacity 0.5 }").is_err());
    }

    #[test]
    fn later_rules_override_and_open_merges() {
        let a = rule("rule { open { tag 2 3; size 800 600 } ; opacity 0.5 }").unwrap();
        let b = rule("rule { match app-id=\"mpv\"; open { pinned; focus false }; opacity 0.8 }").unwrap();
        let f = facts("mpv", "");
        assert_eq!(resolve_deco(&Deco::default(), &[&a, &b], &f, &HashMap::new()).opacity, 0.8);
        let o = resolve_open(&[&a, &b], &f);
        assert_eq!((o.tags, o.size, o.pinned, o.focus), (Some(0b110), Some((800, 600)), true, Some(false)));
    }

    #[test]
    fn bad_rules_are_rejected() {
        for bad in [
            "rule { match app-id=foot extra=1 }",
            "rule { match \"foot\" }",
            "rule { match tag=10 }",
            "rule { open { tag 0 } }",
            "rule { open { size 10 } }",
            "rule { open { teleport } }",
            "rule { opacity 3 }",
            "rule { sloppy-focus false }",
            "rule { frobnicate 1 }",
        ] {
            assert!(rule(bad).is_err(), "should reject: {bad}");
        }
    }
}
