//! Every option, once. A table line names the option, the field it sets and (for numbers) its range;
//! parsing, range checks, `set` and `get` all come from that line, so an option cannot be half-wired.
//! `config.def.kdl` stays the hand-written documentation; a test checks every option is in it.
//!
//! Two tables: `DECO` (window decoration, also settable by window rules) and `GLOBAL` (the rest).

use std::collections::HashMap;

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};

use crate::{
    activation::FocusOn,
    backdrop::Grid,
    capture::Dmabufs,
    config::{parse_color, range, Color, Config, Gradient, ModKey},
    kdl::{Node, Val},
    marks::Which,
    picture::Mode,
    placement::Placement,
    rules::{parse_gradient, Deco},
    switcher::Offer,
    tearing::Tearing,
};

pub type Vars = HashMap<String, String>;

/// A type an option can have: how to read it from a config line and report it as JSON.
pub trait OptValue: Sized {
    /// What it is, for programs that offer to change it (`describe`), and the words it can be.
    const KIND: &'static str;
    const WORDS: &'static [&'static str] = &[];
    fn parse(n: &Node, vars: &Vars, range: Option<(f64, f64)>) -> Result<Self>;
    fn json(&self) -> Value;
}

fn first(n: &Node) -> Result<&Val> {
    n.args.first().ok_or_else(|| anyhow!("missing value"))
}

fn number(n: &Node, r: Option<(f64, f64)>) -> Result<f64> {
    let v = first(n)?.as_num().ok_or_else(|| anyhow!("expected a number"))?;
    match r {
        Some((lo, hi)) => range(v, lo, hi),
        None if v.is_finite() => Ok(v),
        None => bail!("expected a finite number"),
    }
}

impl OptValue for bool {
    const KIND: &'static str = "flag";
    fn parse(n: &Node, _: &Vars, _: Option<(f64, f64)>) -> Result<Self> {
        first(n)?.as_bool().ok_or_else(|| anyhow!("expected true or false"))
    }
    fn json(&self) -> Value {
        json!(self)
    }
}

impl OptValue for f64 {
    const KIND: &'static str = "number";
    fn parse(n: &Node, _: &Vars, r: Option<(f64, f64)>) -> Result<Self> {
        number(n, r)
    }
    fn json(&self) -> Value {
        json!(self)
    }
}

impl OptValue for i32 {
    const KIND: &'static str = "whole";
    fn parse(n: &Node, _: &Vars, r: Option<(f64, f64)>) -> Result<Self> {
        Ok(number(n, r)?.round() as i32)
    }
    fn json(&self) -> Value {
        json!(self)
    }
}

impl OptValue for u32 {
    const KIND: &'static str = "whole";
    fn parse(n: &Node, _: &Vars, r: Option<(f64, f64)>) -> Result<Self> {
        Ok(number(n, r)?.round().max(0.0) as u32)
    }
    fn json(&self) -> Value {
        json!(self)
    }
}

/// An optional size: negative means "not set" (e.g. focus-shadow-size -1 = the same as shadow-size).
impl OptValue for Option<f64> {
    const KIND: &'static str = "number";
    fn parse(n: &Node, _: &Vars, r: Option<(f64, f64)>) -> Result<Self> {
        let v = number(n, None)?;
        if v < 0.0 {
            return Ok(None);
        }
        Ok(Some(match r {
            Some((lo, hi)) => range(v, lo.max(0.0), hi)?,
            None => v,
        }))
    }
    fn json(&self) -> Value {
        json!(self.unwrap_or(-1.0))
    }
}

impl OptValue for Color {
    const KIND: &'static str = "color";
    fn parse(n: &Node, vars: &Vars, _: Option<(f64, f64)>) -> Result<Self> {
        match first(n)? {
            Val::Str(s) => parse_color(s, vars),
            _ => bail!("expected a color string like \"#rrggbb\""),
        }
    }
    fn json(&self) -> Value {
        let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        json!(format!("#{:02x}{:02x}{:02x}{:02x}", b(self[0]), b(self[1]), b(self[2]), b(self[3])))
    }
}

