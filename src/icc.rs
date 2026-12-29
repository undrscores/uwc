//! ICC profiles: files in which somebody wrote down what the numbers of a monitor or a picture mean, often measured.
//! A monitor gets one in the config (`monitor "DP-1" { icc "~/dell.icc" }`), a program hands one over for its picture
//! (color_management.rs).
//!
//! The GPU gets a profile as a table: what 33 steps of red, green and blue each become; it works out what is between
//! them. One side of a table is the profile's numbers, the other always BT.2020's red, green and blue with gamma 2.2,
//! "wide" here, as that has the colors of every monitor there is.

use std::{
    cell::RefCell,
    fmt,
    path::Path,
    sync::{Arc, Weak},
    time::SystemTime,
};

use moxcms::{ColorProfile, DataColorSpace, Layout, ProfileClass, RenderingIntent, ToneReprCurve, TransformOptions};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            gles::{ffi, GlesError, GlesFrame, GlesRenderer, GlesTexture},
            ImportMem,
        },
    },
    utils::Size,
};

use crate::{
    color::{Curve, Description, Primaries},
    state::Uwc,
};

/// The most a profile may be, by the protocol.
pub const MOST: usize = 32 << 20;

/// How many steps of each color a table has. (`LOOK` knows it too.)
const STEPS: usize = 33;

/// A table, as a picture for the GPU: green goes down; from left to right one square of reds for every blue. 10 bits a
/// color.
#[derive(Clone)]
pub struct Table(Arc<[u8]>);

impl PartialEq for Table {
    fn eq(&self, other: &Table) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for Table {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Table({:p})", self.0)
    }
}

/// What the numbers of `from` are in `to`.
fn convert(from: &ColorProfile, to: &ColorProfile, numbers: &[f32]) -> Result<Vec<f32>, String> {
    let options = TransformOptions { rendering_intent: RenderingIntent::RelativeColorimetric, ..Default::default() };
    let with = from.create_transform_f32(Layout::Rgb, to, Layout::Rgb, options).map_err(|e| e.to_string())?;
    let mut others = vec![0.0; numbers.len()];
    with.transform(numbers, &mut others).map_err(|e| e.to_string())?;
    Ok(others)
}

/// The tables a GPU has, in its context.
#[derive(Default)]
struct There(RefCell<Vec<(Weak<[u8]>, GlesTexture)>>);

impl Table {
    /// What the numbers of `from` are in `to`, after which `last` is done to them (0 is red, 1 green, 2 blue).
    fn new(from: &ColorProfile, to: &ColorProfile, last: impl Fn(usize, f32) -> f32) -> Result<Table, String> {
        let step = |i: usize| i as f32 / (STEPS - 1) as f32;
        let mut before = Vec::with_capacity(STEPS * STEPS * STEPS * 3);
        for (green, blue) in (0..STEPS).flat_map(|g| (0..STEPS).map(move |b| (g, b))) {
            before.extend((0..STEPS).flat_map(|red| [step(red), step(green), step(blue)]));
        }
        let after = convert(from, to, &before)?;
        let pixel = |p: &[f32; 3]| {
            let part = |i: usize| ((last(i, p[i]).clamp(0.0, 1.0) * 1023.0).round() as u32) << (10 * i);
            (part(0) | part(1) | part(2) | 3 << 30).to_le_bytes()
        };
        Ok(Table(after.as_chunks::<3>().0.iter().flat_map(pixel).collect()))
    }

