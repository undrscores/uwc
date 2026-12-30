//! A monitor in HDR mode (`monitor "DP-1" { hdr true }`, `uwc msg hdr DP-1 on`). It is told that the numbers it gets
//! are absolute amounts of light (SMPTE ST 2084, "PQ") of BT.2020's red, green and blue. uwc draws the picture as ever
//! (color.rs), but where numbers can go above white, and turns the whole into those at the end.
//!
//! White gets `hdr-white` cd/m², as bright as you like your desktop; what is brighter, in films and games, goes up to
//! what the monitor can.

use smithay::backend::{
    allocator::Fourcc,
    renderer::{
        element::RenderElement,
        gles::{GlesRenderer, Uniform, UniformValue},
    },
};

use crate::{
    backend::across::{Picture, Shown},
    color::{Curve, Description, Primaries},
    config::MonitorConfig,
    deco::Shaders,
    icc::Table,
    mirror::Mirror,
    state::Uwc,
};

/// The light of white without `hdr-white`: that of a page in a film (ITU-R BT.2408).
pub const WHITE: f64 = 203.0;

/// How much light a monitor in HDR mode gives, in cd/m².
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    pub white: f64,
    pub peak: f64,
    /// The most over the whole of the screen.
    pub average: f64,
    pub least: f64,
    pub primaries: Primaries,
}

impl Light {
    /// For the programs on it: PQ, with what this monitor can show of it.
    pub fn description(&self) -> Description {
        Description {
            min: self.least,
            max: self.least + 10000.0,
            white: self.white,
            target: Some(self.primaries),
            target_light: Some((self.least, self.peak)),
            ..Description::new(Primaries::BT2020, Curve::Pq)
        }
    }

    /// `struct hdr_output_metadata` of the kernel: what the monitor is told about the picture.
    pub fn metadata(&self) -> [u8; 32] {
        const PQ: u8 = 2;
        let mut m = [0; 32];
        // (The first four bytes and the sixth say which kind of metadata: the one there is, 0.)
        m[4] = PQ;
        let point = |v: f64| (v * 50000.0).round() as u16;
        let light = |v: f64| v.round() as u16;
        let points = self.primaries.0.into_iter().flatten().map(point);
        let lights = [light(self.peak), (self.least * 10000.0).round() as u16, light(self.peak), light(self.average)];
        for (i, v) in points.chain(lights).enumerate() {
            m[6 + 2 * i..8 + 2 * i].copy_from_slice(&v.to_ne_bytes());
        }
        m
    }
}

/// What a monitor says it can, in its EDID.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Can {
    pub pq: bool,
    pub peak: Option<f64>,
    pub average: Option<f64>,
    pub least: Option<f64>,
    pub primaries: Option<Primaries>,
}

impl Can {
    pub fn of_edid(edid: &[u8]) -> Can {
        let mut can = Can::default();
        let Some(base) = edid.get(..128) else { return can };
        // Ten bits each: the lowest two of four at a time in the first two bytes.
        let at = |i: usize| {
            let low = base[25 + i / 4] >> (6 - 2 * (i % 4)) & 3;
            f64::from(u16::from(base[27 + i]) << 2 | u16::from(low)) / 1024.0
        };
        let points = Primaries(std::array::from_fn(|i| [at(2 * i), at(2 * i + 1)]));
        can.primaries = Some(points).filter(|p| Description::new(*p, Curve::Pq).is_real());
        // Of the extensions, those of CTA-861 (tag 2) have the rest, in blocks up to where the timings start.
        for ext in edid[128..].as_chunks::<128>().0.iter().filter(|e| e[0] == 2) {
            let blocks = ext.get(4..usize::from(ext[2]).min(127)).unwrap_or_default();
            let mut at = 0;
            while let Some(head) = blocks.get(at) {
                let len = usize::from(head & 31);
                let Some(data) = blocks.get(at + 1..at + 1 + len) else { break };
                // An extended block (7) of HDR static metadata (6).
                if head >> 5 == 7 && data.first() == Some(&6) {
                    can.light(&data[1..]);
                }
                at += 1 + len;
            }
        }
        can
    }