/// A color that can be left out: "".
impl OptValue for Option<Color> {
    const KIND: &'static str = "color";
    fn parse(n: &Node, vars: &Vars, r: Option<(f64, f64)>) -> Result<Self> {
        if first(n)?.as_str() == Some("") {
            return Ok(None);
        }
        Color::parse(n, vars, r).map(Some)
    }
    fn json(&self) -> Value {
        self.as_ref().map_or(json!(""), OptValue::json)
    }
}

impl OptValue for Option<Gradient> {
    const KIND: &'static str = "gradient";
    fn parse(n: &Node, vars: &Vars, _: Option<(f64, f64)>) -> Result<Self> {
        parse_gradient(n, vars)
    }
    fn json(&self) -> Value {
        match self {
            Some(g) => json!({"angle": g.angle, "colors": g.colors.iter().map(OptValue::json).collect::<Vec<_>>()}),
            None => Value::Null,
        }
    }
}

impl OptValue for String {
    const KIND: &'static str = "text";
    fn parse(n: &Node, _: &Vars, _: Option<(f64, f64)>) -> Result<Self> {
        first(n)?.as_str().map(str::to_string).ok_or_else(|| anyhow!("expected a string"))
    }
    fn json(&self) -> Value {
        json!(self)
    }
}

/// An option that is one of a few words.
macro_rules! words {
    ($type:ty: $($word:literal => $value:path),+) => {
        impl OptValue for $type {
            const KIND: &'static str = "words";
            const WORDS: &'static [&'static str] = &[$($word),+];
            fn parse(n: &Node, _: &Vars, _: Option<(f64, f64)>) -> Result<Self> {
                match first(n)?.as_str() {
                    $(Some($word) => Ok($value),)+
                    _ => bail!("expected one of {}", [$(concat!("\"", $word, "\"")),+].join(", ")),
                }
            }
            fn json(&self) -> Value {
                match self {
                    $($value => json!($word),)+
                }
            }
        }
    };
}

words!(Which: "all" => Which::All, "urgent" => Which::Urgent, "off" => Which::Off);
words!(FocusOn: "input" => FocusOn::Input, "always" => FocusOn::Always, "never" => FocusOn::Never);
words!(Offer: "all" => Offer::All, "tag" => Offer::Tag);
words!(Tearing: "off" => Tearing::Off, "asked" => Tearing::Asked, "on" => Tearing::On);
words!(Grid: "none" => Grid::None, "dots" => Grid::Dots, "crosses" => Grid::Crosses, "lines" => Grid::Lines);
words!(Mode: "tile" => Mode::Tile, "once" => Mode::Once, "fill" => Mode::Fill);
words!(Placement: "free" => Placement::Free, "center" => Placement::Center);

impl OptValue for Dmabufs {
    const KIND: &'static str = "words";
    const WORDS: &'static [&'static str] = &["auto", "true", "false"];
    fn parse(n: &Node, _: &Vars, _: Option<(f64, f64)>) -> Result<Self> {
        let v = first(n)?;
        match (v.as_bool(), v.as_str()) {
            (Some(true), _) => Ok(Dmabufs::All),
            (Some(false), _) => Ok(Dmabufs::Off),
            (_, Some("auto")) => Ok(Dmabufs::Auto),
            _ => bail!("expected true, false or \"auto\""),
        }
    }
    fn json(&self) -> Value {
        match self {
            Dmabufs::Auto => json!("auto"),
            all => json!(*all == Dmabufs::All),
        }
    }
}

