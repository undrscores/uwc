//! Going to another window by when it was last used, as Alt+Tab does: hold the modifier, step through the windows,
//! let go. They are shown as live previews in the middle of the screen, from every tag (or only the ones in view:
//! `switcher-windows`), the one before this first. A quick tap goes there without showing anything.
//!
//! The canvas and the keyboard focus stay as they are until the modifier is let go, so looking does not move the
//! view. Escape leaves everything as it was, the arrow keys step too, and a click picks a window.

use std::{collections::HashMap, time::Instant};

use smithay::{
    backend::renderer::{
        element::{
            memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
            solid::SolidColorRenderElement,
            utils::RescaleRenderElement,
            Id, Kind,
        },
        gles::GlesRenderer,
    },
    utils::{Logical, Physical, Point, Rectangle, Scale},
};

use crate::{
    config::Mods,
    deco::{Paint, RoundedElement, ShaderElement, Shaders},
    render::UwcElement,
    state::Uwc,
    text::{self, Style},
};

type Rect = Rectangle<f64, Logical>;

/// Around the previews and between them, logical px.
const PAD: f64 = 12.0;

/// Which windows are offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    All,
    Tag,
}

/// A key while the switcher is up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchKey {
    /// This many windows on (negative: back).
    Step(i32),
    Go,
    Cancel,
}

pub struct Switcher {
    /// The windows, last used first.
    pub ids: Vec<u32>,
    pub at: usize,
    /// Letting go of one of these goes to the window.
    hold: Mods,
    since: Instant,
    /// Where the previews were last drawn (global px), to be clicked.
    tiles: Vec<(u32, Rect)>,
    /// The names, as drawn for a key that says how.
    names: HashMap<u32, (String, MemoryRenderBuffer, i32, i32)>,
    panel: Id,
    frame: Id,
}

/// Cells of size `cell` for `n` things in the middle of `area`, with number `at` among them: the panel around them,
/// and the first thing shown with the cells from there. What does not fit is on other pages.
fn grid(n: usize, at: usize, cell: (f64, f64), area: Rect) -> (Rect, usize, Vec<Rect>) {
    let fit = |space: f64, one: f64| (((space - 2.0 * PAD) / one) as usize).max(1);
    let (cols, rows) = (fit(area.size.w * 0.95, cell.0), fit(area.size.h * 0.95, cell.1));
    let first = at / (cols * rows) * (cols * rows);
    let shown = (n - first).min(cols * rows);
    let (cols, rows) = (cols.min(shown), shown.div_ceil(cols));
    let size = (cols as f64 * cell.0 + 2.0 * PAD, rows as f64 * cell.1 + 2.0 * PAD);
    let mid = (area.loc.x + area.size.w / 2.0, area.loc.y + area.size.h / 2.0);
    let panel = Rect::new((mid.0 - size.0 / 2.0, mid.1 - size.1 / 2.0).into(), size.into());
    let cells = (0..shown).map(|i| {
        // The last row may be shorter: it is in the middle too.
        let in_row = if i / cols == rows - 1 { shown - (rows - 1) * cols } else { cols };
        let x = mid.0 - in_row as f64 * cell.0 / 2.0 + (i % cols) as f64 * cell.0;
        Rect::new((x, panel.loc.y + PAD + (i / cols) as f64 * cell.1).into(), cell.into())
    });
    (panel, first, cells.collect())
}

impl Uwc {
    /// `switch-windows`: step on to the window used before (`by` 1) or the other way round (-1). `hold` are the
    /// modifiers that keep the switcher up; without any it goes there at once.
    pub fn switch_windows(&mut self, by: i32, hold: Option<Mods>) {
        if self.switcher.is_some() {
            return self.switch_key(SwitchKey::Step(by));
        }
        if self.is_locked() || self.drag.what.is_some() {
            return;
        }
        self.hints_cancel();
        let tag_only = self.config.switcher_windows == Offer::Tag;
        let offered = self
            .clients
            .iter()
            .filter(|c| c.mapped && !c.widget && (!tag_only || c.pin.is_some() || c.tags & self.tagset != 0));
        let mut ids: Vec<(u64, u32)> = offered.map(|c| (c.used, c.id)).collect();
        ids.sort_by_key(|k| std::cmp::Reverse(*k));
        let ids: Vec<u32> = ids.into_iter().map(|(_, id)| id).collect();
        // Nothing focused: the last one used is the first to go to, instead of the second.
        let here = ids.first().is_some_and(|id| self.focus == Some(*id));
        if ids.is_empty() || (here && ids.len() == 1) {
            return;
        }
        let hold = hold.map(|m| Mods { shift: false, ..m }).filter(|m| *m != Mods::default());
        let at = if here { by.rem_euclid(ids.len() as i32) as usize } else { 0 };
        self.switcher = Some(Switcher {
            ids,
            at,
            hold: hold.unwrap_or_default(),
            since: Instant::now(),
            tiles: Vec::new(),
            names: HashMap::new(),
            panel: Id::new(),
            frame: Id::new(),
        });
        if hold.is_none() {
            self.switch_key(SwitchKey::Go);
        }
        self.damage();
    }