    /// The HDR static metadata block, without its tag.
    fn light(&mut self, data: &[u8]) {
        self.pq = data.first().is_some_and(|curves| curves & 4 != 0);
        let value = |i: usize| data.get(i).copied().filter(|v| *v > 0).map(f64::from);
        let light = |v: f64| 50.0 * 2f64.powf(v / 32.0);
        self.peak = value(2).map(light);
        self.average = value(3).map(light);
        self.least = value(4).zip(self.peak).map(|(v, peak)| peak * (v / 255.0).powi(2) / 100.0);
    }
}

/// What the numbers of a monitor are, when they are not those uwc draws with.
#[derive(Clone, Debug, PartialEq)]
pub enum Numbers {
    /// HDR10's, with what a night light leaves of red, green and blue.
    Light(Light, [f64; 3]),
    /// Those of its ICC profile (icc.rs).
    Profile(Table),
}

/// Turns the picture of a monitor into what it understands.
pub struct Encoder {
    picture: Mirror,
    /// What it made last.
    made: Option<Numbers>,
}

impl Encoder {
    pub fn new(renderer: &mut GlesRenderer, picture: Picture) -> Result<Encoder, String> {
        // (Half floats: more than 1, less than 0, and fine enough for the dark parts.)
        Ok(Encoder { picture: Mirror::new(renderer, picture, Fourcc::Abgr16161616f)?, made: None })
    }

    pub fn fits(&self, picture: Picture) -> bool {
        self.picture.fits(picture)
    }

    /// Draw what changed in `elements`.
    pub fn draw<E: RenderElement<GlesRenderer>>(
        &mut self,
        renderer: &mut GlesRenderer,
        elements: &[E],
        picture: Picture,
        numbers: &Numbers,
    ) -> Result<Shown, String> {
        let shaders = Shaders::get(renderer).ok_or("no shaders")?;
        let matrix = UniformValue::Matrix3x3 { matrices: vec![crate::color::to_bt2020()], transpose: false };
        let mut uniforms = vec![Uniform::new("u_matrix", matrix)];
        let (program, table) = match numbers {
            Numbers::Light(light, left) => {
                let [r, g, b] = left.map(|l| (light.white / 10000.0 * l.powf(2.2)) as f32);
                uniforms.push(Uniform::new("u_white", UniformValue::_3f(r, g, b)));
                (shaders.encode.ok_or("no shader for HDR")?, None)
            }
            Numbers::Profile(table) => {
                uniforms.push(crate::color::table_place());
                let table = table.texture(renderer).map_err(|e| format!("its table: {e}"))?;
                (shaders.profile.ok_or("no shader for ICC profiles")?, Some(table))
            }
        };
        if self.made.as_ref() != Some(numbers) {
            self.made = Some(numbers.clone());
            self.picture.renew();
        }
        let shown = self.picture.draw(renderer, elements, picture, picture.size)?;
        Ok(shown.through(program, uniforms, table))
    }
}

/// HDR on one monitor.
pub struct Mode {
    /// The mode it is in, if it is.
    pub on: Option<Light>,
    /// What was asked of it last, or why it could not be.
    asked: Result<Option<Light>, String>,
}

impl Default for Mode {
    fn default() -> Mode {
        Mode { on: None, asked: Ok(None) }
    }
}

impl Mode {
    /// How much more light than white there can be.
    pub fn room(&self) -> f64 {
        self.on.map_or(1.0, |l| (l.peak / l.white).max(1.0))
    }
}

