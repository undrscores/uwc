//! Maximizing: a window fills what its monitor shows of the canvas now, minus the bars, and goes back to
//! where it was afterwards. It stays a window on the canvas (the view can move away from it), unlike a
//! fullscreen one. Moving or resizing it makes it an ordinary window again.

use smithay::{
    output::Output,
    reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State,
    utils::{Logical, Point, Rectangle, Size},
};

use crate::{
    canvas::{Area, Viewport},
    client::Shell,
    resize::Anchor,
    state::Uwc,
};

type P = Point<f64, Logical>;

/// What a maximized window goes back to.
#[derive(Debug, Clone, PartialEq)]
pub struct Maximized {
    /// Its position (canvas px, or screen px when pinned); without a size, where its centre goes.
    pub at: P,
    /// None: it never had another size, so the client picks one.
    pub size: Option<Size<i32, Logical>>,
    /// What it was fitted to, to do it again when a bar comes or goes; None = not known (session restore).
    fit: Option<Fit>,
}

#[derive(Debug, Clone, PartialEq)]
struct Fit {
    /// Which monitor. (Not its number: another one may have that when one goes.)
    output: Option<Output>,
    tagset: u32,
    view: Viewport,
    area: Area,
}

impl Maximized {
    pub fn new(at: P, size: Option<Size<i32, Logical>>) -> Maximized {
        Maximized { at, size, fit: None }
    }
}

impl Uwc {
    fn fit_of(&self, mon: usize, tagset: u32) -> Fit {
        let view = self.monitors.get(mon).map(|m| m.target_viewport(tagset)).unwrap_or_default();
        Fit { output: self.output_of(mon), tagset, view, area: self.work_area_of(mon) }
    }

    /// Position and size that make window `i` fill `fit`, inside its own border and `maximize-gap`.
    fn fill(&self, i: usize, fit: &Fit, scale: f64) -> (P, Size<i32, Logical>) {
        let c = &self.clients[i];
        let (ax, ay, aw, ah) = fit.area;
        let (at, z) = if c.pin.is_some() || c.open.pinned && !c.ever_mapped {
            ((ax, ay), 1.0)
        } else {
            (fit.view.screen_to_canvas((ax, ay)), fit.view.zoom.max(1e-6))
        };
        let inset = self.deco_for(c).border_width as f64 + self.config.maximize_gap;
        let side = |len: f64| (((len / z - 2.0 * inset) / scale.max(1e-6)).round() as i32).max(50);
        let strip = self.tab_strip(c);
        let size = (side(aw), (side(ah) - strip.round() as i32).max(30));
        ((at.0 + inset, at.1 + inset + strip * scale).into(), size.into())
    }

    /// The size a window that opens maximized on `tagset` is told first.
    pub fn maximized_open_size(&self, i: usize, tagset: u32, scale: f64) -> Size<i32, Logical> {
        self.fill(i, &self.fit_of(self.cur, tagset), scale).1
    }

    /// Window `i` maps maximized: `size` is what it goes back to, if anyone said.
    pub fn map_maximized(&mut self, i: usize, size: Option<(i32, i32)>) {
        let fit = self.fit_of(self.cur, self.clients[i].tags);
        let scale = self.clients[i].scale;
        let (at, full) = self.fill(i, &fit, scale);
        let centre = (at.x + full.w as f64 * scale / 2.0, at.y + full.h as f64 * scale / 2.0);
        let back = match size {
            Some((w, h)) => (centre.0 - w as f64 * scale / 2.0, centre.1 - h as f64 * scale / 2.0),
            None => centre,
        };
        let c = &mut self.clients[i];
        c.maximized = Some(Maximized { at: back.into(), size: size.map(Into::into), fit: Some(fit) });
        match &mut c.pin {
            Some(p) => *p = at,
            None => c.canvas = at,
        }
    }

    /// Fill the view with a window, or put it back as it was. Fullscreen windows stay as they are, and so do
    /// windows that have one size only.
    pub fn set_maximized(&mut self, id: u32, on: bool) {
        let Some(i) = self.client_index(id) else { return };
        let c = &self.clients[i];
        if c.fullscreen || !c.mapped || c.maximized.is_some() == on || (on && c.fixed_size()) {
            // The client has to hear back all the same.
            if let Some(t) = self.clients[i].toplevel().filter(|t| t.is_initial_configure_sent()) {
                t.send_configure();
            }
            return;
        }
        if on {
            let at = c.pin.unwrap_or(c.canvas);
            let size = Some(c.size()).filter(|s| s.w > 0 && s.h > 0);
            let fit = self.fit_of(self.mon_of(c), self.tagset);
            let scale = c.scale;
            // Before working out its size: a rule for maximized windows may take its border away.
            self.clients[i].maximized = Some(Maximized { at, size, fit: Some(fit.clone()) });
            let (to, full) = self.fill(i, &fit, scale);
            self.tell_maximized(i, true, Some(full), to);
            self.glide_to(id, to);
            self.focus_client(Some(id));
        } else {
            let Some(back) = self.clients[i].maximized.take() else { return };
            self.tell_maximized(i, false, back.size, back.at);
            match back.size {
                Some(_) => self.glide_to(id, back.at),
                // Its size comes with its next frame: put its middle there then.
                None => self.clients[i].anchor = Some(Anchor::centre(back.at)),
            }
        }
        self.retile_all();
        self.refresh_pointer();
        self.damage();
    }

