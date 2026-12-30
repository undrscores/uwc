//! What the numbers in a picture mean: which red, green and blue, and how much light. A program says it with
//! wp-color-management-v1 (color_management.rs), and the pictures it is about are turned into what uwc draws with.
//!
//! uwc draws in the colors of an ordinary monitor (sRGB primaries, gamma 2.2), where 1 is the white of a page. On a
//! monitor in HDR mode (hdr.rs) there is more above that 1, and colors outside sRGB are below 0. So nothing else has to
//! know: borders, shadows, blur and all windows without a description are drawn as ever.

use std::sync::{Mutex, PoisonError};

use smithay::{
    backend::renderer::{
        element::Id,
        gles::{GlesRenderer, GlesTexture, Uniform, UniformName, UniformType, UniformValue},
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
};

use crate::{color_management::described, deco::u1, icc::Table, state::Uwc};

/// Where red, green, blue and white are (CIE 1931 x and y).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Primaries(pub [[f64; 2]; 4]);

const D65: [f64; 2] = [0.3127, 0.329];
/// Illuminant C, of the first color televisions and film.
const C: [f64; 2] = [0.31, 0.316];

impl Primaries {
    pub const SRGB: Primaries = Primaries([[0.64, 0.33], [0.3, 0.6], [0.15, 0.06], D65]);
    pub const BT2020: Primaries = Primaries([[0.708, 0.292], [0.17, 0.797], [0.131, 0.046], D65]);
    pub const PAL_M: Primaries = Primaries([[0.67, 0.33], [0.21, 0.71], [0.14, 0.08], C]);
    pub const PAL: Primaries = Primaries([[0.64, 0.33], [0.29, 0.6], [0.15, 0.06], D65]);
    pub const NTSC: Primaries = Primaries([[0.63, 0.34], [0.31, 0.595], [0.155, 0.07], D65]);
    pub const FILM: Primaries = Primaries([[0.681, 0.319], [0.243, 0.692], [0.145, 0.049], C]);
    pub const DCI_P3: Primaries = Primaries([[0.68, 0.32], [0.265, 0.69], [0.15, 0.06], [0.314, 0.351]]);
    pub const DISPLAY_P3: Primaries = Primaries([[0.68, 0.32], [0.265, 0.69], [0.15, 0.06], D65]);
    pub const ADOBE_RGB: Primaries = Primaries([[0.64, 0.33], [0.21, 0.71], [0.15, 0.06], D65]);

    /// The matrix to CIE XYZ, white having a Y of 1; None if these are no colors to make others of.
    /// Those of a monitor whose red, green and blue are these amounts of BT.2020's.
    pub fn of_wide(own: Matrix) -> Option<Primaries> {
        let wide = Primaries::BT2020.to_xyz()?;
        let points = own.map(|light| {
            let [x, y, z] = apply(&wide, light);
            [x / (x + y + z), y / (x + y + z)]
        });
        let own = Primaries([points[0], points[1], points[2], D65]);
        own.to_xyz()?;
        // Rounding is no reason to call it something else.
        let near = |p: &Primaries| p.0.iter().flatten().zip(own.0.iter().flatten()).all(|(a, b)| (a - b).abs() < 0.002);
        let known = [Primaries::SRGB, Primaries::DISPLAY_P3, Primaries::ADOBE_RGB, Primaries::BT2020];
        Some(known.into_iter().find(near).unwrap_or(own))
    }

    fn to_xyz(self) -> Option<Matrix> {
        let xyz = |[x, y]: [f64; 2]| (y > 0.0).then_some([x / y, 1.0, (1.0 - x - y) / y]);
        let [r, g, b, w] = self.0;
        let (r, g, b, w) = (xyz(r)?, xyz(g)?, xyz(b)?, xyz(w)?);
        let columns: Matrix = std::array::from_fn(|row| [r[row], g[row], b[row]]);
        let much = apply(&inverse(&columns)?, w);
        Some(columns.map(|row| std::array::from_fn(|i| row[i] * much[i])))
    }
}

/// Rows of columns.
type Matrix = [[f64; 3]; 3];

fn apply(m: &Matrix, v: [f64; 3]) -> [f64; 3] {
    m.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
}

/// First `b`, then `a`.
fn product(a: &Matrix, b: &Matrix) -> Matrix {
    a.map(|row| std::array::from_fn(|c| row[0] * b[0][c] + row[1] * b[1][c] + row[2] * b[2][c]))
}

fn inverse(m: &Matrix) -> Option<Matrix> {
    let minor = |r: usize, c: usize| {
        let (r0, r1, c0, c1) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
        m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0]
    };
    let det = m[0][0] * minor(0, 0) + m[0][1] * minor(0, 1) + m[0][2] * minor(0, 2);
    let inverse: Matrix = std::array::from_fn(|r| std::array::from_fn(|c| minor(c, r) / det));
    inverse.iter().flatten().all(|v| v.is_finite()).then_some(inverse)
}