    /// It in the memory of the GPU that `renderer` draws with.
    pub fn texture(&self, renderer: &mut GlesRenderer) -> Result<GlesTexture, GlesError> {
        let there = |r: &GlesRenderer| {
            let all = r.egl_context().user_data().get::<There>()?;
            let found =
                all.0.borrow().iter().find(|(t, _)| std::ptr::addr_eq(t.as_ptr(), Arc::as_ptr(&self.0)))?.1.clone();
            Some(found)
        };
        if let Some(texture) = there(renderer) {
            return Ok(texture);
        }
        let size = Size::from(((STEPS * STEPS) as i32, STEPS as i32));
        let texture = renderer.import_memory(&self.0, Fourcc::Abgr2101010, size, false)?;
        let data = renderer.egl_context().user_data();
        data.insert_if_missing(There::default);
        if let Some(all) = data.get::<There>() {
            let mut all = all.0.borrow_mut();
            all.retain(|(t, _)| t.strong_count() > 0);
            all.push((Arc::downgrade(&self.0), texture.clone()));
        }
        Ok(texture)
    }

    /// The color of a pixel, for tests.
    #[cfg(test)]
    fn at(&self, r: usize, g: usize, b: usize) -> [f64; 3] {
        let i = 4 * (g * STEPS * STEPS + b * STEPS + r);
        let v = u32::from_le_bytes(self.0[i..i + 4].try_into().unwrap());
        std::array::from_fn(|i| f64::from(v >> (10 * i) & 1023) / 1023.0)
    }
}

/// Which of the GPU's pictures the shaders find a table in (`u_table`): always this one, also without a table, as a
/// shader may not have two kinds of pictures in the same place.
pub const PLACE: i32 = 1;

/// Put `table` where the shaders look for it.
pub fn at_hand(frame: &mut GlesFrame<'_, '_>, table: &GlesTexture) -> Result<(), GlesError> {
    let id = table.tex_id();
    frame.with_context(|gl| {
        // SAFETY: plain calls with the context current, as `with_context` promises; the texture lives as long as
        // `table`, which the elements of this frame hold on to. The active unit is 0 again after it, as smithay has it.
        unsafe {
            gl.ActiveTexture(ffi::TEXTURE0 + PLACE as u32);
            gl.BindTexture(ffi::TEXTURE_2D, id);
            for (what, value) in [
                (ffi::TEXTURE_MIN_FILTER, ffi::LINEAR),
                (ffi::TEXTURE_MAG_FILTER, ffi::LINEAR),
                (ffi::TEXTURE_WRAP_S, ffi::CLAMP_TO_EDGE),
                (ffi::TEXTURE_WRAP_T, ffi::CLAMP_TO_EDGE),
            ] {
                gl.TexParameteri(ffi::TEXTURE_2D, what, value as i32);
            }
            gl.ActiveTexture(ffi::TEXTURE0);
        }
    })
}

/// Look numbers up in a table, in GLSL.
pub const LOOK: &str = r"
uniform sampler2D u_table;

vec3 look(vec3 v) {
    vec3 at = clamp(v, 0.0, 1.0) * 32.0;
    float blue = min(floor(at.b), 31.0);
    vec2 here = vec2((blue * 33.0 + at.r + 0.5) / 1089.0, (at.g + 0.5) / 33.0);
    vec2 next = vec2(here.x + 33.0 / 1089.0, here.y);
    return mix(texture2D(u_table, here).rgb, texture2D(u_table, next).rgb, at.b - blue);
}
";

/// What the wide side of a table is.
fn wide() -> ColorProfile {
    let mut p = ColorProfile::new_bt2020();
    for curve in [&mut p.red_trc, &mut p.green_trc, &mut p.blue_trc] {
        *curve = Some(ToneReprCurve::Parametric(vec![2.2]));
    }
    p
}