    /// A bar came or went, or a monitor changed: windows that still fill their view fill what it is now.
    pub fn refit_maximized(&mut self) {
        for i in 0..self.clients.len() {
            let c = &self.clients[i];
            let fit = c.maximized.as_ref().and_then(|m| m.fit.as_ref()).filter(|_| c.mapped && !c.fullscreen);
            let Some(fit) = fit else { continue };
            // (One that is gone may come back.)
            let Some(mon) = fit.output.as_ref().and_then(|o| self.mon_by_output(o)) else { continue };
            let now = self.fit_of(mon, fit.tagset);
            // Only the room changed, not the view: a window that was panned away from stays as it is.
            if now.area == fit.area || now.view != fit.view {
                continue;
            }
            if let Some(m) = &mut self.clients[i].maximized {
                m.fit = Some(now);
            }
            self.refill(i);
        }
    }

    /// If it is maximized, fill the view it was fitted to once more: something else takes room there now.
    pub fn refill(&mut self, i: usize) {
        let c = &self.clients[i];
        let Some(fit) = c.maximized.as_ref().and_then(|m| m.fit.clone()).filter(|_| !c.fullscreen) else { return };
        let (id, (to, full)) = (c.id, self.fill(i, &fit, c.scale));
        self.tell_maximized(i, true, Some(full), to);
        self.glide_to(id, to);
    }

    /// The user (or a script) moves or resizes it: it is an ordinary window again, as big as it is.
    pub fn forget_maximized(&mut self, id: u32) {
        let Some(i) = self.client_index(id) else { return };
        if self.clients[i].maximized.take().is_some() {
            let c = &self.clients[i];
            self.tell_maximized(i, false, Some(c.size()), c.pin.unwrap_or(c.canvas));
        }
    }

    /// A maximized window is dragged off: it gets its old size back, under the pointer (`p`, in the space of
    /// its position). Its new position.
    pub fn unmaximize_under(&mut self, i: usize, p: P) -> P {
        let c = &mut self.clients[i];
        let (at, full) = (c.pin.unwrap_or(c.canvas), c.size());
        let Some(back) = c.maximized.take() else { return at };
        let size = back.size.unwrap_or((full.w * 2 / 3, full.h * 2 / 3).into());
        // The same spot of the window stays under the pointer, as a share of its size.
        // (Its own scale is in both, so it cancels out.)
        let to = |p: f64, at: f64, full: i32, size: i32| p - (p - at) / full.max(1) as f64 * size as f64;
        let to: P = (to(p.x, at.x, full.w, size.w), to(p.y, at.y, full.h, size.h)).into();
        self.tell_maximized(i, false, Some(size), to);
        match &mut self.clients[i].pin {
            Some(pin) => *pin = to,
            None => self.clients[i].canvas = to,
        }
        self.damage();
        to
    }

    pub fn tell_maximized(&mut self, i: usize, on: bool, size: Option<Size<i32, Logical>>, at: P) {
        match &self.clients[i].shell {
            Shell::Wayland(w) => {
                let Some(t) = w.toplevel() else { return };
                t.with_pending_state(|s| {
                    if on {
                        s.states.set(State::Maximized);
                    } else {
                        s.states.unset(State::Maximized);
                    }
                    s.size = size;
                });
                if t.is_initial_configure_sent() {
                    t.send_pending_configure();
                }
            }
            Shell::X11(s) => {
                let _ = s.set_maximized(on);
                if let Some(size) = size {
                    let o = self.origin_of(self.clients[i].pin_mon);
                    let _ = s.configure(Rectangle::new((at + o).to_i32_round(), size));
                }
            }
        }
    }

    /// Move a window there over `move-ms`; `to` is in the space of its position.
    fn glide_to(&mut self, id: u32, to: P) {
        let Some(i) = self.client_index(id) else { return };
        let to = match self.clients[i].pin {
            // `move_client` takes canvas px.
            Some(_) => self.viewport().screen_to_canvas((to.x, to.y)),
            None => (to.x, to.y),
        };
        self.move_client_eased(id, to.0, to.1);
    }
}