/// From amounts of the primaries of `from` to those of `to`, for eyes that take the white of each for white.
fn between(from: Primaries, to: Primaries) -> Option<Matrix> {
    let (a, b) = (from.to_xyz()?, to.to_xyz()?);
    let white = |m: &Matrix| apply(m, [1.0; 3]);
    let adapted = if from.0[3] == to.0[3] {
        a
    } else {
        // Bradford: how much more of each kind of cone has to answer.
        const CONES: Matrix = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];
        let (is, should) = (apply(&CONES, white(&a)), apply(&CONES, white(&b)));
        let scaled: Matrix = std::array::from_fn(|r| CONES[r].map(|v| v * should[r] / is[r]));
        product(&product(&inverse(&CONES)?, &scaled), &a)
    };
    Some(product(&inverse(&b)?, &adapted))
}

/// How a number becomes light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Curve {
    Power(f64),
    /// The two-part curve of the sRGB standard.
    Srgb,
    /// SMPTE ST 2084, "HDR10".
    Pq,
    /// Hybrid log-gamma, of television.
    Hlg,
}

/// What a picture says about its numbers. Light is in cd/m².
#[derive(Clone, Debug, PartialEq)]
pub struct Description {
    pub primaries: Primaries,
    pub curve: Curve,
    pub min: f64,
    /// The light of the highest number.
    pub max: f64,
    /// The light of a white page.
    pub white: f64,
    /// What the monitor it was made on could show, or what is in it at most.
    pub target: Option<Primaries>,
    pub target_light: Option<(f64, f64)>,
    pub max_cll: Option<u32>,
    pub max_fall: Option<u32>,
    /// The numbers go through this first, and then are what the rest says (icc.rs).
    pub table: Option<Table>,
}

impl Description {
    pub fn new(primaries: Primaries, curve: Curve) -> Description {
        let (min, max, white) = match curve {
            Curve::Pq => (0.005, 10000.005, 203.0),
            Curve::Hlg => (0.005, 1000.0, 203.0),
            Curve::Power(_) | Curve::Srgb => (0.2, 80.0, 80.0),
        };
        Description {
            primaries,
            curve,
            min,
            max,
            white,
            target: None,
            target_light: None,
            max_cll: None,
            max_fall: None,
            table: None,
        }
    }

    /// What an ordinary monitor shows, and what a picture without a description is.
    pub const ORDINARY: Description = Description {
        primaries: Primaries::SRGB,
        curve: Curve::Power(2.2),
        min: 0.2,
        max: 80.0,
        white: 80.0,
        target: None,
        target_light: None,
        max_cll: None,
        max_fall: None,
        table: None,
    };

    /// The numbers are what uwc draws with already. (Which of the two curves sRGB means is an old dispute; the
    /// difference is not worth a detour for every window of a program that says what all others leave out.)
    fn is_ordinary(&self) -> bool {
        self.table.is_none()
            && self.primaries == Primaries::SRGB
            && matches!(self.curve, Curve::Srgb | Curve::Power(2.2))
            && self.max == self.white
    }

    /// The most light in it, where white is 1, for a monitor that can show `room`.
    fn peak(&self, room: f64) -> f64 {
        let told = [self.target_light.map(|t| t.1), self.max_cll.map(f64::from).filter(|l| *l > 0.0)];
        match told.into_iter().flatten().reduce(f64::min) {
            Some(light) => light / self.white,
            // Games let you say what your monitor can, and do not tell uwc: what is above it is just cut off then.
            None if self.curve == Curve::Pq && room > 1.0 => room,
            None => self.max / self.white,
        }
    }

    /// Whether its colors can be made into others at all.
    pub fn is_real(&self) -> bool {
        between(self.primaries, Primaries::SRGB).is_some()
    }

