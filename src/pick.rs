//! `uwc msg pick-window`: click a window, a bar or a menu and get what a rule needs to know about it. The pointer
//! is a cross until then; Escape or another button than the left one gives up.

use smithay::{
    backend::input::ButtonState,
    desktop::{layer_map_for_output, WindowSurfaceType},
    input::pointer::CursorIcon,
    utils::{Logical, Point},
};

use crate::{layer::Under, protocol::Event, state::Uwc};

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
