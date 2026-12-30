//! A small Wayland client: windows, layer surfaces, a pointer of its own.

use super::*;

pub mod hyprland {
    #![allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables, non_upper_case_globals)]
    #![allow(non_snake_case, unused_imports, missing_docs, clippy::all)]
    use wayland_client;
    use wayland_client::protocol::*;
    use wayland_protocols_wlr::foreign_toplevel::v1::client::*;
    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        use wayland_protocols_wlr::foreign_toplevel::v1::client::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/hyprland-toplevel-export-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("protocols/hyprland-toplevel-export-v1.xml");
}

pub mod shortcuts {
    #![allow(dead_code, non_camel_case_types, unused_unsafe, unused_variables, non_upper_case_globals)]
    #![allow(non_snake_case, unused_imports, missing_docs, clippy::all)]
    use wayland_client;
    use wayland_client::protocol::*;
    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/hyprland-global-shortcuts-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("protocols/hyprland-global-shortcuts-v1.xml");
}

pub struct App {
    pub compositor: wl_compositor::WlCompositor,
    pub shm: wl_shm::WlShm,
    pub wm: xdg_wm_base::XdgWmBase,
    pub layer_shell: zwlr_layer_shell_v1::ZwlrLayerShellV1,
    /// ext-workspace: the handles in announcement order, and what the compositor said about each.
    pub ws: Vec<ws_handle::ExtWorkspaceHandleV1>,
    pub ws_info: std::collections::HashMap<wayland_client::backend::ObjectId, WsInfo>,
    pub ws_done: usize,
    pub ws_group_outputs: usize,
    /// The last fractional preferred scale (in 1/120) and integer preferred buffer scale told.
    pub frac: Option<u32>,
    /// wlr-foreign-toplevel: handles in announcement order and what was said about each.
    pub tl: Vec<tl_handle::ZwlrForeignToplevelHandleV1>,
    /// hyprland-toplevel-export: the last frame's buffer offer, and how it ended.
    pub export_buffer: Option<(u32, u32, u32, u32)>,
    pub export_done: bool,
    pub export_failed: bool,
    pub export_ready: bool,
    pub tl_info: std::collections::HashMap<wayland_client::backend::ObjectId, TlInfo>,
    pub buffer_scale: Option<i32>,
    pub closed: Vec<String>,
    /// What was said about colors (color.rs).
    pub colors: Vec<String>,
    /// The size the compositor last asked a toplevel for.
    pub asked: Option<(i32, i32)>,
    /// What the last configure of a toplevel said.
    pub fullscreen: bool,
    /// How often it went from fullscreen to not.
    pub fullscreen_ends: u32,
    /// The size the last layer-surface configure gave.
    pub layer_size: Option<(u32, u32)>,
    /// The activation token string the last token request produced.
    pub token: Option<String>,
    /// Which idle notifications fired (their labels), and which resumed after.
    pub idle_fired: Vec<u32>,
    pub idle_resumed: Vec<u32>,
    /// popup_done arrived for the grabbed popup.
    pub popup_done: bool,
    /// ext-session-lock: the events so far ("locked", "finished", "configure WxH"), and the
    /// serial to ack.
    pub lock_events: Vec<String>,
    pub lock_serial: Option<u32>,
    /// Of the last time the pointer came to this client.
    pub pointer_serial: u32,
    pub button_serial: u32,
    pub touch_serial: u32,
    /// What a drag-and-drop does: "enter N" with the id of the surface, "leave", "drop"; for its source "dropped"
    /// and "cancelled".
    pub dnd: Vec<String>,
    /// Of the last time the keyboard came to this client.
    pub key_serial: u32,
    /// The locked modifiers (Num Lock is 0x10, Caps Lock 0x2).
    pub locked_mods: u32,
    /// zwp-pointer-constraints: the events so far ("confined", "locked", "unconfined",
    /// "unlocked").
    pub constraint_events: Vec<String>,
    /// zwp-text-input-v3: enter / leave.
    pub ti_enter: bool,
    pub ti_leave: bool,
    /// ext-foreign-toplevel-list: (identifier, title, app-id, closed) per handle.
    pub ext_tl: Vec<(ext_tl_handle::ExtForeignToplevelHandleV1, String, String, String, bool)>,
    /// ext-image-copy-capture: what the session offered and how frames ended.
    pub cap_events: Vec<String>,
    /// wp_presentation_feedback outcomes ("presented", "discarded") and finished frame callbacks.
    pub presentation: Vec<String>,
    pub frames_done: u32,
    /// wlr-screencopy's linux_dmabuf offers: (fourcc, width, height).
    pub linux_dmabuf: Vec<(u32, u32, u32)>,
    /// ext-background-effect: the capabilities flags the manager advertised.
    pub bg_caps: Option<u32>,
    /// Layer surfaces the compositor closed.
    pub layers_closed: u32,
    /// What wl_pointer and the tablet tools said, as words: "enter 10,20", "motion 11,20", "pressure 0.5", ...
    pub pointer: Vec<String>,
    /// How often wl_pointer said that this was all of an event.
    pub pointer_frames: u32,
    /// What wl_keyboard said: "enter", "down 30", "up 30", "mods 0x40", "leave".
    pub keys: Vec<String>,
    /// What the global shortcuts heard: "+talk", "-talk".
    pub shortcuts: Vec<String>,
    pub pen: Vec<String>,
    pub tools: Vec<tablet_tool::ZwpTabletToolV2>,
}

