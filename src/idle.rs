//! ext-idle-notify-v1 (idle daemons: swayidle/hypridle lock the screen, run scripts) and
//! zwp-idle-inhibit-v1 (video players, games: keep the screen on). The notifier's timers run in
//! smithay and are reset by `user_active` on real input; an inhibitor of something in view pauses them all.

use smithay::{
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource},
    wayland::{
        idle_inhibit::IdleInhibitHandler,
        idle_notify::{IdleNotifierHandler, IdleNotifierState},
    },
};

use crate::state::Uwc;

pub struct Idle {
    /// ext-idle-notify-v1 (idle daemons); its timers are reset by real input.
    notifier: smithay::wayland::idle_notify::IdleNotifierState<Uwc>,
    /// The surfaces with a live zwp-idle-inhibitor-v1 object (one each); one that is in view pauses the idle
    /// notifications.
    inhibitors: Vec<WlSurface>,
    /// The idle notifications are paused now.
    pub inhibited: bool,
    #[allow(dead_code)] // held so the global stays alive
    global: smithay::wayland::idle_inhibit::IdleInhibitManagerState,
}

impl Idle {
    pub fn new(
        dh: &smithay::reexports::wayland_server::DisplayHandle,
        handle: smithay::reexports::calloop::LoopHandle<'static, Uwc>,
    ) -> Idle {
        Idle {
            notifier: smithay::wayland::idle_notify::IdleNotifierState::new(dh, handle),
            inhibitors: Vec::new(),
            inhibited: false,
            global: smithay::wayland::idle_inhibit::IdleInhibitManagerState::new::<Uwc>(dh),
        }
    }
}

impl IdleNotifierHandler for Uwc {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.idle.notifier
    }
}

impl Uwc {
    /// Pause the idle notifications while something in view asks for that: a client's inhibitor, or a window with
    /// `inhibit-idle` (rules). Once per event-loop turn, because the view, the tags and the rules all decide it.
    pub fn idle_update(&mut self) {
        self.idle.inhibitors.retain(|s| s.is_alive());
        let on = self.idle.inhibitors.iter().any(|s| self.surface_seen(s))
            || (self.may_inhibit_idle() && self.clients.iter().any(|c| self.seen(c) && self.deco_for(c).inhibit_idle));
        if on != self.idle.inhibited {
            self.idle.inhibited = on;
            self.idle.notifier.set_is_inhibited(on);
            self.ipc.dirty = true;
        }
    }

    /// Some rule, or the option itself, has `inhibit-idle`: only then is it worth asking every window.
    fn may_inhibit_idle(&self) -> bool {
        self.config.deco.inhibit_idle
            || self.config.rules.iter().chain(&self.config_file.ipc_rules).any(|r| r.sets("inhibit-idle"))
    }

    /// Someone is there: they used an input device.
    pub fn user_active(&mut self) {
        self.idle.notifier.notify_activity(&self.seat);
        // With one monitor off and another on, someone wanted it that way.
        if self.config.wake_on_input && self.monitors.iter().all(|m| !m.powered) {
            for m in 0..self.monitors.len() {
                self.set_powered(m, true);
            }
        }
    }
}

impl IdleInhibitHandler for Uwc {
    fn inhibit(&mut self, surface: WlSurface) {
        self.idle.inhibitors.push(surface);
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        // A surface can have several.
        if let Some(i) = self.idle.inhibitors.iter().position(|s| *s == surface) {
            self.idle.inhibitors.swap_remove(i);
        }
    }
}