    /// How to draw it where there is room for light up to `room` times white; None if it can go as it is.
    pub fn conversion(&self, room: f64) -> Option<Conversion> {
        if self.is_ordinary() {
            return None;
        }
        let matrix = between(self.primaries, Primaries::SRGB)?;
        let (curve, power) = match self.curve {
            Curve::Power(p) => (0.0, p),
            Curve::Srgb => (1.0, 1.0),
            Curve::Pq => (2.0, 1.0),
            Curve::Hlg => (3.0, 1.0),
        };
        let peak = self.peak(room);
        // What a monitor in HDR mode gets, and nothing in it that does not fit.
        let is_light = self.curve == Curve::Pq
            && self.primaries == Primaries::BT2020
            && (self.max - 10000.0).abs() < 1.0
            && peak <= room;
        Some(Conversion {
            curve,
            power: power as f32,
            scale: (self.max / self.white) as f32,
            // Column by column.
            matrix: std::array::from_fn(|i| matrix[i % 3][i / 3] as f32),
            room: room as f32,
            peak: peak as f32,
            from_light: is_light.then_some(self.white),
            table: self.table.clone(),
        })
    }
}

/// The numbers for the shader (`CONVERT`).
#[derive(Clone, Debug, PartialEq)]
pub struct Conversion {
    curve: f32,
    power: f32,
    scale: f32,
    matrix: [f32; 9],
    room: f32,
    peak: f32,
    /// The white of numbers that a monitor in HDR mode can have as they are (direct.rs).
    from_light: Option<f64>,
    table: Option<Table>,
}

impl Conversion {
    pub fn is_from_light(&self, white: f64) -> bool {
        self.from_light.is_some_and(|w| (w - white).abs() < 0.5)
    }

    pub fn uniforms(&self) -> Vec<Uniform<'static>> {
        // From here on the light is made to fit, less than it is below it.
        let knee = if self.peak > self.room { 0.6 * self.room } else { self.peak.max(1.0) };
        vec![
            u1("u_curve", self.curve),
            u1("u_power", self.power),
            u1("u_scale", self.scale),
            Uniform::new("u_matrix", UniformValue::Matrix3x3 { matrices: vec![self.matrix], transpose: false }),
            u1("u_knee", knee),
            u1("u_room", self.room.max(knee + 0.001)),
            u1("u_peak", self.peak.max(knee + 0.001)),
            u1("u_look", if self.table.is_some() { 1.0 } else { 0.0 }),
            table_place(),
        ]
    }
}

pub fn table_place() -> Uniform<'static> {
    Uniform::new("u_table", UniformValue::_1i(crate::icc::PLACE))
}

/// From sRGB's primaries to BT.2020's, column by column, for a monitor in HDR mode or with a profile.
pub fn to_bt2020() -> [f32; 9] {
    let m = between(Primaries::SRGB, Primaries::BT2020).expect("both are real");
    std::array::from_fn(|i| m[i % 3][i / 3] as f32)
}

/// The uniforms of `CONVERT` besides the ones it has in common with the rounded corners.
pub fn uniform_names() -> Vec<UniformName<'static>> {
    let f1 = |n| UniformName::new(n, UniformType::_1f);
    let mut all = vec![UniformName::new("u_matrix", UniformType::Matrix3x3)];
    all.extend(["u_curve", "u_power", "u_scale", "u_knee", "u_room", "u_peak", "u_look"].map(f1));
    all.push(UniformName::new("u_table", UniformType::_1i));
    all
}

/// Light and numbers, in GLSL. (`PQ` is 1 at 10000 cd/m².)
pub const CURVES: &str = r"
// The standard has pow((c1 + c2 * p) / (1.0 + c3 * p), m2) here: a number just under 1 to the power 79, which turns the
// rounding of a GPU that calculates in half floats (as they may, whatever `highp` says) into steps of twenty greys. How
// far it is under 1 is 0.1640625 * (1.0 - p) / (1.0 + c3 * p), and with the series of log(1.0 - t) and exp(-u) that
// small number is never lost next to the 1.
vec3 from_pq(vec3 v) {
    vec3 u = -log(clamp(v, 0.000001, 1.0)) / 78.84375;
    vec3 t = u * (1.0 - u * (0.5 - u * (0.16666667 - u * (0.04166667 - u * 0.00833333))));
    return pow(max(0.1640625 - t, 0.0) / (0.1640625 + 18.6875 * t), vec3(1.0 / 0.1593017578125));
}

