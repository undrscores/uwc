//! `uwc msg pick-window`: click a window, a bar or a menu and get what a rule needs to know about it. The pointer
//! is a cross until then; Escape or another button than the left one gives up. `pick-button`: what is pressed or turned
//! on the mouse, for a window where a bind is made.

use smithay::{
    backend::input::ButtonState,
    desktop::{layer_map_for_output, WindowSurfaceType},
    input::pointer::CursorIcon,
    utils::{Logical, Point},
};

use crate::{
    config::{Dir, Mods, BUTTONS, WHEELS},
    layer::Under,
    protocol::Event,
    state::Uwc,
};

const LEFT: u32 = 0x110;

/// A KDL property.
fn prop(name: &str, value: &str) -> String {
    format!("{name}=\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

impl Uwc {
    /// The next click picks for connection `conn`.
    pub fn pick_begin(&mut self, conn: u32) -> Result<(), String> {
        if self.is_locked() {
            return Err("the screen is locked".into());
        }
        self.pick_cancel("another pick-window took over");
        self.picking = Some(conn);
        self.cursor_used();
        self.damage();
        Ok(())
    }

    /// Without an answer. False if nothing was being picked.
    pub fn pick_cancel(&mut self, why: &str) -> bool {
        let Some(conn) = self.picking.take() else { return false };
        self.ipc_error(conn, why);
        self.damage();
        true
    }

    /// The pointer's look meanwhile.
    pub fn pick_cursor(&self) -> Option<CursorIcon> {
        self.picking.map(|_| CursorIcon::Crosshair)
    }

    /// A press at `p` (global px) while picking. False if nothing is being picked.
    pub fn pick_press(&mut self, button: u32, state: ButtonState, p: Point<f64, Logical>) -> bool {
        if state != ButtonState::Pressed || self.picking.is_none() {
            return false;
        }
        if button != LEFT {
            return self.pick_cancel("nothing was picked");
        }
        let hit = self.under(p);
        let window = match &hit {
            Some(Under::Tab { tab, .. }) => self.client_index(*tab),
            hit => hit.as_ref().and_then(Under::window),
        };
        let window = window.map(|i| self.window_info(&self.clients[i]));
        let layer = match &hit {
            Some(Under::Layer { root, .. }) => self.output_of(self.mon_at(p)).and_then(|o| {
                let map = layer_map_for_output(&o);
                let l = map.layer_for_surface(root, WindowSurfaceType::TOPLEVEL)?;
                let g = map.layer_geometry(l)?;
                Some(self.layer_details(l, g))
            }),
            _ => None,
        };
        // As it goes in `rule { match ... }`.
        let matches = match (&window, &layer) {
            (Some(w), _) => Some([prop("app-id", &w.app_id), prop("title", &w.title)].join(" ")),
            (_, Some(l)) => Some([prop("namespace", &l.namespace), prop("layer", l.layer)].join(" ")),
            _ => None,
        };
        if let Some(conn) = self.picking.take() {
            self.ipc_event(conn, Event::Picked { window, layer, matches });
        }
        self.damage();
        true
    }

    /// What is used on the mouse over window `id` is not done but told to connection `conn`, once.
    pub fn pick_button_begin(&mut self, conn: u32, id: u32) -> Result<(), String> {
        if self.is_locked() {
            return Err("the screen is locked".into());
        }
        if self.client_index(id).is_none() {
            return Err(format!("no window {id}"));
        }
        self.picking_button = Some((conn, id));
        Ok(())
    }

    /// True if it was for that.
    fn picked(&mut self, name: &str, mods: Mods) -> bool {
        let Some((conn, id)) = self.picking_button else { return false };
        let over = self.under(self.cursor).and_then(|u| u.window()).map(|i| self.clients[i].id);
        if over != Some(id) {
            return false;
        }
        let held = [(mods.logo, "Super+"), (mods.ctrl, "Ctrl+"), (mods.alt, "Alt+"), (mods.shift, "Shift+")];
        let held: String = held.iter().filter(|m| m.0).map(|m| m.1).collect();
        self.picking_button = None;
        self.ipc_event(conn, Event::PickedButton { button: held + name });
        true
    }

    /// A press while a button is picked. What a click does without any modifier it still does, but for the buttons at
    /// the side.
    pub fn pick_button(&mut self, button: u32, mods: Mods) -> bool {
        let Some((name, _)) = BUTTONS.iter().find(|b| b.1 == button) else { return false };
        let side = matches!(*name, "MouseBack" | "MouseForward");
        (side || mods != Mods::default()) && self.picked(name, mods)
    }

    pub fn pick_wheel(&mut self, dir: Dir, mods: Mods) -> bool {
        WHEELS.iter().find(|w| w.1 == dir).is_some_and(|w| mods != Mods::default() && self.picked(w.0, mods))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_title_is_quoted_for_the_config() {
        let p = super::prop("title", r#"say "hi" \o/"#);
        assert_eq!(p, r#"title="say \"hi\" \\o/""#);
        let rule = crate::kdl::parse(&format!("rule {{ match {p} }}")).unwrap();
        assert_eq!(rule[0].kids[0].props[0].1.as_str(), Some(r#"say "hi" \o/"#));
    }
}