    pub fn switch_key(&mut self, key: SwitchKey) {
        let Some(s) = &mut self.switcher else { return };
        match key {
            SwitchKey::Step(by) => s.at = (s.at as i32 + by).rem_euclid(s.ids.len() as i32) as usize,
            SwitchKey::Go => {
                let id = s.ids[s.at];
                self.switcher = None;
                self.go_to(id);
            }
            SwitchKey::Cancel => self.switcher = None,
        }
        self.damage();
    }

    /// The modifiers changed: letting go goes to the window.
    pub fn switch_held(&mut self, m: Mods) {
        let Some(h) = self.switcher.as_ref().map(|s| s.hold) else { return };
        if (h.logo && !m.logo) || (h.alt && !m.alt) || (h.ctrl && !m.ctrl) {
            self.switch_key(SwitchKey::Go);
        }
    }

    /// A press at `p` (global px) while the switcher is up: on a preview it goes there, elsewhere it does nothing.
    pub fn switch_click(&mut self, p: Point<f64, Logical>) -> bool {
        let Some(s) = &mut self.switcher else { return false };
        if let Some(i) =
            s.tiles.iter().find(|(_, r)| r.contains(p)).and_then(|(id, _)| s.ids.iter().position(|x| x == id))
        {
            s.at = i;
            self.switch_key(SwitchKey::Go);
        }
        true
    }

    /// Window `id` is gone.
    pub fn switch_forget(&mut self, id: u32) {
        let Some(s) = &mut self.switcher else { return };
        let Some(i) = s.ids.iter().position(|x| *x == id) else { return };
        s.ids.remove(i);
        if s.at > i || s.at == s.ids.len() {
            s.at = s.at.saturating_sub(1);
        }
        if s.ids.is_empty() {
            self.switcher = None;
        }
        self.damage();
    }