vec3 to_pq(vec3 light) {
    vec3 p = pow(clamp(light, 0.0, 1.0), vec3(0.1593017578125));
    vec3 t = 0.1640625 * (1.0 - p) / (1.0 + 18.6875 * p);
    vec3 s = 0.25 + t * (0.2 + t * (0.16666667 + t * 0.14285714));
    return exp(-78.84375 * t * (1.0 + t * (0.5 + t * (0.33333333 + t * s))));
}

// Below zero as above it: colors that sRGB does not have.
vec3 power(vec3 v, float p) {
    return sign(v) * pow(abs(v), vec3(p));
}
";

/// The part of `CONVERT` that turns numbers into others; the rest is that of the rounded corners (deco.rs).
pub const CONVERSION: &str = r"
uniform float u_curve;
uniform float u_power;
uniform float u_scale;
uniform mat3 u_matrix;
uniform float u_knee;
uniform float u_room;
uniform float u_peak;
uniform float u_look;

float srgb(float v) {
    float a = abs(v);
    return sign(v) * (a <= 0.04045 ? a / 12.92 : pow((a + 0.055) / 1.055, 2.4));
}

float hlg(float v) {
    return v <= 0.5 ? v * v / 3.0 : (exp((v - 0.55991073) / 0.17883277) + 0.28466892) / 12.0;
}

vec3 light_of(vec3 v) {
    if (u_curve < 0.5) {
        return power(v, u_power);
    } else if (u_curve < 1.5) {
        return vec3(srgb(v.r), srgb(v.g), srgb(v.b));
    } else if (u_curve < 2.5) {
        return from_pq(v);
    }
    v = clamp(v, 0.0, 1.0);
    vec3 scene = vec3(hlg(v.r), hlg(v.g), hlg(v.b));
    // How a screen of 1000 cd/m2 shows it.
    return scene * pow(max(dot(scene, vec3(0.2627, 0.678, 0.0593)), 0.000001), 0.2);
}

vec3 convert(vec3 v) {
    if (u_look > 0.5) {
        v = look(v);
    }
    vec3 light = u_matrix * (light_of(v) * u_scale);
    float top = max(light.r, max(light.g, light.b));
    if (top > u_knee) {
        // Bend what is above the knee, so that the most there can be is the most that fits.
        float room = u_room - u_knee;
        float much = (u_peak - u_knee) / room;
        float t = min((top - u_knee) / room, much);
        if (much > 1.0) {
            t = t * (1.0 + t / (much * much)) / (1.0 + t);
        }
        light *= (u_knee + room * t) / top;
    }
    return power(light, 1.0 / 2.2);
}
";

/// For a monitor in HDR mode: from what uwc draws with to PQ with BT.2020's colors.
pub const ENCODE: &str = r"
uniform mat3 u_matrix;
// The light of white (10000 cd/m2 is 1), with what a night light leaves of each color.
uniform vec3 u_white;

vec3 encode(vec3 v) {
    return to_pq(max(u_matrix * (power(v, 2.2) * u_white), 0.0));
}
";

/// For a monitor with a profile: from what uwc draws with to its own numbers.
pub const PROFILE: &str = r"
uniform mat3 u_matrix;

vec3 encode(vec3 v) {
    return look(power(max(u_matrix * power(v, 2.2), 0.0), 1.0 / 2.2));
}
";

/// How to draw a surface that says something about its colors.
#[derive(Clone)]
pub struct Converted {
    /// What it is called on its way to the monitor: it looks different when the conversion does, and another name is
    /// how the damage tracking gets to know.
    pub id: Id,
    pub how: Conversion,
    /// The table of `how`, where the GPU has it.
    pub table: Option<GlesTexture>,
}

/// In a surface's data: its conversions (monitors differ) and their names.
#[derive(Default)]
struct Names(Mutex<Vec<(Id, Conversion)>>);

impl Names {
    fn of(&self, how: &Conversion) -> Id {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((id, _)) = all.iter().find(|(_, h)| h == how) {
            return id.clone();
        }
        // (A game changes its mind now and then, not all the time.)
        if all.len() >= 8 {
            all.remove(0);
        }
        all.push((Id::new(), how.clone()));
        all[all.len() - 1].0.clone()
    }
}