#[derive(Default, Debug, Clone)]
pub struct TlInfo {
    pub title: String,
    pub app_id: String,
    pub states: Vec<u32>,
    pub outputs: usize,
    pub done: usize,
    pub closed: bool,
}

#[derive(Default, Debug, Clone)]
pub struct WsInfo {
    pub id: String,
    pub name: String,
    pub state: u32,
    pub coordinates: Vec<u8>,
}

pub struct Layer {
    pub surface: wl_surface::WlSurface,
    pub layer: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
    pub _buf: wl_buffer::WlBuffer,
}

pub struct Window {
    pub surface: wl_surface::WlSurface,
    pub xdg: xdg_surface::XdgSurface,
    pub toplevel: xdg_toplevel::XdgToplevel,
    pub _buf: wl_buffer::WlBuffer,
}

pub struct Client {
    pub globals: GlobalList,
    pub conn: Connection,
    pub queue: EventQueue<App>,
    pub app: App,
    pub _dir: PathBuf,
}

impl Client {
    /// A mouse of its own.
    pub fn virtual_pointer(&self) -> ZwlrVirtualPointerV1 {
        let m: ZwlrVirtualPointerManagerV1 = self.globals.bind(&self.queue.handle(), 1..=2, ()).unwrap();
        m.create_virtual_pointer(None, &self.queue.handle(), ())
    }

