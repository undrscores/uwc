//! What lies behind the canvas and moves with it: the grid (`background-grid`), and the user's own shader
//! (`background-shader`). Neither has a surface that says when it changed, so each remembers per monitor what it was
//! drawn for and counts up when that is something else.

use std::collections::HashMap;

use smithay::{
    backend::renderer::{element::Id, gles::GlesPixelProgram, utils::CommitCounter},
    utils::{Physical, Rectangle, Size},
};

use crate::{
    config::Color,
    deco::{ShaderElement, Shaders},
    render::UwcElement,
    state::Uwc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grid {
    None,
    Dots,
    Crosses,
    Lines,
}

/// The points of the grid are never closer together than this on the screen (px): zoomed out, every second one goes,
/// then every second one of those, and so on.
const CLOSEST: f64 = 24.0;

pub const GRID: &str = r"
uniform float alpha;
uniform vec2 size;
varying vec2 v_coords;
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

uniform vec4 u_color;
uniform vec2 u_offset;       // from a point of the grid to the top left corner
uniform float u_cell;        // from one point to the next
uniform float u_kind;        // 0 dots, 1 crosses, 2 lines
uniform float u_px;          // output px per logical px

float line(float d) {
    return clamp(0.5 * u_px + 0.5 - d, 0.0, 1.0);
}

void main() {
    // (Half a pixel less, so that a line of one px fills one instead of half of two.)
    vec2 p = v_coords * size - vec2(0.5) + u_offset + vec2(0.5 * u_cell);
    vec2 d = abs(mod(p, u_cell) - vec2(0.5 * u_cell));
    float a;
    if (u_kind < 0.5) {
        a = clamp(1.25 * u_px + 0.5 - length(d), 0.0, 1.0);
    } else if (u_kind < 1.5) {
        float arm = 4.0 * u_px;
        a = max(line(d.x) * clamp(arm + 0.5 - d.y, 0.0, 1.0), line(d.y) * clamp(arm + 0.5 - d.x, 0.0, 1.0));
    } else {
        a = max(line(d.x), line(d.y));
    }
    a *= u_color.a * alpha;
    gl_FragColor = vec4(u_color.rgb * a, a);
}
";

/// What decides how the grid or the shader looks on a monitor.
#[derive(Debug, Clone, PartialEq)]
struct Look {
    view: (f64, f64, f64),
    size: Size<i32, Physical>,
    /// The grid, its spacing on the canvas and its color.
    grid: Option<(Grid, f64, Color)>,
    /// The shader's file, and which reading of the config: saving the file reads that again.
    shader: Option<(String, u32)>,
}

#[derive(Default)]
pub struct Backdrop {
    ids: Option<[Id; 2]>,
    /// By monitor and which of the two it is.
    drawn: HashMap<(usize, usize), (Look, CommitCounter)>,
}

impl Backdrop {
    /// The id and the commit of the shader (0) or the grid (1) on monitor `m`, to be drawn like `look`.
    fn stamp(&mut self, m: usize, which: usize, look: Look, changed: bool) -> (Id, CommitCounter) {
        let (was, commit) = self.drawn.entry((m, which)).or_insert_with(|| (look.clone(), CommitCounter::default()));
        if changed || *was != look {
            commit.increment();
            *was = look;
        }
        (self.ids.get_or_insert_with(|| [Id::new(), Id::new()])[which].clone(), *commit)
    }
}

/// The spacing of the grid on the canvas at `zoom` (px of the screen per canvas px).
fn spacing(size: f64, zoom: f64) -> f64 {
    let mut cell = size.max(1.0);
    while cell * zoom < CLOSEST && cell < 1e9 {
        cell *= 2.0;
    }
    cell
}

impl Uwc {
    fn backdrop_look(&self, m: usize, scale: f64) -> Look {
        let vp = self.viewport_of(m);
        let (w, h) = self.screen_size_of(m);
        let size = Size::from(((w * scale).round() as i32, (h * scale).round() as i32));
        Look { view: (vp.x, vp.y, vp.zoom * scale), size, grid: None, shader: None }
    }

    /// The grid on monitor `m`.
    pub fn grid_element(&mut self, shaders: Option<&Shaders>, m: usize, scale: f64) -> Option<UwcElement> {
        let kind = self.config.background_grid;
        let color = self.config.background_grid_color;
        let program = shaders?.grid.as_ref().filter(|_| kind != Grid::None && color[3] > 0.0)?;
        let mut look = self.backdrop_look(m, scale);
        let cell = spacing(self.config.background_grid_size, look.view.2 / scale);
        look.grid = Some((kind, cell, color));
        let (x, y, zoom) = look.view;
        let geo = Rectangle::from_size(look.size);
        let (id, commit) = self.backdrop.stamp(m, 1, look, false);
        // Worked out here, where numbers are exact however far out on the canvas this is.
        let offset = (x.rem_euclid(cell) * zoom, y.rem_euclid(cell) * zoom);
        let kind = match kind {
            Grid::None | Grid::Dots => 0.0,
            Grid::Crosses => 1.0,
            Grid::Lines => 2.0,
        };
        Some(ShaderElement::grid(program, id, commit, geo, color, offset, cell * zoom, kind, scale).into())
    }

    /// The user's shader on monitor `m`; `animated`: it looks different in every frame.
    pub fn background_element(
        &mut self,
        program: &GlesPixelProgram,
        animated: bool,
        m: usize,
        scale: f64,
    ) -> UwcElement {
        let mut look = self.backdrop_look(m, scale);
        look.shader = Some((self.tag_look().1, self.config_file.rev));
        let (x, y, zoom) = look.view;
        let geo = Rectangle::from_size(look.size);
        let (id, commit) = self.backdrop.stamp(m, 0, look, animated);
        let time = self.start_time.elapsed().as_secs_f64();
        ShaderElement::user_background(program, id, commit, geo, time, (x, y), zoom).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grid_gets_no_denser_when_zoomed_out() {
        assert_eq!(spacing(48.0, 1.0), 48.0);
        assert_eq!(spacing(48.0, 4.0), 48.0, "nor sparser when zoomed in");
        assert_eq!(spacing(48.0, 0.5), 48.0);
        assert_eq!(spacing(48.0, 0.4), 96.0);
        assert_eq!(spacing(48.0, 0.05), 768.0);
        assert!(spacing(1.0, 1e-30).is_finite());
    }
}