/// The conversions for the surfaces of a window that need one.
#[derive(Default)]
pub struct Colors(Vec<(Id, Converted)>);

impl Colors {
    pub fn of(&self, id: &Id) -> Option<Converted> {
        self.0.iter().find(|(i, _)| i == id).map(|(_, c)| c.clone())
    }
}

impl Uwc {
    /// For drawing `surface` and what is in it on monitor `m`.
    pub fn colors_on(&self, renderer: &mut GlesRenderer, m: usize, surface: &WlSurface) -> Colors {
        let room = if self.captures.drawing { 1.0 } else { self.monitors.get(m).map_or(1.0, |m| m.hdr.room()) };
        self.colors(renderer, surface, room)
    }

    pub fn colors(&self, renderer: &mut GlesRenderer, surface: &WlSurface, room: f64) -> Colors {
        if !self.color.in_use() {
            return Colors::default();
        }
        let mut all = Vec::new();
        described(surface, |s, data, d| {
            if let Some(how) = d.conversion(room) {
                let table = how.table.as_ref().map(|t| t.texture(renderer)).transpose();
                // (Only of a GPU that cannot do OpenGL ES 3: the picture as it is then.)
                let Ok(table) = table.inspect_err(|e| tracing::warn!("an ICC profile: {e}")) else { return };
                let id = data.data_map.get_or_insert_threadsafe(Names::default).of(&how);
                all.push((Id::from_wayland_resource(s), Converted { id, how, table }));
            }
        });
        Colors(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 3], b: [f64; 3], by: f64) {
        assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < by), "{a:?} is not {b:?}");
    }

    #[test]
    fn colors_become_others() {
        // The matrix of ITU-R BT.2087.
        let m = between(Primaries::SRGB, Primaries::BT2020).unwrap();
        close(m[0], [0.6274, 0.3293, 0.0433], 1e-3);
        close(m[1], [0.0691, 0.9195, 0.0114], 1e-3);
        close(m[2], [0.0164, 0.0880, 0.8956], 1e-3);
        for p in [Primaries::PAL_M, Primaries::DCI_P3, Primaries::ADOBE_RGB, Primaries::FILM, Primaries::NTSC] {
            close(apply(&between(p, Primaries::SRGB).unwrap(), [1.0; 3]), [1.0; 3], 1e-6);
        }
        let flat = Primaries([[0.3, 0.3], [0.3, 0.3], [0.3, 0.3], D65]);
        assert!(between(flat, Primaries::SRGB).is_none(), "one color makes no others");
        assert!(between(Primaries([[0.0; 2]; 4]), Primaries::SRGB).is_none());
    }

    #[test]
    fn only_what_is_different_is_converted() {
        let says = |primaries, curve| Description::new(primaries, curve).conversion(1.0);
        assert!(Description::ORDINARY.conversion(1.0).is_none());
        assert!(says(Primaries::SRGB, Curve::Srgb).is_none());
        assert!(says(Primaries::SRGB, Curve::Power(2.4)).is_some());
        assert!(says(Primaries::DISPLAY_P3, Curve::Srgb).is_some());
        let pq = says(Primaries::BT2020, Curve::Pq).unwrap();
        assert!((pq.scale - 49.26).abs() < 0.01 && pq.peak == pq.scale, "{pq:?}");
        let film = Description { max_cll: Some(812), ..Description::new(Primaries::BT2020, Curve::Pq) };
        assert_eq!(film.conversion(1.0).unwrap().peak, 4.0, "it says what is in it");
    }

    #[test]
    fn what_a_monitor_in_hdr_mode_can_have_as_it_is() {
        let hdr10 = || Description::new(Primaries::BT2020, Curve::Pq);
        let is = |d: Description, room| d.conversion(room).unwrap().is_from_light(203.0);
        assert!(is(hdr10(), 4.0) && !is(hdr10(), 1.0));
        assert!(!hdr10().conversion(4.0).unwrap().is_from_light(300.0), "its white is not that of the desktop");
        assert!(is(Description { max_cll: Some(800), ..hdr10() }, 4.0));
        assert!(!is(Description { max_cll: Some(1000), ..hdr10() }, 4.0), "more than there is room for is bent");
        assert!(!is(Description::new(Primaries::DISPLAY_P3, Curve::Pq), 4.0));
        assert!(!is(Description::new(Primaries::BT2020, Curve::Hlg), 4.0));
    }
}