    pub fn new(runtime_dir: &std::path::Path, display: &str) -> Client {
        let sock = UnixStream::connect(runtime_dir.join(display)).expect("wayland socket");
        let conn = Connection::from_socket(sock).unwrap();
        let (globals, mut queue) = registry_queue_init::<App>(&conn).unwrap();
        let qh = queue.handle();
        let mut app = App {
            compositor: globals.bind(&qh, 4..=6, ()).unwrap(),
            shm: globals.bind(&qh, 1..=1, ()).unwrap(),
            wm: globals.bind(&qh, 1..=6, ()).unwrap(),
            layer_shell: globals.bind(&qh, 1..=4, ()).unwrap(),
            ws: vec![],
            ws_info: Default::default(),
            ws_done: 0,
            ws_group_outputs: 0,
            frac: None,
            tl: vec![],
            export_buffer: None,
            export_done: false,
            export_failed: false,
            export_ready: false,
            tl_info: Default::default(),
            buffer_scale: None,
            colors: Vec::new(),
            closed: vec![],
            asked: None,
            fullscreen: false,
            fullscreen_ends: 0,
            layer_size: None,
            token: None,
            idle_fired: vec![],
            idle_resumed: vec![],
            popup_done: false,
            lock_events: vec![],
            lock_serial: None,
            pointer_serial: 0,
            button_serial: 0,
            touch_serial: 0,
            dnd: vec![],
            key_serial: 0,
            locked_mods: 0,
            constraint_events: vec![],
            ti_enter: false,
            ti_leave: false,
            ext_tl: Vec::new(),
            cap_events: Vec::new(),
            presentation: Vec::new(),
            frames_done: 0,
            linux_dmabuf: Vec::new(),
            bg_caps: None,
            layers_closed: 0,
            pointer: Vec::new(),
            pointer_frames: 0,
            keys: Vec::new(),
            shortcuts: Vec::new(),
            pen: Vec::new(),
            tools: Vec::new(),
        };
        queue.roundtrip(&mut app).unwrap();
        Client { conn, queue, app, globals, _dir: runtime_dir.to_path_buf() }
    }

    /// A layer surface the way a bar or launcher makes one: set it up, commit, take the configured
    /// size, attach a buffer of that size.
    pub fn layer(
        &mut self,
        name: &str,
        layer: zwlr_layer_shell_v1::Layer,
        anchor: zwlr_layer_surface_v1::Anchor,
        size: (u32, u32),
        exclusive: i32,
        keyboard: zwlr_layer_surface_v1::KeyboardInteractivity,
    ) -> Layer {
        let qh = self.queue.handle();
        let surface = self.app.compositor.create_surface(&qh, ());
        let l = self.app.layer_shell.get_layer_surface(&surface, None, layer, name.into(), &qh, ());
        l.set_size(size.0, size.1);
        l.set_anchor(anchor);
        l.set_exclusive_zone(exclusive);
        l.set_keyboard_interactivity(keyboard);
        surface.commit();
        self.queue.roundtrip(&mut self.app).unwrap();
        let (w, h) = self.app.layer_size.take().expect("layer surface configured");
        let buf = self.buffer(name, w as i32, h as i32);
        surface.attach(Some(&buf), 0, 0);
        surface.commit();
        self.queue.roundtrip(&mut self.app).unwrap();
        Layer { surface, layer: l, _buf: buf }
    }

    /// Open a toplevel the way a toolkit does: configure, ack, attach a buffer, commit.
    pub fn window(&mut self, title: &str, w: i32, h: i32) -> Window {
        self.window_with_parent(title, w, h, None)
    }

    /// A toplevel that declares `parent` as the window it is a dialog of (xdg_toplevel.set_parent).
    pub fn window_with_parent(&mut self, title: &str, w: i32, h: i32, parent: Option<&Window>) -> Window {
        self.window_asking(title, w, h, |t| t.set_parent(parent.map(|p| &p.toplevel)))
    }

    /// A toplevel that makes these requests before its first commit.
    pub fn window_asking(&mut self, title: &str, w: i32, h: i32, ask: impl Fn(&xdg_toplevel::XdgToplevel)) -> Window {
        let qh = self.queue.handle();
        let surface = self.app.compositor.create_surface(&qh, ());
        let xdg = self.app.wm.get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg.get_toplevel(&qh, ());
        ask(&toplevel);
        toplevel.set_title(title.into());
        toplevel.set_app_id("uwc.test".into());
        surface.commit();
        self.queue.roundtrip(&mut self.app).unwrap(); // initial configure arrives and is acked
                                                      // Like a toolkit: a size in the first configure wins over the one it would pick itself.
        let (w, h) = self.app.asked.take().unwrap_or((w, h));
        let buf = self.buffer(title, w, h);
        surface.attach(Some(&buf), 0, 0);
        surface.commit();
        self.queue.roundtrip(&mut self.app).unwrap();
        Window { surface, xdg, toplevel, _buf: buf }
    }