impl OptValue for ModKey {
    const KIND: &'static str = "words";
    const WORDS: &'static [&'static str] = &["Super", "Alt", "Ctrl", "Shift"];
    fn parse(n: &Node, _: &Vars, _: Option<(f64, f64)>) -> Result<Self> {
        Ok(match first(n)?.as_str().unwrap_or("") {
            "Super" | "Logo" => ModKey::Super,
            "Alt" => ModKey::Alt,
            "Ctrl" | "Control" => ModKey::Ctrl,
            "Shift" => ModKey::Shift,
            s => bail!("unknown mod-key `{s}` (Super, Alt, Ctrl or Shift)"),
        })
    }
    fn json(&self) -> Value {
        json!(format!("{self:?}"))
    }
}

/// One option of a `T` (a `Deco` or the `Config`).
pub struct Opt<T: 'static> {
    pub name: &'static str,
    pub set: fn(&mut T, &Node, &Vars) -> Result<()>,
    pub get: fn(&T) -> Value,
    pub kind: &'static str,
    pub words: &'static [&'static str],
    pub range: Option<(f64, f64)>,
}

/// The type of a field, from a function that finds it.
const fn kind<C, F: OptValue>(_: fn(&C) -> &F) -> (&'static str, &'static [&'static str]) {
    (F::KIND, F::WORDS)
}

macro_rules! option_table {
    ($ty:ty; $( $name:literal => $field:ident $( ($lo:expr, $hi:expr) )? ),* $(,)?) => {
        &[ $( Opt::<$ty> {
            name: $name,
            set: |t: &mut $ty, n: &Node, vars: &Vars| {
                t.$field = OptValue::parse(n, vars, option_table!(@range $( ($lo, $hi) )?))?;
                Ok(())
            },
            get: |t: &$ty| OptValue::json(&t.$field),
            kind: kind(|t: &$ty| &t.$field).0,
            words: kind(|t: &$ty| &t.$field).1,
            range: option_table!(@range $( ($lo, $hi) )?),
        } ),* ]
    };
    (@range) => { None };
    (@range ($lo:expr, $hi:expr)) => { Some(($lo as f64, $hi as f64)) };
}

/// Window decoration: options, and what window rules can set per window.
pub static DECO: &[Opt<Deco>] = option_table!(Deco;
    "border-width" => border_width (0, 64),
    "border-color" => border_color,
    "focus-color" => focus_color,
    "urgent-color" => urgent_color,
    "border-gradient" => border_gradient,
    "focus-gradient" => focus_gradient,
    "urgent-gradient" => urgent_gradient,
    "border-spin-ms" => border_spin_ms (-1e7, 1e7),
    "corner-radius" => corner_radius (0, 500),
    "shadow-size" => shadow_size (0, 500),
    "shadow-offset-x" => shadow_offset_x (-1000, 1000),
    "shadow-offset-y" => shadow_offset_y (-1000, 1000),
    "shadow-color" => shadow_color,
    "shadow-spread" => shadow_spread (-500, 500),
    "focus-shadow-color" => focus_shadow_color,
    "focus-shadow-size" => focus_shadow_size (0, 500),
    "backdrop-color" => backdrop_color,
    "opacity" => opacity (0, 1),
    "inactive-opacity" => inactive_opacity (0, 1),
    "inactive-dim" => inactive_dim (0, 1),
    "blur-radius" => blur_radius (0, 128),
    "requested-blur-radius" => requested_blur_radius (0, 128),
    "menu-opacity" => menu_opacity (0, 1),
    "menu-blur-radius" => menu_blur_radius (0, 128),
    "menu-corner-radius" => menu_corner_radius (0, 500),
    "blur-brightness" => blur_brightness (0, 2),
    "blur-saturation" => blur_saturation (0, 2),
    "blur-noise" => blur_noise (0, 1),
    "border-shader" => border_shader,
    "inhibit-idle" => inhibit_idle,
    "hide-from-capture" => hide_from_capture,
    "client-pinch" => client_pinch,
    "tearing" => tearing,
    "swallow" => swallow,
    "windowed-fullscreen" => windowed_fullscreen,
    "tab-height" => tab_height (0, 200),
    "tab-color" => tab_color,
    "layer-ms" => layer_ms (0, 5000),
);

/// Everything else in the `options` block.
pub static GLOBAL: &[Opt<Config>] = option_table!(Config;
    "mod-key" => mod_key,
    "sloppy-focus" => sloppy_focus,
    "focus-in-view" => focus_in_view,
    "focus-on-activation" => focus_on_activation,
    "wake-on-input" => wake_on_input,
    "warp-cursor" => warp_cursor,
    "root-color" => root_color,
    "fullscreen-bg" => fullscreen_bg,
    "pan-step" => pan_step (1, 10000),
    "view-ms" => view_ms (0, 5000),
    "view-history-ms" => view_history_ms (0, 60000),
    "pan-momentum-ms" => pan_momentum_ms (0, 10000),
    "swipe-gain" => swipe_gain (0.1, 10),
    "swipe-threshold" => swipe_threshold (0, 1000),
    "edge-pan-size" => edge_pan_size (0, 500),
    "hint-keys" => hint_keys,
    "switcher-windows" => switcher_windows,
    "switcher-delay-ms" => switcher_delay_ms (0, 5000),
    "switcher-preview-size" => switcher_preview_size (40, 1000),
    "per-window-layout" => per_window_layout,
    "hot-zone-size" => hot_zone_size (0, 50),
    "hot-zone-delay-ms" => hot_zone_delay_ms (0, 5000),
    "snap-distance" => snap_distance (0, 200),
    "snap-grid" => snap_grid (0, 2000),
    "snap-color" => snap_color,
    "maximize-gap" => maximize_gap (0, 500),
    "tile-gap" => tile_gap (0, 500),
    "tile-inner-gap" => tile_inner_gap (0, 500),
    "tile-ratio" => tile_ratio (0.1, 0.9),
    "tile-masters" => tile_masters (1, 16),
    "tile-row-width" => tile_row_width (0.1, 1),
    "hint-scale" => hint_scale (1, 12),
    "title-below-zoom" => title_below_zoom (0, 100),
    "title-scale" => title_scale (1, 12),
    "offscreen-marks" => offscreen_marks,
    "offscreen-mark-size" => offscreen_mark_size (1, 100),
    "offscreen-mark-color" => offscreen_mark_color,
    "zone-below-zoom" => zone_below_zoom (0, 100),
    "zone-color" => zone_color,
    "fit-margin" => fit_margin (0, 1000),
    "fit-zoom-max" => fit_zoom_max (0.05, 8),
    "message-scale" => message_scale (1, 12),
    "show-config-errors" => show_config_errors,
    "show-key-mode" => show_key_mode,
    "edge-pan-speed" => edge_pan_speed (0, 10000),
    "open-ms" => open_ms (0, 5000),
    "open-scale" => open_scale (0.1, 1),
    "move-ms" => move_ms (0, 5000),
    "bounce" => bounce (0, 1),
    "tag-ms" => tag_ms (0, 5000),
    "close-ms" => close_ms (0, 5000),
    "focus-ms" => focus_ms (0, 5000),
    "move-step" => move_step (1, 10000),
    "group-gap" => group_gap (0, 10000),
    "zoom" => zoom,
    "zoom-scroll" => zoom_scroll (1.01, 3),
    "zoom-settle-ms" => zoom_settle_ms (0, 10000),
    "zoom-snap" => zoom_snap (0, 0.5),
    "zoom-render-scale-min" => zoom_render_scale_min (0.1, 1),
    "zoom-render-scale-max" => zoom_render_scale_max (1, 8),
    "new-window-placement" => new_window_placement,
    "new-window-gap" => new_window_gap (0, 500),
    "new-window-offset" => new_window_offset (0, 500),
    "cursor-theme" => cursor_theme,
    "cursor-size" => cursor_size (8, 256),
    "cursor-hide-typing" => cursor_hide_typing,
    "cursor-hide-ms" => cursor_hide_ms (0, 3600000),
    "hardware-cursor" => hardware_cursor,
    "direct-scanout" => direct_scanout,
    "render-device" => render_device,
    "explicit-sync" => explicit_sync,
    "capture-dmabuf" => capture_dmabuf,
    "background-shader" => background_shader,
    "background-image" => background_image,
    "background-image-mode" => background_image_mode,
    "background-image-scale" => background_image_scale (0.01, 100),
    "background-image-parallax" => background_image_parallax (0, 2),
    "background-grid" => background_grid,
    "background-grid-size" => background_grid_size (4, 10000),
    "background-grid-color" => background_grid_color,
    "session-restore" => session_restore,
    "xwayland" => xwayland,
);

/// Set option `n` from `table` on `t`. `Ok(false)`: the table has no such option.
pub fn set<T>(table: &[Opt<T>], t: &mut T, n: &Node, vars: &Vars) -> Result<bool> {
    match table.iter().find(|o| o.name == n.name) {
        Some(o) => (o.set)(t, n, vars).map(|_| true),
        None => Ok(false),
    }
}

/// Every option of `table` as `{name: value}`, the way IPC `get` reports them.
pub fn json<T>(table: &[Opt<T>], t: &T) -> Map<String, Value> {
    table.iter().map(|o| (o.name.to_string(), (o.get)(t))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_across_tables() {
        let mut names: Vec<&str> = DECO.iter().map(|o| o.name).chain(GLOBAL.iter().map(|o| o.name)).collect();
        let n = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), n);
    }

    #[test]
    fn every_option_is_documented_in_config_def_kdl() {
        let doc = crate::config::DEFAULT_CONFIG;
        let documented = |name: &str| {
            doc.lines().any(|l| {
                let l = l.trim_start().trim_start_matches("//").trim_start();
                l.split_whitespace().next() == Some(name)
            })
        };
        for o in DECO.iter().map(|o| o.name).chain(GLOBAL.iter().map(|o| o.name)) {
            assert!(documented(o), "option `{o}` is not documented in config.def.kdl");
        }
    }

    #[test]
    fn every_option_round_trips_through_get_and_set() {
        // What `get` reports can be fed back to `set` and gives the same value (what a shell or a
        // theme switcher relies on).
        let c = Config::default();
        for o in GLOBAL {
            let v = (o.get)(&c);
            let mut c2 = Config::default();
            let line = format!("{} {}", o.name, kdl_value(&v));
            let n = crate::kdl::parse(&line).unwrap().remove(0);
            (o.set)(&mut c2, &n, &Vars::new()).unwrap_or_else(|e| panic!("{line}: {e}"));
            assert_eq!((o.get)(&c2), v, "{line}");
        }
        let d = Deco {
            focus_gradient: Some(Gradient { colors: vec![[1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]], angle: 30.0 }),
            ..Default::default()
        };
        for o in DECO {
            let v = (o.get)(&d);
            let mut d2 = Deco::default();
            let line = format!("{} {}", o.name, kdl_value(&v));
            let n = crate::kdl::parse(&line).unwrap().remove(0);
            (o.set)(&mut d2, &n, &Vars::new()).unwrap_or_else(|e| panic!("{line}: {e}"));
            assert_eq!((o.get)(&d2), v, "{line}");
        }
    }

    /// A JSON value as the KDL arguments `set` takes.
    fn kdl_value(v: &Value) -> String {
        match v {
            Value::Null => String::new(),
            Value::String(s) => format!("{s:?}"),
            Value::Object(o) => {
                let colors: Vec<String> = o["colors"].as_array().unwrap().iter().map(|c| format!("{c}")).collect();
                format!("{} angle={}", colors.join(" "), o["angle"])
            }
            other => other.to_string(),
        }
    }
}
