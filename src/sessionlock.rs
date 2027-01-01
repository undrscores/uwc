//! ext-session-lock-v1: a lock screen client (swaylock, waylock, Quickshell's lock screen) covers
//! every output and takes all input. While a lock is up nothing else is drawn, captured or
//! interacted with: windows, layers and ghosts are left out of the frame, screencopy and window
//! previews fail, key bindings do not run, and the keyboard and pointer go to the lock surface
//! only. The lock is confirmed (`locked` event) once every output is covered — the screen is
//! already cleared by then, so no client content can leak. A lock client that dies without
//! unlocking leaves the session locked, with a blank screen (the protocol demands it).

use smithay::{
    backend::renderer::{element::Kind, gles::GlesRenderer},
    output::Output,
    reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1,
    reexports::wayland_server::{
        protocol::{wl_output::WlOutput, wl_surface::WlSurface},
        DisplayHandle, Resource,
    },
    wayland::session_lock::{LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker},
};

use crate::{monitors::Monitor, render::UwcElement, state::Uwc};

pub struct SessionLock {
    pub manager: SessionLockManagerState,
    /// The lock in progress: one surface per output, and the confirmation that fires once
    /// every output is covered.
    pub locked: Option<Locked>,
}

pub struct Locked {
    /// Of the lock screen. While it lives nobody else can lock (and so unlock) the session or draw on it.
    holder: ExtSessionLockV1,
    /// What covers each monitor, by the monitor's name: they come and go meanwhile.
    surfaces: Vec<(String, LockSurface)>,
    confirmation: Option<SessionLocker>,
}

impl Locked {
    /// Tell the lock screen that it is there, once every one of `monitors` is covered: the frame is clear from the
    /// lock request on.
    fn confirm(&mut self, monitors: &[Monitor]) {
        let covered = |m: &Monitor| self.surfaces.iter().any(|(on, s)| *on == m.output.name() && s.alive());
        if !monitors.is_empty() && monitors.iter().all(covered) {
            if let Some(c) = self.confirmation.take() {
                c.lock();
            }
        }
    }
}

fn configure(surface: &LockSurface, monitor: &Monitor) {
    let size = (monitor.size.w as u32, monitor.size.h as u32).into();
    surface.with_pending_state(|s| s.size = Some(size));
    surface.send_configure();
}

impl SessionLock {
    pub fn new(dh: &DisplayHandle) -> Self {
        SessionLock {
            manager: SessionLockManagerState::new::<Uwc, _>(dh, |c| !crate::sandbox::is_sandboxed(c)),
            locked: None,
        }
    }
}

impl Uwc {
    pub fn is_locked(&self) -> bool {
        self.session_lock.locked.is_some()
    }

    /// The lock surface of monitor `m`, if it is alive.
    pub fn lock_surface_on(&self, m: usize) -> Option<&LockSurface> {
        let name = self.monitors.get(m)?.output.name();
        self.session_lock.locked.as_ref()?.surfaces.iter().find(|(on, s)| *on == name && s.alive()).map(|(_, s)| s)
    }

    /// The lock surface that gets the keys: that of the pointer's monitor, or of another one while that has none (it
    /// was plugged in just now).
    pub fn lock_surface_for_keys(&self) -> Option<&LockSurface> {
        self.lock_surface_on(self.cur).or_else(|| (0..self.monitors.len()).find_map(|m| self.lock_surface_on(m)))
    }

    /// After monitors came, went or changed size.
    pub fn lock_monitors_changed(&mut self) {
        let Some(l) = &mut self.session_lock.locked else { return };
        for m in &self.monitors {
            let name = m.output.name();
            for (_, s) in l.surfaces.iter().filter(|(on, s)| *on == name && s.alive()) {
                configure(s, m);
            }
        }
        l.confirm(&self.monitors);
        self.update_keyboard_focus();
    }

    /// A surface went away. If it was the lock screen's (it crashed), the screen goes blank: the last picture of it
    /// would ask for a password that nothing listens for any more.
    pub fn lock_surface_gone(&mut self, surface: &WlSurface) {
        let Some(l) = &mut self.session_lock.locked else { return };
        let before = l.surfaces.len();
        l.surfaces.retain(|(_, s)| s.wl_surface() != surface);
        if l.surfaces.len() != before {
            self.update_keyboard_focus();
            self.refresh_pointer();
            self.damage();
        }
    }

    /// The lock surface of monitor `m` as render elements, at output scale `scale`.
    pub fn lock_surface_elements(&self, renderer: &mut GlesRenderer, m: usize, scale: f64) -> Vec<UwcElement> {
        let Some(s) = self.lock_surface_on(m) else { return vec![] };
        self.bare_surface(renderer, m, s.wl_surface(), (0, 0).into(), scale, 1.0, Kind::Unspecified)
    }
}

impl SessionLockHandler for Uwc {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock.manager
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        // One at a time; only after a crash may another one take over. (Dropping the confirmation refuses it.)
        if self.session_lock.locked.as_ref().is_some_and(|l| l.holder.is_alive()) {
            return;
        }
        let holder = confirmation.ext_session_lock().clone();
        self.session_lock.locked = Some(Locked { holder, surfaces: Vec::new(), confirmation: Some(confirmation) });
        self.switch_key(crate::switcher::SwitchKey::Cancel);
        self.pick_cancel("the screen was locked");
        self.picking_button = None;
        self.hints_cancel();
        // No press, drag or menu may keep the pointer or the keyboard from the lock screen.
        self.let_go();
        self.update_keyboard_focus();
        self.damage();
    }

    fn unlock(&mut self) {
        self.session_lock.locked = None;
        self.update_keyboard_focus();
        self.refresh_pointer();
        self.damage();
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let m = Output::from_resource(&output).and_then(|o| self.mon_by_output(&o));
        let Some(m) = m.and_then(|m| self.monitors.get(m)) else { return };
        configure(&surface, m);
        let from = surface.wl_surface().client();
        if let Some(l) = self.session_lock.locked.as_mut().filter(|l| l.holder.client() == from) {
            let name = m.output.name();
            l.surfaces.retain(|(on, s)| *on != name && s.alive());
            l.surfaces.push((name, surface));
            l.confirm(&self.monitors);
        }
        self.update_keyboard_focus();
        self.refresh_pointer();
        self.damage();
    }
}
