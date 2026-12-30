//! Zones: named places on a tag's canvas (`zone "mail" { ... }`, `zone-save`, `zone-goto`). Going to one fits it to the
//! screen. Zoomed out they show with their outline and name (`zone-below-zoom`).
//!
//! The ones of the config stay as they are there; the ones saved while running are kept with the session, and one with
//! the same name goes over the config's.

use std::collections::HashMap;

use anyhow::{anyhow, bail, Result};
use smithay::{
    backend::renderer::{
        element::{
            memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
            solid::SolidColorRenderElement,
            Id, Kind,
        },
        gles::GlesRenderer,
        utils::CommitCounter,
    },
    utils::{Physical, Rectangle},
};

use crate::{
    canvas::{lowest_tag, TAGCOUNT},
    config::Color,
    kdl::{Node, Val},
    render::UwcElement,
    state::Uwc,
    text::{self, Style},
};

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Zone {
    pub name: String,
    /// 1 to 9.
    pub tag: usize,
    /// Canvas px.
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// More than this are not kept.
const MOST: usize = 200;

impl Zone {
    /// One made by a script or by hand: its numbers are checked, whoever made them up.
    pub fn new(name: &str, tag: usize, (x, y): (f64, f64), (width, height): (f64, f64)) -> Result<Zone> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 60 || name.chars().any(char::is_control) {
            bail!("a zone needs a name, of at most 60 letters");
        }
        if !(1..=TAGCOUNT).contains(&tag) {
            bail!("tag must be 1 to {TAGCOUNT}");
        }
        if !(x.is_finite() && y.is_finite() && x.abs() <= 1e9 && y.abs() <= 1e9) {
            bail!("a zone's position is out of range");
        }
        if !((1.0..=1e6).contains(&width) && (1.0..=1e6).contains(&height)) {
            bail!("a zone is 1 to 1000000 canvas px wide and high");
        }
        Ok(Zone { name: name.to_string(), tag, x, y, width, height })
    }

    /// `zone "mail" { tag 2; position 0 0; size 1920 1080 }`
    pub fn parse(n: &Node) -> Result<Zone> {
        let name =
            n.args.first().and_then(Val::as_str).ok_or_else(|| anyhow!("needs a name: zone \"mail\" {{ ... }}"))?;
        let (mut tag, mut position, mut size) = (1.0, (0.0, 0.0), None);
        for k in &n.kids {
            let num = |i: usize| {
                let v = k.args.get(i).and_then(Val::as_num);
                v.ok_or_else(|| {
                    anyhow!(
                        "`{}` needs {} (line {})",
                        k.name,
                        if k.name == "tag" { "a number" } else { "two numbers" },
                        k.line
                    )
                })
            };
            match k.name.as_str() {
                "tag" => tag = num(0)?,
                "position" => position = (num(0)?, num(1)?),
                "size" => size = Some((num(0)?, num(1)?)),
                other => bail!("unknown zone option `{other}` (line {}); known: tag, position, size", k.line),
            }
        }
        let size = size.ok_or_else(|| anyhow!("needs a size: size 1920 1080"))?;
        if tag.fract() != 0.0 || tag < 1.0 {
            bail!("tag must be 1 to {TAGCOUNT}");
        }
        Zone::new(name, tag as usize, position, size)
    }
}

/// How a zone was drawn last on a monitor.
struct Drawn {
    lines: [Id; 4],
    color: Color,
    commit: CommitCounter,
    /// With the size and color of its letters.
    name: Option<(i32, Color, MemoryRenderBuffer)>,
}

#[derive(Default)]
pub struct Zones {
    /// Saved while running.
    saved: Vec<Zone>,
    drawn: HashMap<(usize, String), Drawn>,
}