impl Uwc {
    /// What monitor `m` is to get, if that is not what uwc draws. (A profile is about the monitor as it is without HDR.)
    pub fn numbers_of(&self, m: usize) -> Option<Numbers> {
        let m = self.monitors.get(m)?;
        match m.hdr.on {
            Some(light) => Some(Numbers::Light(light, self.white_point(&m.output.name()).unwrap_or([1.0; 3]))),
            None => m.icc.on.as_ref().map(|s| Numbers::Profile(s.table.clone())),
        }
    }

    /// The mode the settings ask for on output `name`, if it can have that.
    fn hdr_asked(&self, name: &str) -> Result<Option<Light>, String> {
        let Some(c) = self.config.monitors.get(name).filter(|c| c.hdr) else { return Ok(None) };
        let can = self.backend.hdr(name)?;
        if !can.pq && c.hdr_peak.is_none() {
            return Err("the monitor does not say that it can (with `hdr-peak` uwc takes your word for it)".into());
        }
        let white = c.hdr_white.unwrap_or(WHITE);
        // (400 is what the least of them do.)
        let peak = c.hdr_peak.or(can.peak).unwrap_or(400.0).max(white);
        Ok(Some(Light {
            white,
            peak,
            average: can.average.unwrap_or(peak).min(peak),
            least: can.least.unwrap_or(0.005),
            primaries: can.primaries.unwrap_or(Primaries::BT2020),
        }))
    }

    /// Called once per turn of the event loop, before drawing.
    pub fn hdr_update(&mut self) {
        for m in 0..self.monitors.len() {
            let name = self.monitors[m].output.name();
            let asked = self.hdr_asked(&name);
            // What did not work before is not tried again until something else is wanted.
            if self.monitors[m].hdr.asked == asked {
                continue;
            }
            let want = asked.as_ref().ok().copied().flatten();
            let was = self.monitors[m].hdr.on;
            // Another white is drawn otherwise, but the monitor is told the same: do not disturb it.
            let told = |l: Option<Light>| l.map(|l| l.metadata());
            // None: not now (a frame is on its way, another session has the screen).
            let Some(done) = (if told(want) == told(was) { Some(Ok(())) } else { self.backend.set_hdr(&name, want) })
            else {
                continue;
            };
            if let Err(e) = asked.as_ref().map(|_| ()).and(done.as_ref()) {
                tracing::warn!("{name}: no HDR: {e}");
            }
            let mode = &mut self.monitors[m].hdr;
            mode.asked = asked;
            if done.is_ok() {
                mode.on = want;
            }
            if mode.on != was {
                if told(mode.on) == told(was) {
                    self.damage();
                    continue;
                }
                match mode.on {
                    Some(l) => tracing::info!("{name}: HDR, white {:.0} cd/m², at most {:.0}", l.white, l.peak),
                    None => tracing::info!("{name}: no HDR any more"),
                }
                // The night light goes through other hands now.
                self.gamma_restore(&name);
                self.damage();
            }
        }
    }

    /// The config was read again; `before` is how it was. HDR and its white that were set since then stay, unless
    /// the file says something else about them now than it did.
    pub fn hdr_keep(&mut self, before: &crate::config::Config) {
        let read = std::mem::replace(&mut self.config_file.monitors, self.config.monitors.list.clone());
        let find = |all: &[MonitorConfig], name: &str| {
            let m = all.iter().find(|m| m.name == name);
            m.map_or((false, None), |m| (m.hdr, m.hdr_white))
        };
        for m in &before.monitors.list {
            let (was, now) = (find(&read, &m.name), find(&self.config.monitors.list, &m.name));
            if m.hdr != was.0 && now.0 == was.0 {
                self.config.monitors.get_mut(&m.name).hdr = m.hdr;
            }
            if m.hdr_white != was.1 && now.1 == was.1 {
                self.config.monitors.get_mut(&m.name).hdr_white = m.hdr_white;
            }
        }
    }

