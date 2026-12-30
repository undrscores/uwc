//! Zoomed out far (`title-below-zoom`) nobody can read what is in a window: each then says what it is, in letters that
//! do not shrink with the canvas.

use std::cell::RefCell;

use smithay::{
    backend::renderer::{
        element::{
            memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
            Kind,
        },
        gles::GlesRenderer,
    },
    utils::{Physical, Rectangle},
};

use crate::{
    client::Client,
    render::UwcElement,
    state::Uwc,
    text::{self, Style},
};

/// A title may stick out of a small window up to this many letters.
const FEWEST: usize = 12;

/// The last one drawn for a window, kept while it stays the same.
#[derive(Default)]
pub struct Title(RefCell<Option<(Key, MemoryRenderBuffer, i32, i32)>>);

#[derive(PartialEq)]
struct Key {
    text: String,
    px: i32,
    colors: ([f32; 4], [f32; 4]),
}

/// How much of the titles is to be seen at `zoom` when they start below `below`: they come in over the first tenth.
pub fn shown(zoom: f64, below: f64) -> f64 {
    if below <= 0.0 {
        return 0.0;
    }
    ((below - zoom) / (below * 0.1)).clamp(0.0, 1.0)
}

/// What a window is called, in at most `columns` letters: its title, or its program if it has none.
pub fn name(title: &str, app_id: &str, columns: usize) -> String {
    let title = text::plain(title);
    let name = if title.trim().is_empty() { text::plain(app_id) } else { title };
    text::shorten(name.trim(), columns)
}

impl Uwc {
    /// The title over window `c`, whose content is at `content` on monitor `m`.
    pub fn title_element(
        &self,
        renderer: &mut GlesRenderer,
        c: &Client,
        m: usize,
        content: Rectangle<f64, Physical>,
        scale: f64,
    ) -> Option<UwcElement> {
        let alpha = shown(self.viewport_of(m).zoom, self.config.title_below_zoom) * c.fx.alpha;
        if alpha <= 0.0 || c.widget {
            return None;
        }
        // In the middle of the part of the window that is on the screen.
        let (w, h) = self.screen_size_of(m);
        let seen = content.intersection(Rectangle::from_size((w * scale, h * scale).into()))?;
        let px = ((self.config.title_scale * scale).round() as i32).max(1);
        let columns = (seen.size.w / (6 * px) as f64) as usize;
        let colors = if self.focus == Some(c.id) {
            self.label_colors()
        } else {
            ([0.08, 0.08, 0.1, 0.85], [1.0, 1.0, 1.0, 1.0])
        };
        let key = Key { text: name(&c.title(), &c.app_id(), columns.saturating_sub(1).max(FEWEST)), px, colors };
        if key.text.is_empty() {
            return None;
        }
        let mut last = c.title_drawn.0.borrow_mut();
        if last.as_ref().is_none_or(|l| l.0 != key) {
            let style = Style { px, pad: 3, leading: 0, frame: 0, bg: colors.0, border: colors.0 };
            let (buffer, w, h) = text::buffer(&[vec![(key.text.clone(), colors.1)]], &style);
            *last = Some((key, buffer, w, h));
        }
        let (_, buffer, w, h) = last.as_ref()?;
        let at = seen.loc + (seen.size - (*w as f64, *h as f64).into()).to_point().downscale(2.0);
        let e = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            at.to_i32_round::<i32>().to_f64(),
            buffer,
            Some(alpha as f32),
            None,
            None,
            Kind::Unspecified,
        );
        e.ok().map(UwcElement::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_come_in_below_the_zoom() {
        assert_eq!([shown(1.0, 0.5), shown(0.5, 0.5), shown(0.44, 0.5), shown(0.01, 0.5)], [0.0, 0.0, 1.0, 1.0]);
        assert!((shown(0.475, 0.5) - 0.5).abs() < 1e-9);
        assert_eq!(shown(0.01, 0.0), 0.0, "off");
    }

    #[test]
    fn a_window_is_called_by_its_title_or_its_program() {
        assert_eq!(name("Inbox - Mail", "mail", 20), "Inbox - Mail");
        assert_eq!(name("Inbox - Mail", "mail", 8), "Inbox...");
        assert_eq!(name(" ", "org.mail", 20), "org.mail");
        assert_eq!(name("", "", 20), "");
    }
}