impl Uwc {
    /// All of them, by name; `true`: saved while running.
    pub fn zones(&self) -> Vec<(Zone, bool)> {
        let saved = &self.zones.saved;
        let config = self.config.zones.iter().filter(|z| !saved.iter().any(|s| s.name == z.name));
        let mut all: Vec<_> =
            config.map(|z| (z.clone(), false)).chain(saved.iter().map(|z| (z.clone(), true))).collect();
        all.sort_by(|a, b| a.0.name.cmp(&b.0.name));
        all
    }

    pub fn zones_saved(&self) -> &[Zone] {
        &self.zones.saved
    }

    /// Those of the last session, whose file may say anything.
    pub fn zones_load(&mut self, zones: Vec<Zone>) {
        let good = |z: Zone| Zone::new(&z.name, z.tag, (z.x, z.y), (z.width, z.height)).ok();
        self.zones.saved = zones.into_iter().take(MOST).filter_map(good).collect();
    }

    pub fn zone_set(&mut self, zone: Zone) -> Result<(), String> {
        self.zones.saved.retain(|z| z.name != zone.name);
        if self.zones.saved.len() >= MOST {
            return Err(format!("there are {MOST} zones already"));
        }
        self.zones.saved.push(zone);
        self.damage();
        Ok(())
    }

    /// What the screen shows now, between the bars, is the zone called `name`.
    pub fn zone_save(&mut self, name: &str) -> Result<(), String> {
        let (x, y, w, h) = self.work_area();
        let v = self.target_viewport_of(self.cur);
        let at = v.screen_to_canvas((x, y));
        let zone = Zone::new(name, lowest_tag(self.tagset) + 1, at, (w / v.zoom, h / v.zoom));
        self.zone_set(zone.map_err(|e| e.to_string())?)
    }

    pub fn zone_remove(&mut self, name: &str) -> Result<(), String> {
        let before = self.zones.saved.len();
        self.zones.saved.retain(|z| z.name != name);
        if self.zones.saved.len() == before {
            return Err(match self.config.zones.iter().any(|z| z.name == name) {
                true => format!("zone `{name}` is in the config file: remove it there"),
                false => format!("no zone `{name}`"),
            });
        }
        self.damage();
        Ok(())
    }

    /// To its tag, and as large as it fits between the bars.
    pub fn zone_goto(&mut self, name: &str) -> Result<(), String> {
        let zones = self.zones();
        let Some((z, _)) = zones.iter().find(|(z, _)| z.name == name) else {
            let names = zones.iter().map(|(z, _)| z.name.as_str());
            return Err(format!("no zone `{name}`{}", crate::completions::did_you_mean(name, names)));
        };
        let tag = 1 << (z.tag - 1);
        if self.tagset != tag {
            self.set_tagset(tag);
        }
        self.with_viewport_eased(|v, area| v.fit((z.x, z.y, z.width, z.height), area, 0.0));
        Ok(())
    }