    /// IPC `hdr`: until the config says something else.
    pub fn set_hdr(&mut self, name: &str, on: bool) -> Result<(), String> {
        if !self.monitors.iter().any(|m| m.output.name() == name) {
            return Err(format!("no output `{name}`"));
        }
        let was = std::mem::replace(&mut self.config.monitors.get_mut(name).hdr, on);
        if let Err(e) = self.hdr_asked(name) {
            self.config.monitors.get_mut(name).hdr = was;
            return Err(format!("no HDR on `{name}`: {e}"));
        }
        self.damage();
        Ok(())
    }

    /// IPC `hdr-white`: until the config says something else too. Without HDR it is for when that is on.
    pub fn set_hdr_white(&mut self, name: &str, light: f64) -> Result<(), String> {
        if !self.monitors.iter().any(|m| m.output.name() == name) {
            return Err(format!("no output `{name}`"));
        }
        self.config.monitors.get_mut(name).hdr_white = Some(light);
        self.damage();
        Ok(())
    }

    pub fn hdr_capable(&self, name: &str) -> bool {
        let peak = self.config.monitors.get(name).is_some_and(|c| c.hdr_peak.is_some());
        self.backend.hdr(name).is_ok_and(|can| can.pq || peak)
    }

    /// The action `toggle-hdr`: on the monitor the pointer is on.
    pub fn toggle_hdr(&mut self) {
        let Some(name) = self.monitors.get(self.cur).map(|m| m.output.name()) else { return };
        let on = self.config.monitors.get(&name).is_some_and(|c| c.hdr);
        if let Err(e) = self.set_hdr(&name, !on) {
            tracing::warn!("{e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_monitor_says() {
        let mut edid = vec![0u8; 256];
        // BT.2020's primaries, as the base block has them.
        let points = [0.708, 0.292, 0.17, 0.797, 0.131, 0.046, 0.3127, 0.329].map(|v: f64| (v * 1024.0).round() as u16);
        for (i, v) in points.into_iter().enumerate() {
            edid[27 + i] = (v >> 2) as u8;
            edid[25 + i / 4] |= ((v & 3) as u8) << (6 - 2 * (i % 4));
        }
        assert!(!Can::of_edid(&edid).pq);
        // A CTA block: audio (3 bytes), then PQ and HLG, 1015 cd/m² at most, 403 over all, 0.05 at least.
        let blocks = [0x23, 9, 7, 7, 0xe6, 6, 0b1101, 1, 139, 96, 18];
        edid[128..132].copy_from_slice(&[2, 3, 4 + blocks.len() as u8, 0]);
        edid[132..132 + blocks.len()].copy_from_slice(&blocks);
        let can = Can::of_edid(&edid);
        assert!(can.pq);
        assert_eq!(can.peak.map(f64::round), Some(1015.0));
        assert_eq!(can.average, Some(400.0));
        assert!((can.least.unwrap() - 0.0506).abs() < 1e-3, "{can:?}");
        let Primaries([[red, _], ..]) = can.primaries.unwrap();
        assert!((red - 0.708).abs() < 1e-3);

        // Nonsense is no monitor, but no crash either.
        assert_eq!(Can::of_edid(&[]), Can::default());
        edid[128 + 2] = 255;
        edid[132] = 0xff;
        assert!(!Can::of_edid(&edid).pq);
        edid[128 + 2] = 1;
        Can::of_edid(&edid);
    }

    #[test]
    fn what_a_monitor_is_told() {
        let (white, peak, average, least) = (203.0, 1000.0, 400.0, 0.05);
        let m = Light { white, peak, average, least, primaries: Primaries::BT2020 }.metadata();
        let at = |i: usize| u16::from_ne_bytes([m[i], m[i + 1]]);
        assert_eq!((&m[..4], m[4], m[5]), (&[0; 4][..], 2, 0));
        assert_eq!((at(6), at(8)), (35400, 14600), "red");
        assert_eq!((at(18), at(20)), (15635, 16450), "white");
        assert_eq!((at(22), at(24), at(26), at(28)), (1000, 500, 1000, 400));
    }
}