fn read(profile: &[u8]) -> Result<ColorProfile, String> {
    let mut p = ColorProfile::new_from_slice(profile).map_err(|e| format!("not an ICC profile: {e}"))?;
    // Tables of its own, as measuring programs write them, can be there for one purpose only: then they are for all.
    p.lut_a_to_b_colorimetric = p.lut_a_to_b_colorimetric.or(p.lut_a_to_b_perceptual.take());
    p.lut_b_to_a_colorimetric = p.lut_b_to_a_colorimetric.or(p.lut_b_to_a_perceptual.take());
    // (The version is the ninth byte.)
    if !matches!(profile[8], 2 | 4) {
        return Err(format!("an ICC profile of version {}, not 2 or 4", profile[8]));
    }
    if p.color_space != DataColorSpace::Rgb {
        return Err("a profile for other colors than red, green and blue".into());
    }
    if !matches!(p.profile_class, ProfileClass::DisplayDevice | ProfileClass::ColorSpace) {
        return Err("not the profile of a monitor".into());
    }
    Ok(p)
}

/// A program can hand over anything: a bug in reading it is not to end more than that.
fn carefully<T>(work: impl FnOnce() -> Result<T, String> + std::panic::UnwindSafe) -> Result<T, String> {
    std::panic::catch_unwind(work).unwrap_or_else(|_| Err("reading it went wrong".into()))
}

/// What a picture with this profile is.
pub fn of_picture(profile: &[u8]) -> Result<Description, String> {
    let table = carefully(|| Table::new(&read(profile)?, &wide(), |_, v| v))?;
    Ok(Description {
        primaries: Primaries::BT2020,
        curve: Curve::Power(2.2),
        table: Some(table),
        ..Description::ORDINARY
    })
}

/// A monitor with a profile.
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    /// From the wide numbers to its own.
    pub table: Table,
    /// Its red, green and blue.
    primaries: Primaries,
}

impl Screen {
    pub fn new(profile: &[u8]) -> Result<Screen, String> {
        carefully(|| {
            let p = read(profile)?;
            let curves = calibration(profile);
            let last = |i: usize, v: f32| curves.as_ref().map_or(v, |c| along(&c[i], v));
            let table = Table::new(&wide(), &p, last)?;
            // (Not every profile can be asked what the numbers of a picture on it are.)
            let own = convert(&p, &wide(), &[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]).unwrap_or_default();
            let light = |i: usize| own.get(i).map_or(0.0, |v| f64::from(*v).max(0.0).powf(2.2));
            let own = std::array::from_fn(|color| std::array::from_fn(|i| light(3 * color + i)));
            let primaries = Primaries::of_wide(own).unwrap_or(Primaries::SRGB);
            Ok(Screen { table, primaries })
        })
    }

    /// For the programs on it: the colors it has, so that a photo program can use them all.
    pub fn description(&self) -> Description {
        Description { primaries: self.primaries, ..Description::ORDINARY }
    }
}

/// What a calibration wants done to the numbers right before the monitor gets them ("vcgt", a tag of Apple's that all
/// calibration programs write). The measuring was done with it, so the profile is wrong without.
fn calibration(profile: &[u8]) -> Option<[Vec<f32>; 3]> {
    let long = |b: &[u8], at: usize| Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?));
    let short = |b: &[u8], at: usize| Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?));
    let count = long(profile, 128)? as usize;
    let tag = profile.get(132..)?.as_chunks::<12>().0.iter().take(count).find(|t| t.starts_with(b"vcgt"))?;
    let tag = profile.get(long(tag, 4)? as usize..)?.get(..long(tag, 8)? as usize)?;
    if long(tag, 8)? == 1 {
        // A gamma, the least and the most for each color.
        let value = |i: usize| Some(f64::from(long(tag, 12 + 4 * i)? as i32) / 65536.0);
        let curve = |c: usize| {
            let (gamma, min, max) = (value(3 * c)?, value(3 * c + 1)?, value(3 * c + 2)?);
            let at = |i: i32| (min + (max - min) * (f64::from(i) / 255.0).powf(gamma)) as f32;
            Some((0..=255).map(at).collect())
        };
        return Some([curve(0)?, curve(1)?, curve(2)?]);
    }
    let (colors, entries, bytes) = (short(tag, 12)?, usize::from(short(tag, 14)?), short(tag, 16)?);
    let value = |i: usize| match bytes {
        1 => Some(f32::from(*tag.get(18 + i)?) / 255.0),
        2 => Some(f32::from(short(tag, 18 + 2 * i)?) / 65535.0),
        _ => None,
    };
    let curve = |c: usize| {
        let from = if colors == 3 { c * entries } else { 0 };
        (0..entries).map(|i| value(from + i)).collect::<Option<Vec<f32>>>().filter(|c| c.len() > 1)
    };
    Some([curve(0)?, curve(1)?, curve(2)?])
}

