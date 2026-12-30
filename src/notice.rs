//! Messages uwc shows on the screen itself, for when there is nothing else to show them: what is wrong with the
//! config (or a shader), until it is fixed or clicked away, that a program cannot be started, and the key mode in use.

use std::time::{Duration, Instant};

use smithay::{
    backend::renderer::{
        element::{
            memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
            Kind,
        },
        gles::GlesRenderer,
    },
    reexports::calloop::timer::{TimeoutAction, Timer},
    utils::{Logical, Physical, Point, Rectangle},
};

use crate::{
    render::UwcElement,
    state::Uwc,
    text::{self, Span, Style},
};

/// How long something shows that is only about now.
const BRIEF: Duration = Duration::from_secs(5);

/// Lines of errors shown at most; `uwc -t` has them all.
const MAX_LINES: usize = 12;

const WHITE: [f32; 4] = [1.0; 4];
/// Font px from one line of the binds to the next.
const LINE: i32 = 11;
const GREY: [f32; 4] = [0.7, 0.7, 0.75, 1.0];

#[derive(Default)]
pub struct Notices {
    /// The errors that were clicked away; others are shown again.
    dismissed: Option<String>,
    /// Where the errors were last drawn (global px), to be clicked.
    at: Option<Rectangle<f64, Logical>>,
    errors: Drawn,
    /// Something that went wrong just now, and when it goes away.
    brief: Option<(String, Instant)>,
    brief_drawn: Drawn,
    mode: Drawn,
    /// The list of binds is up (`show-binds`).
    pub binds_shown: bool,
    binds: Drawn,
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

impl Notices {
    /// Put the list of binds away; whether it was there.
    pub fn hide_binds(&mut self) -> bool {
        std::mem::take(&mut self.binds_shown)
    }
}

/// The binds in as many columns as fit in `area` (device px) as large as possible, `px` at most: the text and how
/// large it is.
fn bind_columns(rows: &[(String, String)], area: (f64, f64), px: i32, ink: [f32; 4]) -> (Vec<Vec<Span>>, i32) {
    let wide = |it: &mut dyn Iterator<Item = &String>| it.map(|s| s.chars().count()).max().unwrap_or(0);
    let keys = wide(&mut rows.iter().map(|r| &r.0));
    let what = wide(&mut rows.iter().map(|r| &r.1));
    let gap = 4;
    let fit = |px: i32, what: usize| {
        // Keys, two spaces, what they do, and room before the next column.
        let one = keys + 2 + what;
        let columns = (area.0 / (6 * px) as f64) as usize;
        let lines = ((area.1 / px as f64) as usize / LINE as usize).max(1);
        let n = ((columns + gap) / (one + gap)).max(1).min(rows.len().div_ceil(lines).max(1));
        (n, rows.len().div_ceil(n), rows.len().div_ceil(n) <= lines)
    };
    // Rather cut long commands short than write small.
    let tries = (1..=px).rev().flat_map(|px| [what.min(40), what.min(30), what.min(24)].map(|w| (px, w)));
    let (px, what) = tries.into_iter().find(|(px, w)| fit(*px, *w).2).unwrap_or((1, what.min(24)));
    let (_, high, _) = fit(px, what);
    let lines = (0..high).map(|l| {
        let mut line: Vec<Span> = Vec::new();
        for (k, w) in rows.iter().skip(l).step_by(high) {
            if !line.is_empty() {
                line.push((" ".repeat(gap), WHITE));
            }
            let w = text::shorten(w, what);
            line.push((format!("{k:<keys$}  "), ink));
            line.push((format!("{w:<what$}"), WHITE));
        }
        line
    });
    (lines.collect(), px)
}

impl Uwc {
    /// Everything that is wrong with the config and the shaders and pictures it names.
    fn all_errors(&self) -> Option<String> {
        let shaders = self.shaders.errors.iter().map(|(f, e)| format!("{f}: {e}"));
        let all: Vec<String> = self.config_file.error.iter().cloned().chain(shaders).collect();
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

        if let Some((text, _)) = n.brief.as_ref().filter(|(_, until)| Instant::now() < *until) {
            // (Under the errors, if there are any.)
            let top = n.at.map_or(ay, |r| r.loc.y - self.origin_of(m).y + r.size.h);
            let columns = (((aw - 40.0) * scale) as usize / (6 * px as usize)).clamp(20, 90);
            let (buf, w, _) = n.brief_drawn.get(format!("{px} {columns} {text}"), || {
                let body = text::wrap(text, columns).into_iter().map(|l| vec![(l, WHITE)]).collect();
                let (bg, border) = ([0.07, 0.07, 0.09, 0.96], [0.45, 0.45, 0.5, 1.0]);
                (body, Style { px, pad: 5, leading: 3, frame: 1, bg, border })
            });
            draw(buf, (ax + aw / 2.0) * scale - w as f64 / 2.0, (top + 12.0) * scale);
        }

        if n.binds_shown {
            let mode = self.keys.mode.as_deref();
            let rows = crate::bindlist::lines(&self.config.bind_lines, mode);
            let rows: Vec<_> = rows.into_iter().map(|l| (l.keys, l.what)).collect();
            let area = ((aw - 60.0) * scale, (ah - 80.0) * scale);
            let accent = self.config.deco.focus_color;
            let key = format!("{px} {area:?} {accent:?} {mode:?} {} {}", self.config_file.rev, rows.len());
            let (buf, w, h) = n.binds.get(key, || {
                let bright: [f32; 4] = std::array::from_fn(|i| accent[i] * 0.45 + 0.55);
                let (body, px) = bind_columns(&rows, area, px, bright);
                let style =
                    Style { px, pad: 8, leading: LINE - 7, frame: 1, bg: [0.07, 0.07, 0.09, 0.94], border: accent };
                (body, style)
            });
            draw(buf, (ax + aw / 2.0) * scale - w as f64 / 2.0, (ay + ah / 2.0) * scale - h as f64 / 2.0);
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

    /// Say `text` at the top of the screen, for a few seconds.
    pub fn notice_for_a_moment(&mut self, text: String) {
        if !self.config.show_config_errors {
            return;
        }
        self.notices.brief = Some((text, Instant::now() + BRIEF));
        self.damage();
        let _ = self.loop_handle.insert_source(Timer::from_duration(BRIEF), |_, _, state| {
            // (Unless there is a newer one.)
            if state.notices.brief.take_if(|(_, until)| Instant::now() >= *until).is_some() {
                state.damage();
            }
            TimeoutAction::Drop
        });
    }

    /// What `notice_for_a_moment` said last, if it still shows.
    pub fn notice_now(&self) -> Option<String> {
        self.notices.brief.as_ref().map(|(text, _)| text.clone())
    }

    /// A click on the errors hides them, until there are others.
    /// So does one anywhere with the list of binds.
    pub fn notice_click(&mut self, p: Point<f64, Logical>) -> bool {
        if self.notices.hide_binds() {
            self.damage();
            return true;
        }
        let hit = self.notices.at.is_some_and(|r| r.contains(p));
        if hit {
            self.notices.dismissed = self.all_errors();
            self.notices.at = None;
            self.damage();
        }
        hit
    }
}
