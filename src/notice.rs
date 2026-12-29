//! Messages uwc shows on the screen itself, for when there is nothing else to show them: what is wrong with the
//! config (or a shader), until it is fixed or clicked away, and the key mode in use.

use smithay::{
    backend::renderer::{
        element::{
            memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
            Kind,
        },
        gles::GlesRenderer,
    },
    utils::{Logical, Physical, Point, Rectangle},
};

use crate::{
    render::UwcElement,
    state::Uwc,
    text::{self, Span, Style},
};

/// Lines of errors shown at most; `uwc -t` has them all.
const MAX_LINES: usize = 12;

const WHITE: [f32; 4] = [1.0; 4];
const GREY: [f32; 4] = [0.7, 0.7, 0.75, 1.0];

#[derive(Default)]
pub struct Notices {
    /// The errors that were clicked away; others are shown again.
    dismissed: Option<String>,
    /// Where the errors were last drawn (global px), to be clicked.
    at: Option<Rectangle<f64, Logical>>,
    errors: Drawn,
    mode: Drawn,
}

/// The last text drawn, kept while it stays the same.
#[derive(Default)]
struct Drawn(Option<(String, MemoryRenderBuffer, i32, i32)>);

impl Drawn {
    fn get(&mut self, key: String, make: impl FnOnce() -> (Vec<Vec<Span>>, Style)) -> (&MemoryRenderBuffer, i32, i32) {
        if self.0.as_ref().is_none_or(|(k, ..)| *k != key) {
            let (lines, style) = make();
            let (buf, w, h) = text::buffer(&lines, &style);
            self.0 = Some((key, buf, w, h));
        }
        let (_, buf, w, h) = self.0.as_ref().unwrap();
        (buf, *w, *h)
    }
}

impl Uwc {
    /// Everything that is wrong with the config and the shaders it names.
    fn all_errors(&self) -> Option<String> {
        let shaders = self.shader_errors.iter().map(|(f, e)| format!("shader {f}: {e}"));
        let all: Vec<String> = self.config_error.iter().cloned().chain(shaders).collect();
        Some(all.join("\n")).filter(|e| !e.is_empty())
    }

    /// The messages, on the monitor the pointer is on.
    pub fn notice_elements(&mut self, renderer: &mut GlesRenderer, m: usize, scale: f64) -> Vec<UwcElement> {
        if m != self.cur {
            return Vec::new();
        }
        let mut n = std::mem::take(&mut self.notices);
        let mut out = Vec::new();
        let (ax, ay, aw, ah) = self.work_area_of(m);
        let px = ((self.config.message_scale * scale).round() as i32).max(1);
        let mut draw = |buf: &MemoryRenderBuffer, x: f64, y: f64| {
            let at = Point::<f64, Physical>::from((x.round(), y.round()));
            let e =
                MemoryRenderBufferRenderElement::from_buffer(renderer, at, buf, None, None, None, Kind::Unspecified);
            out.extend(e.ok().map(UwcElement::from));
        };

        n.at = None;
        let errors = self.all_errors().filter(|e| self.config.show_config_errors && n.dismissed.as_ref() != Some(e));
        if let Some(errors) = errors {
            // A readable width: at most 90 characters, and what fits.
            let columns = (((aw - 40.0) * scale) as usize / (6 * px as usize)).clamp(20, 90);
            let (buf, w, h) = n.errors.get(format!("{px} {columns} {errors}"), || {
                let mut body: Vec<Vec<Span>> = vec![vec![("The config has errors".into(), WHITE)]];
                let lines = text::wrap(&errors, columns);
                let more = lines.len().saturating_sub(MAX_LINES);
                body.extend(lines.into_iter().take(MAX_LINES).map(|l| vec![(l, WHITE)]));
                let more = if more > 0 { format!("{more} more lines: uwc -t. ") } else { String::new() };
                body.push(vec![(format!("{more}Click to hide."), GREY)]);
                let (bg, border) = ([0.17, 0.07, 0.09, 0.96], [0.9, 0.25, 0.3, 1.0]);
                (body, Style { px, pad: 5, leading: 3, frame: 1, bg, border })
            });
            let (x, y) = ((ax + aw / 2.0) * scale - w as f64 / 2.0, (ay + 12.0) * scale);
            draw(buf, x, y);
            let r = Rectangle::new((x / scale, y / scale).into(), (w as f64 / scale, h as f64 / scale).into());
            n.at = Some(Rectangle::new(r.loc + self.origin_of(m), r.size));
        }

        if let Some(mode) = self.keys.mode.as_ref().filter(|_| self.config.show_key_mode) {
            let (bg, fg) = self.label_colors();
            let (buf, w, h) = n.mode.get(format!("{px} {bg:?} {mode}"), || {
                (vec![vec![(mode.clone(), fg)]], Style { px, pad: 4, leading: 0, frame: 0, bg, border: bg })
            });
            draw(buf, (ax + aw / 2.0) * scale - w as f64 / 2.0, (ay + ah - 12.0) * scale - h as f64);
        }
        self.notices = n;
        out
    }

    /// A click on the errors hides them, until there are others.
    pub fn notice_click(&mut self, p: Point<f64, Logical>) -> bool {
        let hit = self.notices.at.is_some_and(|r| r.contains(p));
        if hit {
            self.notices.dismissed = self.all_errors();
            self.notices.at = None;
            self.damage();
        }
        hit
    }
}