/// Where a curve is at `v`.
fn along(curve: &[f32], v: f32) -> f32 {
    let at = v.clamp(0.0, 1.0) * (curve.len() - 1) as f32;
    let (i, more) = (at as usize, at.fract());
    curve[i] + (curve[(i + 1).min(curve.len() - 1)] - curve[i]) * more
}

/// The profile of one monitor.
#[derive(Default)]
pub struct Mode {
    /// In use, if there is one that could be read.
    pub on: Option<Screen>,
    /// Which reading of the config it is from, the file that says and that file's time.
    rev: Option<u32>,
    file: Option<String>,
    stamp: Option<SystemTime>,
}

impl Mode {
    /// The file in use, for the state.
    pub fn file(&self) -> Option<&str> {
        self.on.as_ref().and(self.file.as_deref())
    }
}

fn load(path: &Path) -> Result<Screen, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MOST as u64 {
        return Err("too large for an ICC profile".into());
    }
    Screen::new(&std::fs::read(path).map_err(|e| e.to_string())?)
}

impl Uwc {
    /// Called once per turn of the event loop, before drawing: the profiles the config names. A file is read again
    /// when the config is, if it changed.
    pub fn icc_update(&mut self) {
        let rev = self.config_file.rev;
        for m in 0..self.monitors.len() {
            if self.monitors[m].icc.rev.replace(rev) == Some(rev) {
                continue;
            }
            let name = self.monitors[m].output.name();
            let file = self.config.monitors.iter().find(|c| c.name == name).and_then(|c| c.icc.clone());
            let path = file.as_ref().map(|f| crate::config::resolve(f, &self.config.dir));
            let stamp = path.as_ref().and_then(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
            let mode = &mut self.monitors[m].icc;
            if (&mode.file, mode.stamp) == (&file, stamp) {
                continue;
            }
            (mode.file, mode.stamp) = (file, stamp);
            let screen = path.map(|p| load(&p).map_err(|e| tracing::warn!("{name}: icc: {}: {e}", p.display())));
            let screen = screen.and_then(Result::ok);
            if screen.is_some() || mode.on.is_some() {
                tracing::info!("{name}: {} ICC profile", if screen.is_some() { "with its" } else { "without an" });
                mode.on = screen;
                self.damage();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The profile with one more tag.
    fn with(profile: &[u8], name: &[u8; 4], tag: &[u8]) -> Vec<u8> {
        let long = |at: usize| u32::from_be_bytes(profile[at..at + 4].try_into().unwrap());
        let count = long(128);
        let mut p = profile[..128].to_vec();
        p.extend((count + 1).to_be_bytes());
        let entry = |p: &mut Vec<u8>, name: &[u8], at: u32, size: u32| {
            p.extend(name);
            p.extend(at.to_be_bytes());
            p.extend(size.to_be_bytes());
        };
        for t in 0..count as usize {
            entry(&mut p, &profile[132 + 12 * t..136 + 12 * t], long(136 + 12 * t) + 12, long(140 + 12 * t));
        }
        entry(&mut p, name, profile.len() as u32 + 12, tag.len() as u32);
        p.extend(&profile[132 + 12 * count as usize..]);
        p.extend(tag);
        let size = (p.len() as u32).to_be_bytes();
        p[..4].copy_from_slice(&size);
        p
    }

    fn close(a: [f64; 3], b: [f64; 3], by: f64) {
        assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < by), "{a:?} is not {b:?}");
    }

    #[test]
    fn a_profile_becomes_a_table() {
        let p3 = ColorProfile::new_display_p3().encode().unwrap();
        let picture = of_picture(&p3).unwrap();
        let table = picture.table.unwrap();
        close(table.at(0, 0, 0), [0.0; 3], 1e-3);
        close(table.at(32, 32, 32), [1.0; 3], 2e-3);
        // ITU-R BT.2087's way of doing it, from P3's red to BT.2020's: 0.7538, 0.0457, -0.0012.
        close(table.at(32, 0, 0), [0.7538f64.powf(1.0 / 2.2), 0.0457f64.powf(1.0 / 2.2), 0.0], 5e-3);

        // The other way round, a monitor of that kind.
        let screen = Screen::new(&p3).unwrap();
        assert_eq!(screen.primaries, Primaries::DISPLAY_P3);
        close(screen.table.at(32, 32, 32), [1.0; 3], 2e-3);
        close(screen.table.at(0, 0, 0), [0.0; 3], 1e-3);
        let gray = 16.0f64 / 32.0;
        let is = 1.055 * gray.powf(2.2 / 2.4) - 0.055;
        close(screen.table.at(16, 16, 16), [is; 3], 5e-3);
        assert_eq!(Screen::new(&ColorProfile::new_srgb().encode().unwrap()).unwrap().primaries, Primaries::SRGB);
    }

    #[test]
    fn the_calibration_in_a_profile_is_done() {
        let srgb = ColorProfile::new_srgb().encode().unwrap();
        assert!(calibration(&srgb).is_none());
        // Red as it is, half the green, no blue; three entries of two bytes for each.
        let mut tag = b"vcgt\0\0\0\0\0\0\0\0\0\x03\0\x03\0\x02".to_vec();
        for v in [0u16, 32768, 65535, 0, 16384, 32768, 0, 0, 0] {
            tag.extend(v.to_be_bytes());
        }
        let screen = Screen::new(&with(&srgb, b"vcgt", &tag)).unwrap();
        close(screen.table.at(32, 32, 32), [1.0, 0.5, 0.0], 3e-3);

        // The same as a formula: a gamma, the least and the most for each.
        let mut tag = b"vcgt\0\0\0\0\0\0\0\x01".to_vec();
        for v in [1.0, 0.0, 1.0, 1.0, 0.0, 0.5, 1.0, 0.0, 0.0] {
            tag.extend(((v * 65536.0) as i32).to_be_bytes());
        }
        let screen = Screen::new(&with(&srgb, b"vcgt", &tag)).unwrap();
        close(screen.table.at(32, 32, 32), [1.0, 0.5, 0.0], 3e-3);

        // One that says there is more than there is does nothing.
        tag.truncate(20);
        assert!(calibration(&with(&srgb, b"vcgt", &tag)).is_none());
    }

    #[test]
    fn what_is_no_profile_is_refused() {
        let is = |p: ColorProfile| of_picture(&p.encode().unwrap()).map(|_| ());
        assert_eq!(is(ColorProfile::new_srgb()), Ok(()));
        assert!(is(ColorProfile::new_gray_with_gamma(2.2)).is_err());
        assert!(of_picture(b"").is_err() && of_picture(&[0; 200]).is_err());
        // Broken in all kinds of ways: an error or a strange picture, and it is over soon.
        let good = ColorProfile::new_srgb().encode().unwrap();
        let mut seed = 1u32;
        let mut any = |most: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % most
        };
        for _ in 0..300 {
            let mut bad = good.clone();
            for _ in 0..=any(4) {
                let at = any(bad.len());
                bad[at] = any(256) as u8;
            }
            bad.truncate(good.len() - if any(3) == 0 { any(good.len()) } else { 0 });
            let _ = (read(&bad), calibration(&bad));
        }
    }
}