    /// The outlines and names of the zones in view on monitor `m`.
    pub fn zone_elements(&mut self, renderer: &mut GlesRenderer, m: usize, scale: f64) -> Vec<UwcElement> {
        let vp = self.viewport_of(m);
        let shown = crate::titles::shown(vp.zoom, self.config.zone_below_zoom);
        let mut color = self.config.zone_color;
        color[3] *= (shown * 32.0).round() as f32 / 32.0;
        let mut known = std::mem::take(&mut self.zones.drawn);
        let mut used = Vec::new();
        let mut out = Vec::new();
        let zones = if color[3] > 0.0 { self.zones() } else { Vec::new() };
        let (w, h) = self.screen_size_of(m);
        let screen = Rectangle::<f64, Physical>::from_size((w * scale, h * scale).into());
        let px = (scale.round() as i32).max(1);
        for (z, _) in zones.iter().filter(|(z, _)| self.tagset & (1 << (z.tag - 1)) != 0) {
            let (x, y) = vp.canvas_to_screen((z.x, z.y));
            let k = vp.zoom * scale;
            let r = Rectangle::<f64, Physical>::new((x * scale, y * scale).into(), (z.width * k, z.height * k).into());
            if !r.overlaps(screen) {
                continue;
            }
            let key = (m, z.name.clone());
            let d = known.entry(key.clone()).or_insert_with(|| Drawn {
                lines: std::array::from_fn(|_| Id::new()),
                color,
                commit: CommitCounter::default(),
                name: None,
            });
            used.push(key);
            if d.color != color {
                d.color = color;
                d.commit.increment();
            }
            // The name, inside the top left corner, when there is room for it.
            let style = Style {
                px: ((self.config.title_scale * scale).round() as i32).max(1),
                pad: 3,
                leading: 0,
                frame: 0,
                bg: [0.0; 4],
                border: [0.0; 4],
            };
            let plain = text::plain(&z.name);
            // Letters are 5 by 7, with one between them and 3 around.
            let room = (r.size.w / style.px as f64 - 5.0, r.size.h / style.px as f64 - 13.0);
            if room.0 > 6.0 * plain.chars().count() as f64 && room.1 > 0.0 {
                // (How much of it shows is up to the element, so that it is not drawn anew for that.)
                let ink = [color[0], color[1], color[2], 1.0];
                if d.name.as_ref().is_none_or(|(px, was, _)| *px != style.px || *was != ink) {
                    let (buffer, ..) = text::buffer(&[vec![(plain, ink)]], &style);
                    d.name = Some((style.px, ink, buffer));
                }
            } else {
                d.name = None;
            }
            if let Some((.., buffer)) = &d.name {
                let at = r.loc.to_i32_round::<i32>().to_f64();
                let alpha = Some((color[3] * 2.0).min(1.0));
                let e = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    at,
                    buffer,
                    alpha,
                    None,
                    None,
                    Kind::Unspecified,
                );
                out.extend(e.ok().map(UwcElement::from));
            }
            let r = r.to_i32_round::<i32>();
            let (l, t, r, b) = (r.loc.x, r.loc.y, r.loc.x + r.size.w, r.loc.y + r.size.h);
            let lines = [
                (l, t, r - l, px),
                (l, b - px, r - l, px),
                (l, t + px, px, b - t - 2 * px),
                (r - px, t + px, px, b - t - 2 * px),
            ];
            let around = screen.to_i32_up::<i32>();
            for (id, (x, y, w, h)) in d.lines.iter().zip(lines) {
                let line = Rectangle::new((x, y).into(), (w.max(0), h.max(0)).into());
                let Some(line) = line.intersection(around).filter(|l| !l.is_empty()) else { continue };
                let [r, g, b, a] = color;
                let color = [r * a, g * a, b * a, a];
                let e = SolidColorRenderElement::new(id.clone(), line, d.commit, color, Kind::Unspecified);
                out.push(e.into());
            }
        }
        known.retain(|k, _| k.0 != m || used.contains(k));
        self.zones.drawn = known;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zone_is_read_and_checked() {
        let parse = |s: &str| Zone::parse(&crate::kdl::parse(s).unwrap()[0]);
        let z = parse("zone \"mail\" { tag 2; position -100 50.5; size 1920 1080 }").unwrap();
        let mail = Zone { name: "mail".into(), tag: 2, x: -100.0, y: 50.5, width: 1920.0, height: 1080.0 };
        assert_eq!(z, mail);
        assert_eq!(parse("zone \"a\" { size 10 10 }").map(|z| (z.tag, z.x)).unwrap(), (1, 0.0));
        for bad in [
            "zone { size 10 10 }",
            "zone \"\" { size 10 10 }",
            "zone \"a\"",
            "zone \"a\" { size 0 10 }",
            "zone \"a\" { size 10 }",
            "zone \"a\" { size 10 10; tag 10 }",
            "zone \"a\" { size 10 10; tag 1.5 }",
            "zone \"a\" { size 10 10; position 1e12 0 }",
            "zone \"a\" { size 10 10; color 1 }",
        ] {
            assert!(parse(bad).is_err(), "should reject: {bad}");
        }
    }
}