    pub fn buffer(&mut self, name: &str, w: i32, h: i32) -> wl_buffer::WlBuffer {
        let qh = self.queue.handle();
        let stride = w * 4;
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(self._dir.join(format!("shm-{name}-{w}x{h}")))
            .unwrap();
        file.set_len((stride * h) as u64).unwrap();
        let pool = self.app.shm.create_pool(file.as_fd(), stride * h, &qh, ());
        pool.create_buffer(0, w, h, stride, wl_shm::Format::Argb8888, &qh, ())
    }

    /// Do what a toolkit does after a configure: draw at the size the compositor asked for.
    pub fn follow_configure(&mut self, name: &str, win: &mut Window) {
        self.sync();
        if let Some((w, h)) = self.app.asked.take() {
            let buf = self.buffer(name, w, h);
            win.surface.attach(Some(&buf), 0, 0);
            win.surface.commit();
            win._buf = buf;
            self.sync();
        }
    }

    /// Draw at a size of the client's own choosing.
    pub fn redraw(&mut self, name: &str, win: &mut Window, w: i32, h: i32) {
        self.app.asked = Some((w, h));
        self.follow_configure(name, win);
    }

    pub fn bind_workspaces(&mut self) -> ws_manager::ExtWorkspaceManagerV1 {
        let qh = self.queue.handle();
        let m = self.globals.bind(&qh, 1..=1, ()).expect("ext_workspace_manager_v1");
        self.sync();
        m
    }

    pub fn bind_output(&mut self) -> wl_output::WlOutput {
        let qh = self.queue.handle();
        let o = self.globals.bind(&qh, 1..=4, ()).expect("wl_output");
        self.sync();
        o
    }

    /// All of them, in the order that they came.
    pub fn bind_outputs(&mut self) -> Vec<wl_output::WlOutput> {
        let qh = self.queue.handle();
        let all = self.globals.contents().clone_list();
        let outputs = all.iter().filter(|g| g.interface == "wl_output");
        let bound = outputs.map(|g| self.globals.registry().bind(g.name, 4, &qh, ())).collect();
        self.sync();
        bound
    }

    pub fn bind_seat(&mut self) -> wl_seat::WlSeat {
        let qh = self.queue.handle();
        let s = self.globals.bind(&qh, 1..=7, ()).expect("wl_seat");
        self.sync();
        s
    }

    /// xdg-activation, the way a launcher binds it.
    pub fn activation(&mut self) -> xdg_activation_v1::XdgActivationV1 {
        let qh = self.queue.handle();
        let a = self.globals.bind(&qh, 1..=1, ()).expect("xdg_activation_v1");
        self.sync();
        a
    }

    /// A fresh activation token (the string a launcher hands to the app it starts).
    pub fn get_token(&mut self, act: &xdg_activation_v1::XdgActivationV1) -> String {
        self.get_token_for(act, None)
    }

    /// One that says which event it comes from, as an app does that was clicked or typed into.
    pub fn get_token_for(&mut self, act: &xdg_activation_v1::XdgActivationV1, serial: Option<u32>) -> String {
        let qh = self.queue.handle();
        let token = act.get_activation_token(&qh, ());
        if let Some(serial) = serial {
            let seat: wl_seat::WlSeat = self.globals.bind(&qh, 1..=7, ()).unwrap();
            token.set_serial(serial, &seat);
        }
        token.commit();
        self.sync();
        self.app.token.take().expect("activation token")
    }

    pub fn idle_notifier(&mut self) -> ext_idle_notifier_v1::ExtIdleNotifierV1 {
        let qh = self.queue.handle();
        let n = self.globals.bind(&qh, 1..=1, ()).expect("ext_idle_notifier_v1");
        self.sync();
        n
    }

