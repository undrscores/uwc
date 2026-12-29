//! Keyboards, pointers and monitors: `input { }` and `monitor "NAME" { }`.

use anyhow::{anyhow, bail, Result};
use smithay::input::keyboard::xkb;

use super::{range, Config};
use crate::kdl::{Node, Val};

/// `input { keyboard { ... } }`. Empty strings mean "from XKB_DEFAULT_*".
#[derive(Debug, Clone, PartialEq)]
pub struct Keyboard {
    pub rules: String,
    pub model: String,
    pub layout: String,
    pub variant: String,
    pub options: Option<String>,
    pub repeat_rate: i32,
    pub repeat_delay: i32,
    /// Num Lock is on at the start.
    pub numlock: bool,
}

impl Default for Keyboard {
    fn default() -> Self {
        Keyboard {
            rules: String::new(),
            model: String::new(),
            layout: String::new(),
            variant: String::new(),
            options: None,
            repeat_rate: 25,
            repeat_delay: 600,
            numlock: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollMethod {
    None,
    TwoFinger,
    Edge,
    OnButtonDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickMethod {
    None,
    ButtonAreas,
    Clickfinger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccelProfile {
    Flat,
    Adaptive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendEvents {
    Enabled,
    Disabled,
    DisabledOnExternalMouse,
}

/// `input { touchpad { ... } }` / `mouse { ... }`: libinput settings; `None` keeps the device default.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pointer {
    pub tap: Option<bool>,
    pub tap_and_drag: Option<bool>,
    pub drag_lock: Option<bool>,
    pub natural_scroll: Option<bool>,
    pub disable_while_typing: Option<bool>,
    pub left_handed: Option<bool>,
    pub middle_emulation: Option<bool>,
    pub scroll_method: Option<ScrollMethod>,
    pub click_method: Option<ClickMethod>,
    pub accel_profile: Option<AccelProfile>,
    pub accel_speed: Option<f64>,
    /// true = left/right/middle for 1/2/3 fingers ("lrm"), false = "lmr".
    pub tap_button_map_lrm: Option<bool>,
    pub send_events: Option<SendEvents>,
    /// What apps get of the scrolling: 0.5 is half.
    pub scroll_factor: Option<f64>,
}

impl Pointer {
    /// These settings, and `base` for what they leave open.
    fn over(self, base: Pointer) -> Pointer {
        macro_rules! over {
            ($($field:ident)*) => { Pointer { $($field: self.$field.or(base.$field)),* } };
        }
        over!(tap tap_and_drag drag_lock natural_scroll disable_while_typing left_handed middle_emulation scroll_method
              click_method accel_profile accel_speed tap_button_map_lrm send_events scroll_factor)
    }
}

/// The settings of pointer devices: per kind, and for the ones with a name that fits, in file order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pointers {
    pub touchpad: Pointer,
    pub mouse: Pointer,
    pub devices: Vec<(String, Pointer)>,
    /// The monitor a device (a touchscreen, a drawing tablet) covers.
    pub outputs: Vec<(String, String)>,
}

impl Pointers {
    pub fn of(&self, name: &str, touchpad: bool) -> Pointer {
        let base = if touchpad { self.touchpad } else { self.mouse };
        let its = self.devices.iter().filter(|(pattern, _)| crate::rules::glob(pattern, name));
        its.fold(base, |all, (_, p)| p.over(all))
    }

    /// The monitor that device `name` covers, if its settings say so.
    pub fn output_of(&self, name: &str) -> Option<&str> {
        let its = self.outputs.iter().rev().find(|(pattern, _)| crate::rules::glob(pattern, name));
        its.map(|(_, output)| output.as_str())
    }
}

/// `monitor "NAME" { mode W H [HZ]; scale S; transform "90" }`.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorConfig {
    pub name: String,
    pub mode: Option<(i32, i32, Option<f64>)>,
    pub scale: Option<f64>,
    pub transform: Option<smithay::utils::Transform>,
    /// The top-left corner in the global input space, logical px (else to the right of the others).
    pub position: Option<(i32, i32)>,
    pub off: bool,
    /// The monitor whose picture it shows (mirror.rs).
    pub mirror: Option<String>,
    pub vrr: Vrr,
    /// HDR mode (hdr.rs), the light of white and the most there is, in cd/m².
    pub hdr: bool,
    pub hdr_white: Option<f64>,
    pub hdr_peak: Option<f64>,
    /// The file of its ICC profile (icc.rs).
    pub icc: Option<String>,
}

impl MonitorConfig {
    pub fn new(name: &str) -> MonitorConfig {
        MonitorConfig {
            name: name.into(),
            mode: None,
            scale: None,
            transform: None,
            position: None,
            off: false,
            mirror: None,
            vrr: Vrr::Off,
            hdr: false,
            hdr_white: None,
            hdr_peak: None,
            icc: None,
        }
    }
}

impl Config {
    /// The settings of a monitor, to change them while running.
    pub fn monitor_mut(&mut self, name: &str) -> &mut MonitorConfig {
        let i = self.monitors.iter().position(|c| c.name == name).unwrap_or_else(|| {
            self.monitors.push(MonitorConfig::new(name));
            self.monitors.len() - 1
        });
        &mut self.monitors[i]
    }
}

/// When a monitor uses a variable refresh rate (vrr.rs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Vrr {
    #[default]
    Off,
    On,
    /// While a fullscreen window is on it.
    Fullscreen,
}

impl Vrr {
    pub const WORDS: [(&'static str, Vrr); 3] = [("off", Vrr::Off), ("on", Vrr::On), ("fullscreen", Vrr::Fullscreen)];

    pub fn parse(word: &str) -> Option<Vrr> {
        Self::WORDS.iter().find(|(w, _)| *w == word).map(|(_, v)| *v)
    }

    pub fn word(self) -> &'static str {
        Self::WORDS.iter().find(|(_, v)| *v == self).map_or("", |(w, _)| w)
    }
}

pub(super) fn parse_keyboard(n: &Node, k: &mut Keyboard) -> Result<()> {
    for f in &n.kids {
        let s = || f.arg_str(0).map(str::to_string).ok_or_else(|| anyhow!("`{}` needs a string", f.name));
        let num = || f.args.first().and_then(Val::as_num).ok_or_else(|| anyhow!("`{}` needs a number", f.name));
        match f.name.as_str() {
            "xkb-rules" => k.rules = s()?,
            "xkb-model" => k.model = s()?,
            "xkb-layout" => k.layout = s()?,
            "xkb-variant" => k.variant = s()?,
            "xkb-options" => k.options = Some(s()?),
            "repeat-rate" => k.repeat_rate = range(num()?, 0.0, 1000.0)? as i32,
            "repeat-delay" => k.repeat_delay = range(num()?, 0.0, 10000.0)? as i32,
            "numlock" => k.numlock = flag(f)?,
            other => bail!("unknown keyboard setting `{other}`"),
        }
    }
    // A layout that does not compile rejects the whole config.
    let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let keymap = xkb::Keymap::new_from_names(
        &ctx,
        &k.rules,
        &k.model,
        &k.layout,
        &k.variant,
        k.options.clone(),
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    );
    if keymap.is_none() {
        bail!(
            "the keymap (layout `{}`, variant `{}`, options `{:?}`) does not compile",
            k.layout,
            k.variant,
            k.options
        );
    }
    Ok(())
}

/// A flag: `tap` alone means true, `tap false` sets it off.
fn flag(f: &Node) -> Result<bool> {
    match f.args.first() {
        None => Ok(true),
        Some(Val::Bool(b)) => Ok(*b),
        _ => bail!("`{}` takes nothing, true or false", f.name),
    }
}

/// `device "NAME" { ... }`: the settings of a pointer section, for the devices with that name.
pub(super) fn parse_device(n: &Node, all: &mut Pointers) -> Result<()> {
    let name = n.arg_str(0).ok_or_else(|| anyhow!("a device needs its name (`uwc msg inputs` lists them)"))?;
    let (output, rest): (Vec<Node>, Vec<Node>) = n.kids.iter().cloned().partition(|k| k.name == "output");
    let mut p = Pointer::default();
    parse_pointer(&Node { kids: rest, ..n.clone() }, &mut p)?;
    all.devices.push((name.to_string(), p));
    if let Some(o) = output.last() {
        let monitor = o.arg_str(0).ok_or_else(|| anyhow!("`output` needs the name of a monitor"))?;
        all.outputs.push((name.to_string(), monitor.to_string()));
    }
    Ok(())
}

pub(super) fn parse_pointer(n: &Node, p: &mut Pointer) -> Result<()> {
    for f in &n.kids {
        let s = || f.arg_str(0).ok_or_else(|| anyhow!("`{}` needs a string", f.name));
        match f.name.as_str() {
            "tap" => p.tap = Some(flag(f)?),
            "tap-and-drag" => p.tap_and_drag = Some(flag(f)?),
            "drag-lock" => p.drag_lock = Some(flag(f)?),
            "natural-scroll" => p.natural_scroll = Some(flag(f)?),
            "disable-while-typing" => p.disable_while_typing = Some(flag(f)?),
            "left-handed" => p.left_handed = Some(flag(f)?),
            "middle-emulation" => p.middle_emulation = Some(flag(f)?),
            "scroll-method" => {
                p.scroll_method = Some(match s()? {
                    "none" => ScrollMethod::None,
                    "two-finger" => ScrollMethod::TwoFinger,
                    "edge" => ScrollMethod::Edge,
                    "on-button-down" => ScrollMethod::OnButtonDown,
                    o => bail!("unknown scroll-method `{o}` (none, two-finger, edge, on-button-down)"),
                });
            }
            "click-method" => {
                p.click_method = Some(match s()? {
                    "none" => ClickMethod::None,
                    "button-areas" => ClickMethod::ButtonAreas,
                    "clickfinger" => ClickMethod::Clickfinger,
                    o => bail!("unknown click-method `{o}` (none, button-areas, clickfinger)"),
                });
            }
            "accel-profile" => {
                p.accel_profile = Some(match s()? {
                    "flat" => AccelProfile::Flat,
                    "adaptive" => AccelProfile::Adaptive,
                    o => bail!("unknown accel-profile `{o}` (flat, adaptive)"),
                });
            }
            "accel-speed" => {
                let v = f.args.first().and_then(Val::as_num).ok_or_else(|| anyhow!("accel-speed needs a number"))?;
                p.accel_speed = Some(range(v, -1.0, 1.0)?);
            }
            "scroll-factor" => {
                let v = f.args.first().and_then(Val::as_num).ok_or_else(|| anyhow!("scroll-factor needs a number"))?;
                p.scroll_factor = Some(range(v, 0.01, 100.0)?);
            }
            "tap-button-map" => {
                p.tap_button_map_lrm = Some(match s()? {
                    "lrm" => true,
                    "lmr" => false,
                    o => bail!("unknown tap-button-map `{o}` (lrm, lmr)"),
                });
            }
            "send-events" => {
                p.send_events = Some(match s()? {
                    "enabled" => SendEvents::Enabled,
                    "disabled" => SendEvents::Disabled,
                    "disabled-on-external-mouse" => SendEvents::DisabledOnExternalMouse,
                    o => bail!("unknown send-events `{o}` (enabled, disabled, disabled-on-external-mouse)"),
                });
            }
            other => bail!("unknown pointer setting `{other}`"),
        }
    }
    Ok(())
}

pub(super) fn parse_monitor(n: &Node) -> Result<MonitorConfig> {
    use smithay::utils::Transform;
    let name = n.arg_str(0).ok_or_else(|| anyhow!("monitor needs an output name, e.g. monitor \"eDP-1\""))?;
    let mut m = MonitorConfig::new(name);
    for f in &n.kids {
        let num = |i: usize| f.args.get(i).and_then(Val::as_num);
        match f.name.as_str() {
            "mode" => {
                let (w, h) = (num(0), num(1));
                let (Some(w), Some(h)) = (w, h) else { bail!("mode needs a width and a height") };
                let hz = match num(2) {
                    Some(hz) => Some(range(hz, 1.0, 1000.0)?),
                    None => None,
                };
                m.mode = Some((range(w, 1.0, 16384.0)? as i32, range(h, 1.0, 16384.0)? as i32, hz));
            }
            "scale" => m.scale = Some(range(num(0).ok_or_else(|| anyhow!("scale needs a number"))?, 0.25, 10.0)?),
            "transform" => {
                m.transform = Some(match f.arg_str(0).unwrap_or("") {
                    "normal" => Transform::Normal,
                    "90" => Transform::_90,
                    "180" => Transform::_180,
                    "270" => Transform::_270,
                    "flipped" => Transform::Flipped,
                    "flipped-90" => Transform::Flipped90,
                    "flipped-180" => Transform::Flipped180,
                    "flipped-270" => Transform::Flipped270,
                    o => bail!("unknown transform `{o}`"),
                });
            }
            "off" => m.off = flag(f)?,
            "mirror" => {
                let of = f.arg_str(0).ok_or_else(|| anyhow!("mirror needs an output name, e.g. mirror \"eDP-1\""))?;
                m.mirror = Some(of.into());
            }
            "position" => {
                let (Some(x), Some(y)) = (num(0), num(1)) else { bail!("position needs an x and a y") };
                let far = crate::monitors::FAR as f64;
                m.position = Some((range(x, -far, far)? as i32, range(y, -far, far)? as i32));
            }
            "icc" => {
                let file = f.arg_str(0).ok_or_else(|| anyhow!("icc needs a file, e.g. icc \"~/monitor.icc\""))?;
                m.icc = Some(file.into()).filter(|f: &String| !f.is_empty());
            }
            "vrr" => {
                let word = f.arg_str(0).unwrap_or("");
                m.vrr = Vrr::parse(word).ok_or_else(|| anyhow!("unknown vrr `{word}` (off, on, fullscreen)"))?;
            }
            "hdr" => m.hdr = flag(f)?,
            "hdr-white" | "hdr-peak" => {
                let light = num(0).ok_or_else(|| anyhow!("{} needs an amount of light in cd/m²", f.name))?;
                let light = Some(range(light, 40.0, 10000.0)?);
                *(if f.name == "hdr-white" { &mut m.hdr_white } else { &mut m.hdr_peak }) = light;
            }
            // uwm settings for its built-in wallpaper; accepted so uwm configs load.
            "wallpaper" | "wallpaper-fit" => {}
            other => bail!("unknown monitor setting `{other}`"),
        }
    }
    Ok(m)
}
