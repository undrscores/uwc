//! Tags: which are in view, how the one in use looks, and going from one to another.

use crate::{
    canvas::{lowest_tag, ALLTAGS, TAGCOUNT},
    state::Uwc,
};

impl Uwc {
    pub fn tagset(&self) -> u32 {
        self.tagset
    }

    /// The look of the tag in view (its own, over the global options).
    pub fn tag_look(&self) -> (crate::config::Color, String) {
        let l = &self.config.tag_looks[lowest_tag(self.tagset)];
        (
            l.root_color.unwrap_or(self.config.root_color),
            l.background_shader.clone().unwrap_or_else(|| self.config.background_shader.clone()),
        )
    }

    pub fn set_tagset(&mut self, tags: u32) {
        self.hints_cancel();
        let tags = tags & ALLTAGS;
        if tags == 0 {
            return;
        }
        let idle = !self.anim_running();
        let was: Vec<bool> = self.clients.iter().map(|c| self.visible(c)).collect();
        if self.monitors.is_empty() {
            return;
        }
        if self.tagset != tags {
            // Without zoom a tag is not left zoomed out.
            if !self.config.zoom {
                let tagset = self.tagset;
                for m in &mut self.monitors {
                    if let Some(before) = m.overview.take() {
                        *m.viewport_mut(tagset) = before;
                    }
                }
                self.zoom_option();
            }
            self.prev_tagset = self.tagset;
            self.tagset = tags;
            for m in &mut self.monitors {
                m.overview = None;
            }
            self.run_hook(crate::hooks::Hook::TagChange, None);
        }
        // Windows that just came into view fade in.
        if self.config.tag_ms > 0.0 {
            let now: Vec<bool> = self.clients.iter().map(|c| self.visible(c)).collect();
            let mut any = false;
            for ((c, was), now) in self.clients.iter_mut().zip(was).zip(now) {
                if now && !was {
                    c.fx.alpha = 0.0;
                    c.fx.fade_ms = self.config.tag_ms;
                    any = true;
                }
            }
            if any && idle {
                self.begin_anim();
            }
        }
        // Keyboard focus follows the tag: keep it if still visible, else take the top window.
        let keep = self.focus.and_then(|id| self.client_index(id)).is_some_and(|i| self.visible(&self.clients[i]));
        if !keep {
            let top = self.topmost(None);
            self.focus_client(top);
        }
        self.refresh_pointer();
        self.damage();
    }

    pub fn send_to_tag(&mut self, tag: usize) {
        if let Some(id) = self.focus {
            self.send_window(id, tag);
        }
    }

    /// View the next tag (`by` 1) or the one before (-1), round the end; `used`: only the ones with windows.
    pub fn cycle_tag(&mut self, by: i32, used: bool) {
        let now = lowest_tag(self.tagset()) as i32;
        let n = TAGCOUNT as i32;
        let windows =
            |t: i32| self.clients.iter().any(|c| c.mapped && !c.widget && c.pin.is_none() && c.tags & (1 << t) != 0);
        let next = (1..n).map(|k| (now + by * k).rem_euclid(n)).find(|&t| !used || windows(t));
        if let Some(t) = next {
            self.set_tagset(1 << t);
        }
    }
}