    /// An idle notification labelled `label`: `idle_fired` gains it once `timeout_ms` passes without
    /// input, `idle_resumed` when activity follows.
    pub fn idle_notification(
        &mut self,
        notifier: &ext_idle_notifier_v1::ExtIdleNotifierV1,
        seat: &wl_seat::WlSeat,
        timeout_ms: u32,
        label: u32,
    ) -> ext_idle_notification_v1::ExtIdleNotificationV1 {
        let qh = self.queue.handle();
        let n = notifier.get_idle_notification(timeout_ms, seat, &qh, label);
        self.sync();
        n
    }

    pub fn idle_inhibit_manager(&mut self) -> zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1 {
        let qh = self.queue.handle();
        let m = self.globals.bind(&qh, 1..=1, ()).expect("zwp_idle_inhibit_manager_v1");
        self.sync();
        m
    }

    /// Lock the session over `output` (a lock screen client).
    pub fn lock(&mut self, output: &wl_output::WlOutput) -> ext_session_lock_v1::ExtSessionLockV1 {
        self.lock_with_surface(output).0
    }

    /// The same: returns the lock, the surface covering the output and what makes it a lock surface.
    pub fn lock_with_surface(
        &mut self,
        output: &wl_output::WlOutput,
    ) -> (
        ext_session_lock_v1::ExtSessionLockV1,
        wl_surface::WlSurface,
        ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
    ) {
        let qh = self.queue.handle();
        let manager = self
            .globals
            .bind::<wayland_protocols::ext::session_lock::v1::client::ext_session_lock_manager_v1::ExtSessionLockManagerV1, _, _>(&qh, 1..=1, ())
            .expect("ext_session_lock_manager_v1");
        let lock = manager.lock(&qh, ());
        let (surface, role) = self.cover(&lock, output);
        (lock, surface, role)
    }

    /// Covers one more output.
    pub fn cover(
        &mut self,
        lock: &ext_session_lock_v1::ExtSessionLockV1,
        output: &wl_output::WlOutput,
    ) -> (wl_surface::WlSurface, ext_session_lock_surface_v1::ExtSessionLockSurfaceV1) {
        let qh = self.queue.handle();
        let surface = self.app.compositor.create_surface(&qh, ());
        let role = lock.get_lock_surface(&surface, output, &qh, ());
        self.sync();
        // The configure told the output's size; draw a frame over it.
        let (w, h) = self
            .app
            .lock_events
            .iter()
            .rev()
            .find_map(|e| {
                e.strip_prefix("configure ")
                    .and_then(|s| s.split_once('x'))
                    .map(|(a, b)| (a.parse().unwrap(), b.parse().unwrap()))
            })
            .expect("lock surface configure");
        let buf = self.buffer("lock", w, h);
        surface.attach(Some(&buf), 0, 0);
        surface.commit();
        self.sync();
        (surface, role)
    }