    /// The switcher on the monitor in use, topmost first.
    pub fn switcher_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: Option<&Shaders>,
        m: usize,
        scale: f64,
    ) -> Vec<UwcElement> {
        if m != self.cur {
            return Vec::new();
        }
        let Some(mut s) = self.switcher.take() else { return Vec::new() };
        let mut out = Vec::new();
        if s.since.elapsed().as_secs_f64() * 1000.0 < self.config.switcher_delay_ms {
            // Nothing for a quick tap; look again next frame.
            self.animating = true;
            self.switcher = Some(s);
            return out;
        }
        let (ax, ay, aw, ah) = self.work_area_of(m);
        let origin = self.origin_of(m);
        let px = ((self.config.message_scale * scale).round() as i32).max(1);
        let high = self.config.switcher_preview_size;
        let (bw, bh) = (high * 1.6, high);
        let name_h = 7.0 * px as f64 / scale;
        let cell = (bw + 2.0 * PAD, bh + name_h + 2.5 * PAD);
        let (panel, first, cells) = grid(s.ids.len(), s.at, cell, Rect::new((ax, ay).into(), (aw, ah).into()));
        let radius = self.config.deco.corner_radius.min(24.0);
        let focus = self.config.deco.focus_color;
        let phys = |r: Rect| -> Rectangle<f64, Physical> {
            Rectangle::new((r.loc.x * scale, r.loc.y * scale).into(), (r.size.w * scale, r.size.h * scale).into())
        };
        let commit = self.deco_commit;
        let fill = |id: &Id, r: Rect, width: f64, c: [f32; 4]| -> UwcElement {
            let geo = phys(r).to_i32_round();
            match shaders {
                Some(sh) => {
                    let paint = Paint::Solid(c);
                    ShaderElement::rounded_box(sh, id, commit, geo, radius * scale, width * scale, &paint).into()
                }
                None => {
                    let c = [c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]];
                    SolidColorRenderElement::new(id.clone(), geo, commit, c, Kind::Unspecified).into()
                }
            }
        };
        s.tiles.clear();
        for (n, cell) in cells.iter().enumerate() {
            let id = s.ids[first + n];
            let Some(i) = self.client_index(id) else { continue };
            let c = &self.clients[i];
            s.tiles.push((id, Rect::new(cell.loc + origin, cell.size)));
            // Its name, as much of it as fits.
            let columns = ((bw * scale) as usize / (6 * px as usize)).max(4);
            let title = text::plain(&if c.title().is_empty() { c.app_id() } else { c.title() });
            let title = text::shorten(&title, columns);
            let picked = first + n == s.at;
            let key = format!("{px} {picked} {title}");
            if s.names.get(&id).is_none_or(|(k, ..)| *k != key) {
                let ink = if picked { [1.0; 4] } else { [0.72, 0.72, 0.76, 1.0] };
                let style = Style { px, pad: 0, leading: 0, frame: 0, bg: [0.0; 4], border: [0.0; 4] };
                let (buf, w, h) = text::buffer(&[vec![(title, ink)]], &style);
                s.names.insert(id, (key, buf, w, h));
            }
            let (_, buf, w, h) = &s.names[&id];
            let at = Point::<f64, Physical>::from((
                ((cell.loc.x + cell.size.w / 2.0) * scale - *w as f64 / 2.0).round(),
                ((cell.loc.y + cell.size.h - PAD) * scale - *h as f64).round(),
            ));
            let name =
                MemoryRenderBufferRenderElement::from_buffer(renderer, at, buf, None, None, None, Kind::Unspecified);
            out.extend(name.ok().map(UwcElement::from));
            // The window itself, in the middle of its box, never larger than life.
            let size = c.size().to_f64();
            let z = (bw / size.w.max(1.0)).min(bh / size.h.max(1.0)).min(1.0);
            let shown = Rect::new(
                (cell.loc.x + (cell.size.w - size.w * z) / 2.0, cell.loc.y + PAD + (bh - size.h * z) / 2.0).into(),
                (size.w * z, size.h * z).into(),
            );
            let content = phys(shown);
            let (g, k) = (c.geo_loc(), z * scale);
            let from: Point<i32, Physical> =
                Point::<f64, Physical>::from((content.loc.x - g.x as f64 * k, content.loc.y - g.y as f64 * k))
                    .to_i32_round();
            let deco = self.deco_for(c);
            let corner = deco.corner_radius.min(radius) * k;
            if self.captures.drawing && deco.hide_from_capture {
                out.push(crate::render::black_box(shaders, &c.deco_ids[1], commit, content, corner));
                continue;
            }
            let colors = c.surface().map(|s| self.colors_on(renderer, m, &s)).unwrap_or_default();
            for e in c.render_content(renderer, from, scale, 1.0) {
                let e = RescaleRenderElement::from_element(e, from, z);
                out.push(RoundedElement::wrap(e, shaders, &colors, content, corner, Scale::from(scale)));
            }
        }
        if let Some(cell) = cells.get(s.at - first) {
            // Without shaders there are no rings, so it is filled.
            out.push(fill(&s.frame, *cell, 3.0, focus));
        }
        out.push(fill(&s.panel, panel, 0.0, [0.07, 0.07, 0.09, 0.92]));
        self.switcher = Some(s);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_previews_fill_rows_and_then_pages() {
        let area = Rect::new((0.0, 30.0).into(), (1000.0, 600.0).into());
        // 4 across (950 - 24 over 200), 2 down (570 - 24 over 200).
        let g = |n, at| grid(n, at, (200.0, 200.0), area);
        let (panel, first, cells) = g(3, 0);
        assert_eq!((first, cells.len()), (0, 3));
        assert_eq!((panel.loc.x, panel.loc.y, panel.size.w, panel.size.h), (188.0, 218.0, 624.0, 224.0));
        assert_eq!((cells[0].loc.x, cells[0].loc.y), (200.0, 230.0));
        // A second row, shorter and in the middle.
        let (panel, _, cells) = g(6, 5);
        assert_eq!((panel.size.w, panel.size.h), (824.0, 424.0));
        assert_eq!((cells[4].loc.x, cells[5].loc.x), (300.0, 500.0));
        assert_eq!(cells[4].loc.y, cells[0].loc.y + 200.0);
        // More than fit: the page with the picked one.
        let (_, first, cells) = g(20, 9);
        assert_eq!((first, cells.len()), (8, 8));
        let (_, first, cells) = g(20, 19);
        assert_eq!((first, cells.len()), (16, 4));
        // A screen too small for even one.
        assert_eq!(grid(2, 1, (2000.0, 2000.0), area).2.len(), 1);
    }
}
