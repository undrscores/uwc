//! What each action does: the ones of binds, gestures, hot zones, `startup` and `uwc msg action`.

use crate::{canvas::ALLTAGS, config::Action, state::Uwc};

impl Uwc {
    pub fn run_action(&mut self, action: &Action) {
        match action {
            Action::Spawn(argv) => self.spawn(&argv[0], &argv[1..]),
            Action::SpawnSh(cmd) => self.spawn("sh", &["-c".to_string(), cmd.clone()]),
            Action::CloseWindow => {
                if let Some(id) = self.focus {
                    self.close_client(id);
                }
            }
            Action::None => {}
            Action::Quit => self.loop_signal.stop(),
            Action::ViewTag(t) => self.set_tagset(1 << t),
            Action::ToggleViewTag(t) => {
                let ts = self.tagset() ^ (1 << t);
                self.set_tagset(ts);
            }
            Action::SendToTag(t) => self.send_to_tag(*t),
            Action::ViewAll => self.set_tagset(ALLTAGS),
            Action::ViewPrevious => {
                let p = self.prev_tagset;
                self.set_tagset(p);
            }
            Action::CycleTag { by, used } => self.cycle_tag(*by, *used),
            Action::PowerOffMonitors => {
                for m in 0..self.monitors.len() {
                    self.set_powered(m, false);
                }
            }
            Action::GlobalShortcut { .. } | Action::SendKey { .. } => self.shortcut_tap(action),
            Action::MirrorMonitors => self.toggle_mirrors(),
            Action::ToggleHdr => self.toggle_hdr(),
            Action::ViewHistory { back } => {
                self.view_history(*back);
            }
            Action::FocusNext => self.focus_visible_cycle(true),
            Action::SwitchWindows(by) => self.switch_windows(*by, None),
            Action::FocusPrevious => self.focus_visible_cycle(false),
            Action::FocusDirection(d) => self.focus_direction(*d),
            Action::MoveGroup(d) => {
                let (v, s) = (d.vec(), self.config.move_step);
                self.move_group(v.0 * s, v.1 * s);
            }
            Action::ResizeGroup(d) => {
                let (v, s) = (d.vec(), self.config.move_step);
                self.resize_group(v.0 * s, v.1 * s);
            }
            Action::MoveWindow(d) => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let v = d.vec();
                    let s = self.config.move_step;
                    let c = self.clients[i].canvas;
                    let id = self.clients[i].id;
                    if self.tile_step(id, *d) {
                        return;
                    }
                    self.release_from_tiling(id);
                    self.move_client_eased(id, c.x + v.0 * s, c.y + v.1 * s);
                }
            }
            Action::ResizeWindow(d) => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let v = d.vec();
                    let s = self.config.move_step;
                    let sz = self.clients[i].size();
                    let id = self.clients[i].id;
                    if self.tile_widen(id, v.0 * s) {
                        return;
                    }
                    self.release_from_tiling(id);
                    self.resize_client(id, sz.w + (v.0 * s) as i32, sz.h + (v.1 * s) as i32);
                }
            }
            Action::PanView(d) => {
                let v = d.vec();
                let s = self.config.pan_step;
                self.pan_canvas(v.0 * s, v.1 * s);
            }
            Action::Zoom(f) => self.zoom_by(*f),
            Action::ZoomReset => {
                let c = (self.cursor.x, self.cursor.y);
                self.with_viewport_eased(|v, _| v.set_zoom_at(1.0, c));
            }
            Action::CenterWindow => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let r = self.clients[i].rect();
                    let c = (r.loc.x + r.size.w / 2.0, r.loc.y + r.size.h / 2.0);
                    self.with_viewport_eased(|v, s| v.center_on(c, s));
                }
            }
            Action::FitWindow => {
                if let Some(id) = self.focus {
                    self.fit_window(id, false);
                }
            }
            Action::FitGroup => {
                if let Some(id) = self.focus {
                    self.fit_window(id, true);
                }
            }
            Action::ZoneSave(name) => {
                if let Err(e) = self.zone_save(name) {
                    tracing::warn!("zone-save: {e}");
                }
            }
            Action::ZoneGoto(name) => {
                if let Err(e) = self.zone_goto(name) {
                    tracing::warn!("zone-goto: {e}");
                }
            }
            Action::ToggleOverview => self.toggle_overview(),
            Action::ToggleShortcutsInhibit => self.toggle_shortcuts_inhibit(),
            Action::ShowBinds => {
                self.notices.binds_shown = !self.notices.binds_shown;
                self.damage();
            }
            Action::JumpHints => self.hints_toggle(),
            Action::ToggleApp { app_id, command } => self.toggle_app(app_id, command),
            Action::NextLayout => self.set_layout(None),
            Action::Tile(l) => self.tile_set(Some(*l)),
            Action::TileOnce(l) => self.tile_once(*l),
            Action::TileOff => self.tile_set(None),
            Action::TileCycle(these) => self.tile_cycle(these),
            Action::TilePromote => self.tile_promote(),
            Action::TileRatio(d) => self.tile_ratio(*d),
            Action::TileMasters(d) => self.tile_masters(*d),
            Action::ToggleFloat => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let (id, on) = (self.clients[i].id, !self.clients[i].floating);
                    self.set_floating(id, on);
                }
            }
            Action::EnterMode(m) => {
                let on = self.keys.mode.as_ref() != Some(m);
                self.set_key_mode(on.then(|| m.clone()));
            }
            Action::LeaveMode => self.set_key_mode(None),
            Action::ToggleFullscreen => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let (id, on) = (self.clients[i].id, !self.clients[i].fullscreen);
                    self.set_fullscreen(id, on);
                }
            }
            Action::ToggleWindowedFullscreen => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let (id, on) = (self.clients[i].id, !self.clients[i].windowed);
                    self.set_windowed_fullscreen(id, on);
                }
            }
            Action::ToggleMaximize => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let (id, on) = (self.clients[i].id, self.clients[i].maximized.is_none());
                    self.set_maximized(id, on);
                }
            }
            Action::TogglePin => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let (id, on) = (self.clients[i].id, self.clients[i].pin.is_none());
                    self.set_pinned(id, on);
                }
            }
            Action::ToggleAbove => {
                if let Some(i) = self.focus.and_then(|id| self.client_index(id)) {
                    let (id, on) = (self.clients[i].id, !self.clients[i].above);
                    self.set_above(id, on);
                }
            }
            Action::MinimizeWindow => {
                if let Some(id) = self.focus {
                    self.set_minimized(id, true);
                }
            }
            Action::RestoreWindow => self.restore_newest(),
            Action::ScaleWindow(f) => {
                if let Some(id) = self.focus {
                    self.scale_window(id, *f, None);
                }
            }
            Action::ScaleWindowReset => {
                if let Some(id) = self.focus {
                    self.set_window_scale(id, 1.0, None);
                }
            }
            Action::BookmarkSave(n) => self.bookmark_save(*n),
            Action::BookmarkGoto(n) => {
                self.bookmark_goto(*n);
            }
            // Mouse-only actions are handled where the button press is.
            Action::DragMove
            | Action::DragMoveGroup
            | Action::DragResize
            | Action::DragResizeGroup
            | Action::DragPan => {}
            Action::SwitchVt(vt) => self.backend.switch_vt(*vt),
        }
    }

    pub fn spawn(&self, cmd: &str, args: &[String]) {
        let mut c = self.command(cmd);
        c.args(args);
        crate::hooks::run_apart(c, &format!("spawn {cmd}"));
    }
}