    /// Roundtrips until the text input got a leave event.
    pub fn wait_ti_leave(&mut self) {
        let start = Instant::now();
        while !self.app.ti_leave {
            self.sync();
            assert!(start.elapsed() < Duration::from_secs(5), "timed out waiting for text input leave");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Roundtrips until a pointer-constraint event named `what` arrives.
    pub fn wait_constraint(&mut self, what: &str) {
        let start = Instant::now();
        while !self.app.constraint_events.iter().any(|e| e == what) {
            self.sync();
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "timed out waiting for {what}: {:?}",
                self.app.constraint_events
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Roundtrips until a lock event named `what` arrives.
    pub fn wait_lock(&mut self, what: &str) {
        let start = Instant::now();
        while !self.app.lock_events.iter().any(|e| e == what) {
            self.sync();
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "timed out waiting for {what}: {:?}",
                self.app.lock_events
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A grabbed popup (a menu opened by a click): created, grabbed and committed.
    pub fn popup(&mut self, parent: &Window, seat: &wl_seat::WlSeat, grabbed: bool) -> xdg_popup::XdgPopup {
        let qh = self.queue.handle();
        let pos = self.app.wm.create_positioner(&qh, ());
        pos.set_size(120, 60);
        pos.set_anchor(xdg_positioner::Anchor::TopLeft);
        pos.set_gravity(xdg_positioner::Gravity::BottomRight);
        let surface = self.app.compositor.create_surface(&qh, ());
        let xdg = self.app.wm.get_xdg_surface(&surface, &qh, ());
        let popup = xdg.get_popup(Some(&parent.xdg), &pos, &qh, ());
        if grabbed {
            popup.grab(seat, 1);
        }
        surface.commit();
        self.sync();
        popup
    }

    /// The foreign-toplevel handle titled `title` and what was said about it.
    pub fn tl(&self, title: &str) -> (tl_handle::ZwlrForeignToplevelHandleV1, TlInfo) {
        let h = self.app.tl.iter().find(|h| self.app.tl_info[&h.id()].title == title).unwrap().clone();
        let i = self.app.tl_info[&h.id()].clone();
        (h, i)
    }

    /// The workspace named `name` and its state bits.
    pub fn ws(&self, name: &str) -> (ws_handle::ExtWorkspaceHandleV1, u32) {
        let h = self.app.ws.iter().find(|h| self.app.ws_info[&h.id()].name == name).unwrap().clone();
        let s = self.app.ws_info[&h.id()].state;
        (h, s)
    }

    pub fn sync(&mut self) {
        self.queue.roundtrip(&mut self.app).unwrap();
    }

    pub fn dispatch_pending(&mut self) {
        self.conn.flush().unwrap();
        if let Some(g) = self.queue.prepare_read() {
            let _ = g.read();
        }
        self.queue.dispatch_pending(&mut self.app).unwrap();
    }
}

pub fn qh_of(c: &Client) -> QueueHandle<App> {
    c.queue.handle()
}

/// One client per window, so each follows its own configure.
pub struct Apps(pub Vec<(Client, Window, String)>);

impl Apps {
    pub fn open(&mut self, uwc: &mut Uwc, title: &str) {
        let mut c = uwc.connect();
        let w = c.window(title, 300, 200);
        let n = self.0.len() + 1;
        uwc.wait(title, |s| s["windows"].as_array().unwrap().len() == n);
        self.0.push((c, w, title.to_string()));
        self.follow();
    }

    /// Draw every window at the size it was last asked for, like a toolkit.
    pub fn follow(&mut self) {
        for (c, w, name) in &mut self.0 {
            c.follow_configure(name, w);
        }
    }

    /// Follow configures until `title` has `want`, since sizes arrive a round trip after the move.
    pub fn wait_rect(&mut self, uwc: &mut Uwc, title: &str, want: (i64, i64, i64, i64)) -> Value {
        let start = Instant::now();
        loop {
            self.follow();
            let s = uwc.state();
            if rect4(&s, title) == want {
                return s;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "{title} is {:?}, wanted {want:?}", rect4(&s, title));
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// A virtual pointer on `c`'s connection that presses `button` at `from`, moves to `to` and lets go
/// (screen px on the 1000x600 output).
pub fn pointer_drag(c: &mut Client, button: u32, from: (u32, u32), to: (u32, u32)) {
    use wayland_client::protocol::wl_pointer::ButtonState;
    let p = c.virtual_pointer();
    p.motion_absolute(0, from.0, from.1, 1000, 600);
    p.frame();
    p.button(1, button, ButtonState::Pressed);
    p.frame();
    c.sync();
    // In steps, like a hand.
    for k in 1..=4u32 {
        let at = |a: u32, b: u32| (a as i64 + (b as i64 - a as i64) * k as i64 / 4) as u32;
        p.motion_absolute(1 + k, at(from.0, to.0), at(from.1, to.1), 1000, 600);
        p.frame();
        c.sync();
    }
    p.button(10, button, ButtonState::Released);
    p.frame();
    c.sync();
}

impl Client {
    /// Log what the mouse pointer does (`app.pointer`).
    pub fn mouse(&mut self) {
        let qh = self.queue.handle();
        let seat: wl_seat::WlSeat = self.globals.bind(&qh, 1..=7, ()).unwrap();
        seat.get_pointer(&qh, ());
        self.sync();
    }

    /// Log what the keyboard does (`app.keys`).
    pub fn keyboard(&mut self) {
        let qh = self.queue.handle();
        let seat: wl_seat::WlSeat = self.globals.bind(&qh, 1..=7, ()).unwrap();
        seat.get_keyboard(&qh, ());
        self.sync();
    }

    /// Offer to do something when a key is pressed.
    pub fn offer(
        &mut self,
        app_id: &str,
        id: &str,
        description: &str,
        trigger: &str,
    ) -> shortcuts::hyprland_global_shortcut_v1::HyprlandGlobalShortcutV1 {
        let qh = self.queue.handle();
        let m: shortcuts::hyprland_global_shortcuts_manager_v1::HyprlandGlobalShortcutsManagerV1 =
            self.globals.bind(&qh, 1..=1, ()).unwrap();
        let s = m.register_shortcut(id.into(), app_id.into(), description.into(), trigger.into(), &qh, id.into());
        self.sync();
        s
    }

    pub fn shortcut_log(&mut self) -> Vec<String> {
        self.sync();
        std::mem::take(&mut self.app.shortcuts)
    }

    pub fn key_log(&mut self) -> Vec<String> {
        self.sync();
        std::mem::take(&mut self.app.keys)
    }

    /// Log what pens do (`app.pen`): a client that knows tablets.
    pub fn tablets(&mut self) {
        let qh = self.queue.handle();
        let seat: wl_seat::WlSeat = self.globals.bind(&qh, 1..=7, ()).unwrap();
        let m: tablet_manager::ZwpTabletManagerV2 = self.globals.bind(&qh, 1..=1, ()).unwrap();
        m.get_tablet_seat(&seat, &qh, ());
        self.sync();
    }

    pub fn pen_log(&mut self) -> Vec<String> {
        self.sync();
        std::mem::take(&mut self.app.pen)
    }

    pub fn mouse_log(&mut self) -> Vec<String> {
        self.sync();
        std::mem::take(&mut self.app.pointer)
    }
}

pub struct Pointer {
    pub c: Client,
    pub p: ZwlrVirtualPointerV1,
}

impl Pointer {
    pub fn new(uwc: &Uwc) -> Pointer {
        let c = uwc.connect();
        let p = c.virtual_pointer();
        Pointer { c, p }
    }

    pub fn to(&mut self, uwc: &mut Uwc, x: f64, y: f64) {
        let at = cursor(&uwc.state());
        assert_eq!(self.by(uwc, x - at.0, y - at.1), (x, y));
    }

    pub fn press(&mut self, uwc: &mut Uwc, button: u32, state: wl_pointer::ButtonState) {
        self.p.button(0, button, state);
        self.p.frame();
        self.c.sync();
        uwc.state();
    }

    /// Move by; where the cursor is then.
    pub fn by(&mut self, uwc: &mut Uwc, dx: f64, dy: f64) -> (f64, f64) {
        self.p.motion(0, dx, dy);
        self.p.frame();
        self.c.sync();
        cursor(&uwc.state())
    }
}

pub fn top_bar(c: &mut Client, height: u32) -> Layer {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    let anchor = Anchor::Top | Anchor::Left | Anchor::Right;
    c.layer("bar", zwlr_layer_shell_v1::Layer::Top, anchor, (0, height), height as i32, KeyboardInteractivity::None)
}
