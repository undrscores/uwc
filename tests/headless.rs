//! End-to-end tests: run `uwc --headless`, connect real Wayland clients, drive it over the IPC socket
//! and read its state back, the same way uwm's Python suites do.

use std::{
    io::{BufRead, BufReader, Write},
    os::{fd::AsFd, unix::net::UnixStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use serde_json::Value;
use wayland_client::protocol::{wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source};
use wayland_client::{
    globals::GlobalList,
    globals::{registry_queue_init, GlobalListContents},
    protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
        wl_shm_pool, wl_surface, wl_touch,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1, ext_background_effect_surface_v1,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1 as ext_tl_handle, ext_foreign_toplevel_list_v1 as ext_tl_list,
};
use wayland_protocols::ext::idle_notify::v1::client::{ext_idle_notification_v1, ext_idle_notifier_v1};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1 as ext_tl_source_manager,
    ext_image_capture_source_v1 as ext_source, ext_output_image_capture_source_manager_v1 as ext_output_source_manager,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1 as ext_frame, ext_image_copy_capture_manager_v1 as ext_copy_manager,
    ext_image_copy_capture_session_v1 as ext_session,
};
use wayland_protocols::ext::session_lock::v1::client::{ext_session_lock_surface_v1, ext_session_lock_v1};
use wayland_protocols::ext::workspace::v1::client::{
    ext_workspace_group_handle_v1 as ws_group, ext_workspace_handle_v1 as ws_handle,
    ext_workspace_manager_v1 as ws_manager,
};
use wayland_protocols::wp::pointer_warp::v1::client::wp_pointer_warp_v1;
use wayland_protocols::wp::{
    commit_timing::v1::client::{wp_commit_timer_v1, wp_commit_timing_manager_v1},
    fifo::v1::client::{wp_fifo_manager_v1, wp_fifo_v1},
    fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1},
    idle_inhibit::zv1::client::{zwp_idle_inhibit_manager_v1, zwp_idle_inhibitor_v1},
    pointer_constraints::zv1::client::{zwp_confined_pointer_v1, zwp_locked_pointer_v1},
    presentation_time::client::{wp_presentation, wp_presentation_feedback},
    security_context::v1::client::{wp_security_context_manager_v1, wp_security_context_v1},
    text_input::zv3::client::{zwp_text_input_manager_v3, zwp_text_input_v3},
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols::xdg::toplevel_drag::v1::client::{xdg_toplevel_drag_manager_v1, xdg_toplevel_drag_v1};
use wayland_protocols::xdg::{
    activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1},
    shell::client::{xdg_popup, xdg_positioner},
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1 as tl_handle, zwlr_foreign_toplevel_manager_v1 as tl_manager,
};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1 as sc_frame, zwlr_screencopy_manager_v1 as sc_manager,
};

// ---- the compositor under test -----------------------------------------------------------

struct Uwc {
    child: Child,
    dir: PathBuf,
    display: String,
    ipc: UnixStream,
    reader: BufReader<UnixStream>,
    /// A test that makes uwc panic on purpose sets this.
    allow_panics: bool,
}

impl Uwc {
    fn start(name: &str, config: Option<&str>) -> Uwc {
        let dir = std::env::temp_dir().join(format!("uwc-test-{}-{name}", std::process::id()));
        Uwc::start_with_state(name, config, &dir.join("state"))
    }

    /// With the session file under `state` (it outlives this compositor).
    fn start_with_state(name: &str, config: Option<&str>, state: &std::path::Path) -> Uwc {
        Uwc::start_full(name, config, state, "1000x600")
    }

    /// Several virtual outputs: `screens` is a `--headless` size list.
    fn start_screens(name: &str, screens: &str) -> Uwc {
        let dir = std::env::temp_dir().join(format!("uwc-test-{}-{name}", std::process::id()));
        Uwc::start_full(name, None, &dir.join("state"), screens)
    }

    fn start_full(name: &str, config: Option<&str>, state: &std::path::Path, screens: &str) -> Uwc {
        Uwc::start_full_env(name, config, state, screens, &[])
    }

    /// Like `start`, with extra environment variables for the compositor.
    fn start_env(name: &str, config: Option<&str>, env: &[(&str, &str)]) -> Uwc {
        let dir = std::env::temp_dir().join(format!("uwc-test-{}-{name}", std::process::id()));
        Uwc::start_full_env(name, config, &dir.join("state"), "1000x600", env)
    }

    fn start_full_env(
        name: &str,
        config: Option<&str>,
        state: &std::path::Path,
        screens: &str,
        env: &[(&str, &str)],
    ) -> Uwc {
        let dir = std::env::temp_dir().join(format!("uwc-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_uwc"));
        cmd.arg("--headless")
            .arg(screens)
            .env("XDG_RUNTIME_DIR", &dir)
            .env("XDG_STATE_HOME", state)
            .env("UWC_DEBUG_PANIC", "1")
            .env("UWC_DEBUG_INPUT", "1")
            .envs(env.iter().copied())
            .stdout(Stdio::from(std::fs::File::create(dir.join("uwc.log")).unwrap()))
            .stderr(Stdio::from(std::fs::OpenOptions::new().append(true).open(dir.join("uwc.log")).unwrap()));
        if let Some(c) = config {
            let f = dir.join("config.kdl");
            std::fs::write(&f, c).unwrap();
            cmd.arg("-c").arg(f);
        } else {
            cmd.env("UWC_CONFIG", dir.join("none.kdl"));
        }
        let child = cmd.spawn().expect("spawn uwc");
        // The sockets appear once the compositor is up.
        let start = Instant::now();
        let (display, ipc_path) = loop {
            let found = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).find_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.strip_prefix("uwc-").and_then(|r| r.strip_suffix(".sock")).map(|d| (d.to_string(), e.path()))
            });
            if let Some(f) = found {
                break f;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "uwc did not start");
            std::thread::sleep(Duration::from_millis(20));
        };
        let ipc = loop {
            match UnixStream::connect(&ipc_path) {
                Ok(s) => break s,
                Err(_) => {
                    assert!(start.elapsed() < Duration::from_secs(10), "ipc not accepting");
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        };
        ipc.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let reader = BufReader::new(ipc.try_clone().unwrap());
        Uwc { child, dir, display, ipc, reader, allow_panics: false }
    }

    fn connect(&self) -> Client {
        Client::new(&self.dir, &self.display)
    }

    fn line(&mut self) -> Value {
        let mut l = String::new();
        self.reader.read_line(&mut l).expect("ipc read");
        serde_json::from_str(&l).unwrap_or_else(|e| panic!("bad json {l:?}: {e}"))
    }

    fn cmd(&mut self, c: &str) -> Value {
        writeln!(self.ipc, "{c}").unwrap();
        self.line()
    }

    fn ok(&mut self, c: &str) {
        let r = self.cmd(c);
        assert_eq!(r, serde_json::json!({"ok": true}), "{c}");
    }

    fn state(&mut self) -> Value {
        self.cmd("state")
    }

    /// Poll the state until `f` accepts it (clients and the compositor run asynchronously).
    fn wait(&mut self, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        let start = Instant::now();
        loop {
            let s = self.state();
            if f(&s) {
                return s;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "timed out waiting for {what}: {s:#}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Uwc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // A panic uwc survived would otherwise go unnoticed: every test checks the log for one.
        let log = std::fs::read_to_string(self.dir.join("uwc.log")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&self.dir);
        if !self.allow_panics && !std::thread::panicking() && log.contains("panic:") {
            let first = log.lines().find(|l| l.contains("panic:")).unwrap_or_default();
            panic!("uwc panicked during the test (and survived it): {first}");
        }
    }
}

fn win<'a>(s: &'a Value, title: &str) -> &'a Value {
    s["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["title"] == title)
        .unwrap_or_else(|| panic!("no window {title}: {s:#}"))
}

fn num(v: &Value) -> f64 {
    v.as_f64().unwrap()
}

// ---- a minimal Wayland client ------------------------------------------------------------

mod hyprland {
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
use hyprland::{
    hyprland_toplevel_export_frame_v1 as export_frame, hyprland_toplevel_export_manager_v1 as export_manager,
};

struct App {
    compositor: wl_compositor::WlCompositor,
    shm: wl_shm::WlShm,
    wm: xdg_wm_base::XdgWmBase,
    layer_shell: zwlr_layer_shell_v1::ZwlrLayerShellV1,
    /// ext-workspace: the handles in announcement order, and what the compositor said about each.
    ws: Vec<ws_handle::ExtWorkspaceHandleV1>,
    ws_info: std::collections::HashMap<wayland_client::backend::ObjectId, WsInfo>,
    ws_done: usize,
    ws_group_outputs: usize,
    /// The last fractional preferred scale (in 1/120) and integer preferred buffer scale told.
    frac: Option<u32>,
    /// wlr-foreign-toplevel: handles in announcement order and what was said about each.
    tl: Vec<tl_handle::ZwlrForeignToplevelHandleV1>,
    /// hyprland-toplevel-export: the last frame's buffer offer, and how it ended.
    export_buffer: Option<(u32, u32, u32, u32)>,
    export_done: bool,
    export_failed: bool,
    export_ready: bool,
    tl_info: std::collections::HashMap<wayland_client::backend::ObjectId, TlInfo>,
    buffer_scale: Option<i32>,
    closed: Vec<String>,
    /// The size the compositor last asked a toplevel for.
    asked: Option<(i32, i32)>,
    /// What the last configure of a toplevel said.
    fullscreen: bool,
    /// How often it went from fullscreen to not.
    fullscreen_ends: u32,
    /// The size the last layer-surface configure gave.
    layer_size: Option<(u32, u32)>,
    /// The activation token string the last token request produced.
    token: Option<String>,
    /// Which idle notifications fired (their labels), and which resumed after.
    idle_fired: Vec<u32>,
    idle_resumed: Vec<u32>,
    /// popup_done arrived for the grabbed popup.
    popup_done: bool,
    /// ext-session-lock: the events so far ("locked", "finished", "configure WxH"), and the
    /// serial to ack.
    lock_events: Vec<String>,
    lock_serial: Option<u32>,
    /// Of the last time the pointer came to this client.
    pointer_serial: u32,
    button_serial: u32,
    /// What a drag-and-drop does: "enter N" with the id of the surface, "leave", "drop"; for its source "dropped"
    /// and "cancelled".
    dnd: Vec<String>,
    /// Of the last time the keyboard came to this client.
    key_serial: u32,
    /// The locked modifiers (Num Lock is 0x10, Caps Lock 0x2).
    locked_mods: u32,
    /// zwp-pointer-constraints: the events so far ("confined", "locked", "unconfined",
    /// "unlocked").
    constraint_events: Vec<String>,
    /// zwp-text-input-v3: enter / leave.
    ti_enter: bool,
    ti_leave: bool,
    /// ext-foreign-toplevel-list: (identifier, title, app-id, closed) per handle.
    ext_tl: Vec<(ext_tl_handle::ExtForeignToplevelHandleV1, String, String, String, bool)>,
    /// ext-image-copy-capture: what the session offered and how frames ended.
    cap_events: Vec<String>,
    /// wp_presentation_feedback outcomes ("presented", "discarded") and finished frame callbacks.
    presentation: Vec<String>,
    frames_done: u32,
    /// wlr-screencopy's linux_dmabuf offers: (fourcc, width, height).
    linux_dmabuf: Vec<(u32, u32, u32)>,
    /// ext-background-effect: the capabilities flags the manager advertised.
    bg_caps: Option<u32>,
    /// Layer surfaces the compositor closed.
    layers_closed: u32,
    /// What wl_pointer and the tablet tools said, as words: "enter 10,20", "motion 11,20", "pressure 0.5", ...
    pointer: Vec<String>,
    /// What wl_keyboard said: "enter", "down 30", "up 30", "mods 0x40", "leave".
    keys: Vec<String>,
    pen: Vec<String>,
    tools: Vec<tablet_tool::ZwpTabletToolV2>,
}

#[derive(Default, Debug, Clone)]
struct TlInfo {
    title: String,
    app_id: String,
    states: Vec<u32>,
    outputs: usize,
    done: usize,
    closed: bool,
}

#[derive(Default, Debug, Clone)]
struct WsInfo {
    id: String,
    name: String,
    state: u32,
    coordinates: Vec<u8>,
}

struct Layer {
    surface: wl_surface::WlSurface,
    layer: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
    _buf: wl_buffer::WlBuffer,
}

struct Window {
    surface: wl_surface::WlSurface,
    xdg: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
    _buf: wl_buffer::WlBuffer,
}

struct Client {
    globals: GlobalList,
    conn: Connection,
    queue: EventQueue<App>,
    app: App,
    _dir: PathBuf,
}

impl Client {
    fn new(runtime_dir: &std::path::Path, display: &str) -> Client {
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
            keys: Vec::new(),
            pen: Vec::new(),
            tools: Vec::new(),
        };
        queue.roundtrip(&mut app).unwrap();
        Client { conn, queue, app, globals, _dir: runtime_dir.to_path_buf() }
    }

    /// A layer surface the way a bar or launcher makes one: set it up, commit, take the configured
    /// size, attach a buffer of that size.
    fn layer(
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
    fn window(&mut self, title: &str, w: i32, h: i32) -> Window {
        self.window_with_parent(title, w, h, None)
    }

    /// A toplevel that declares `parent` as the window it is a dialog of (xdg_toplevel.set_parent).
    fn window_with_parent(&mut self, title: &str, w: i32, h: i32, parent: Option<&Window>) -> Window {
        self.window_asking(title, w, h, |t| t.set_parent(parent.map(|p| &p.toplevel)))
    }

    /// A toplevel that makes these requests before its first commit.
    fn window_asking(&mut self, title: &str, w: i32, h: i32, ask: impl Fn(&xdg_toplevel::XdgToplevel)) -> Window {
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

    fn buffer(&mut self, name: &str, w: i32, h: i32) -> wl_buffer::WlBuffer {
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
    fn follow_configure(&mut self, name: &str, win: &mut Window) {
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
    fn redraw(&mut self, name: &str, win: &mut Window, w: i32, h: i32) {
        self.app.asked = Some((w, h));
        self.follow_configure(name, win);
    }

    fn bind_workspaces(&mut self) -> ws_manager::ExtWorkspaceManagerV1 {
        let qh = self.queue.handle();
        let m = self.globals.bind(&qh, 1..=1, ()).expect("ext_workspace_manager_v1");
        self.sync();
        m
    }

    fn bind_output(&mut self) -> wl_output::WlOutput {
        let qh = self.queue.handle();
        let o = self.globals.bind(&qh, 1..=4, ()).expect("wl_output");
        self.sync();
        o
    }

    fn bind_seat(&mut self) -> wayland_client::protocol::wl_seat::WlSeat {
        let qh = self.queue.handle();
        let s = self.globals.bind(&qh, 1..=7, ()).expect("wl_seat");
        self.sync();
        s
    }

    /// xdg-activation, the way a launcher binds it.
    fn activation(&mut self) -> xdg_activation_v1::XdgActivationV1 {
        let qh = self.queue.handle();
        let a = self.globals.bind(&qh, 1..=1, ()).expect("xdg_activation_v1");
        self.sync();
        a
    }

    /// A fresh activation token (the string a launcher hands to the app it starts).
    fn get_token(&mut self, act: &xdg_activation_v1::XdgActivationV1) -> String {
        self.get_token_for(act, None)
    }

    /// One that says which event it comes from, as an app does that was clicked or typed into.
    fn get_token_for(&mut self, act: &xdg_activation_v1::XdgActivationV1, serial: Option<u32>) -> String {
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

    fn idle_notifier(&mut self) -> ext_idle_notifier_v1::ExtIdleNotifierV1 {
        let qh = self.queue.handle();
        let n = self.globals.bind(&qh, 1..=1, ()).expect("ext_idle_notifier_v1");
        self.sync();
        n
    }

    /// An idle notification labelled `label`: `idle_fired` gains it once `timeout_ms` passes without
    /// input, `idle_resumed` when activity follows.
    fn idle_notification(
        &mut self,
        notifier: &ext_idle_notifier_v1::ExtIdleNotifierV1,
        seat: &wayland_client::protocol::wl_seat::WlSeat,
        timeout_ms: u32,
        label: u32,
    ) -> ext_idle_notification_v1::ExtIdleNotificationV1 {
        let qh = self.queue.handle();
        let n = notifier.get_idle_notification(timeout_ms, seat, &qh, label);
        self.sync();
        n
    }

    fn idle_inhibit_manager(&mut self) -> zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1 {
        let qh = self.queue.handle();
        let m = self.globals.bind(&qh, 1..=1, ()).expect("zwp_idle_inhibit_manager_v1");
        self.sync();
        m
    }

    /// Lock the session over `output` (a lock screen client): returns the lock, the surface
    /// covering the output and its buffer.
    fn lock(&mut self, output: &wl_output::WlOutput) -> ext_session_lock_v1::ExtSessionLockV1 {
        self.lock_with_surface(output).0
    }

    fn lock_with_surface(
        &mut self,
        output: &wl_output::WlOutput,
    ) -> (ext_session_lock_v1::ExtSessionLockV1, wl_surface::WlSurface) {
        let qh = self.queue.handle();
        let manager = self
            .globals
            .bind::<wayland_protocols::ext::session_lock::v1::client::ext_session_lock_manager_v1::ExtSessionLockManagerV1, _, _>(&qh, 1..=1, ())
            .expect("ext_session_lock_manager_v1");
        let lock = manager.lock(&qh, ());
        let surface = self.app.compositor.create_surface(&qh, ());
        let _ls = lock.get_lock_surface(&surface, output, &qh, ());
        self.sync();
        // The configure told the output's size; draw a frame over it.
        let (w, h) = self
            .app
            .lock_events
            .iter()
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
        (lock, surface)
    }

    /// Roundtrips until the text input got a leave event.
    fn wait_ti_leave(&mut self) {
        let start = Instant::now();
        while !self.app.ti_leave {
            self.sync();
            assert!(start.elapsed() < Duration::from_secs(5), "timed out waiting for text input leave");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Roundtrips until a pointer-constraint event named `what` arrives.
    fn wait_constraint(&mut self, what: &str) {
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
    fn wait_lock(&mut self, what: &str) {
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
    fn popup(
        &mut self,
        parent: &Window,
        seat: &wayland_client::protocol::wl_seat::WlSeat,
        grabbed: bool,
    ) -> xdg_popup::XdgPopup {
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
    fn tl(&self, title: &str) -> (tl_handle::ZwlrForeignToplevelHandleV1, TlInfo) {
        let h = self.app.tl.iter().find(|h| self.app.tl_info[&h.id()].title == title).unwrap().clone();
        let i = self.app.tl_info[&h.id()].clone();
        (h, i)
    }

    /// The workspace named `name` and its state bits.
    fn ws(&self, name: &str) -> (ws_handle::ExtWorkspaceHandleV1, u32) {
        let h = self.app.ws.iter().find(|h| self.app.ws_info[&h.id()].name == name).unwrap().clone();
        let s = self.app.ws_info[&h.id()].state;
        (h, s)
    }

    fn sync(&mut self) {
        self.queue.roundtrip(&mut self.app).unwrap();
    }

    fn dispatch_pending(&mut self) {
        self.conn.flush().unwrap();
        if let Some(g) = self.queue.prepare_read() {
            let _ = g.read();
        }
        self.queue.dispatch_pending(&mut self.app).unwrap();
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for App {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        e: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = e {
            wm.pong(serial);
        }
    }
}
impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(
        _: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        e: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = e {
            xdg.ack_configure(serial);
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, ()> for App {
    fn event(
        app: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        e: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            xdg_toplevel::Event::Close => app.closed.push("close".into()),
            xdg_toplevel::Event::Configure { width, height, states } => {
                let states = states.as_chunks::<4>().0.iter().map(|s| u32::from_ne_bytes(*s));
                let was = app.fullscreen;
                app.fullscreen = states.into_iter().any(|s| s == xdg_toplevel::State::Fullscreen as u32);
                app.fullscreen_ends += (was && !app.fullscreen) as u32;
                if width > 0 && height > 0 {
                    app.asked = Some((width, height));
                }
            }
            _ => {}
        }
    }
}
impl Dispatch<ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1,
        e: ext_background_effect_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_background_effect_manager_v1::Event::Capabilities { flags } = e {
            app.bg_caps = Some(match flags {
                wayland_client::WEnum::Value(v) => v.bits(),
                wayland_client::WEnum::Unknown(v) => v,
            });
        }
    }
}
macro_rules! noop {
    ($($t:ty),*) => {$(
        impl Dispatch<$t, ()> for App {
            fn event(_: &mut Self, _: &$t, _: <$t as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for App {
    fn event(
        app: &mut Self,
        l: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        e: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                l.ack_configure(serial);
                app.layer_size = Some((width, height));
            }
            zwlr_layer_surface_v1::Event::Closed => app.layers_closed += 1,
            _ => {}
        }
    }
}
impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &xdg_activation_token_v1::XdgActivationTokenV1,
        e: xdg_activation_token_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = e {
            app.token = Some(token);
        }
    }
}
impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, u32> for App {
    fn event(
        app: &mut Self,
        _: &ext_idle_notification_v1::ExtIdleNotificationV1,
        e: ext_idle_notification_v1::Event,
        label: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            ext_idle_notification_v1::Event::Idled => app.idle_fired.push(*label),
            ext_idle_notification_v1::Event::Resumed => app.idle_resumed.push(*label),
            _ => {}
        }
    }
}
impl Dispatch<ext_session_lock_v1::ExtSessionLockV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ext_session_lock_v1::ExtSessionLockV1,
        e: ext_session_lock_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            ext_session_lock_v1::Event::Locked => app.lock_events.push("locked".into()),
            ext_session_lock_v1::Event::Finished => app.lock_events.push("finished".into()),
            _ => {}
        }
    }
}
impl Dispatch<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, ()> for App {
    fn event(
        app: &mut Self,
        s: &ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
        e: ext_session_lock_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure { serial, width, height } = e {
            s.ack_configure(serial);
            app.lock_events.push(format!("configure {width}x{height}"));
            app.lock_serial = Some(serial);
        }
    }
}
impl Dispatch<zwp_confined_pointer_v1::ZwpConfinedPointerV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &zwp_confined_pointer_v1::ZwpConfinedPointerV1,
        e: zwp_confined_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_confined_pointer_v1::Event::Confined = e {
            app.constraint_events.push("confined".into());
        }
    }
}
impl Dispatch<zwp_locked_pointer_v1::ZwpLockedPointerV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &zwp_locked_pointer_v1::ZwpLockedPointerV1,
        e: zwp_locked_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            zwp_locked_pointer_v1::Event::Locked => app.constraint_events.push("locked".into()),
            zwp_locked_pointer_v1::Event::Unlocked => app.constraint_events.push("unlocked".into()),
            _ => {}
        }
    }
}
impl Dispatch<zwp_text_input_v3::ZwpTextInputV3, ()> for App {
    fn event(
        app: &mut Self,
        _: &zwp_text_input_v3::ZwpTextInputV3,
        e: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            zwp_text_input_v3::Event::Enter { .. } => app.ti_enter = true,
            zwp_text_input_v3::Event::Leave { .. } => app.ti_leave = true,
            _ => {}
        }
    }
}
impl Dispatch<xdg_popup::XdgPopup, ()> for App {
    fn event(
        app: &mut Self,
        _: &xdg_popup::XdgPopup,
        e: xdg_popup::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_popup::Event::PopupDone = e {
            app.popup_done = true;
        }
    }
}
noop!(ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1);
noop!(zwlr_layer_shell_v1::ZwlrLayerShellV1);
noop!(
    wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1
);
noop!(wl_output::WlOutput);
noop!(wayland_client::protocol::wl_seat::WlSeat);
noop!(wayland_client::protocol::wl_region::WlRegion);
impl Dispatch<wl_touch::WlTouch, ()> for App {
    fn event(app: &mut Self, _: &wl_touch::WlTouch, e: wl_touch::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        app.pen.push(match e {
            wl_touch::Event::Down { id, x, y, .. } => format!("touch {id} {x},{y}"),
            wl_touch::Event::Motion { id, x, y, .. } => format!("move {id} {x},{y}"),
            wl_touch::Event::Up { id, .. } => format!("lift {id}"),
            _ => return,
        });
    }
}

use wayland_protocols::wp::tablet::zv2::client::{
    zwp_tablet_manager_v2 as tablet_manager, zwp_tablet_seat_v2 as tablet_seat, zwp_tablet_tool_v2 as tablet_tool,
    zwp_tablet_v2 as tablet,
};
impl Dispatch<tablet_seat::ZwpTabletSeatV2, ()> for App {
    fn event(
        app: &mut Self,
        _: &tablet_seat::ZwpTabletSeatV2,
        e: tablet_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        app.pen.push(match e {
            tablet_seat::Event::TabletAdded { .. } => "tablet".into(),
            tablet_seat::Event::ToolAdded { id } => {
                app.tools.push(id);
                "tool".into()
            }
            _ => return,
        });
    }
    wayland_client::event_created_child!(App, tablet_seat::ZwpTabletSeatV2, [
        tablet_seat::EVT_TABLET_ADDED_OPCODE => (tablet::ZwpTabletV2, ()),
        tablet_seat::EVT_TOOL_ADDED_OPCODE => (tablet_tool::ZwpTabletToolV2, ()),
    ]);
}
impl Dispatch<tablet_tool::ZwpTabletToolV2, ()> for App {
    fn event(
        app: &mut Self,
        _: &tablet_tool::ZwpTabletToolV2,
        e: tablet_tool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use tablet_tool::{ButtonState::Pressed, Event as E};
        use wayland_client::WEnum::Value as V;
        app.pen.push(match e {
            E::Type { tool_type: V(t) } => format!("type {t:?}"),
            E::HardwareSerial { hardware_serial_lo, .. } => format!("serial {hardware_serial_lo}"),
            E::Done => "done".into(),
            E::ProximityIn { .. } => "in".into(),
            E::ProximityOut => "out".into(),
            E::Down { .. } => "down".into(),
            E::Up => "up".into(),
            E::Motion { x, y } => format!("motion {x},{y}"),
            E::Pressure { pressure } => format!("pressure {pressure}"),
            E::Distance { distance } => format!("distance {distance}"),
            E::Tilt { tilt_x, tilt_y } => format!("tilt {tilt_x},{tilt_y}"),
            E::Rotation { degrees } => format!("rotation {degrees}"),
            E::Slider { position } => format!("slider {position}"),
            E::Wheel { degrees, clicks } => format!("wheel {degrees},{clicks}"),
            E::Button { button, state, .. } => {
                format!("{} {button}", if state == V(Pressed) { "press" } else { "release" })
            }
            E::Frame { .. } => "frame".into(),
            _ => return,
        });
    }
}
noop!(tablet_manager::ZwpTabletManagerV2, tablet::ZwpTabletV2);
impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_pointer::WlPointer,
        e: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wl_pointer::Event as E;
        let on = |s| matches!(s, wayland_client::WEnum::Value(wl_pointer::ButtonState::Pressed));
        app.pointer.push(match e {
            E::Enter { serial, surface_x, surface_y, .. } => {
                app.pointer_serial = serial;
                format!("enter {surface_x},{surface_y}")
            }
            E::Leave { .. } => "leave".into(),
            E::Motion { surface_x, surface_y, .. } => format!("motion {surface_x},{surface_y}"),
            E::Button { serial, button, state, .. } => {
                app.button_serial = serial;
                format!("{} {button:#x}", if on(state) { "press" } else { "release" })
            }
            _ => return,
        });
    }
}
impl Dispatch<wl_keyboard::WlKeyboard, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        e: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wl_keyboard::Event as E;
        let down = |s| matches!(s, wayland_client::WEnum::Value(wl_keyboard::KeyState::Pressed));
        app.keys.push(match e {
            E::Enter { serial, .. } => {
                app.key_serial = serial;
                "enter".into()
            }
            E::Leave { .. } => "leave".into(),
            E::Key { key, state, .. } => format!("{} {key}", if down(state) { "down" } else { "up" }),
            E::Modifiers { mods_depressed, mods_locked, .. } => {
                app.locked_mods = mods_locked;
                format!("mods {mods_depressed:#x}")
            }
            _ => return,
        });
    }
}
noop!(export_manager::HyprlandToplevelExportManagerV1);
noop!(sc_manager::ZwlrScreencopyManagerV1);
noop!(wp_pointer_warp_v1::WpPointerWarpV1);
noop!(wl_data_device_manager::WlDataDeviceManager, wl_data_offer::WlDataOffer);
noop!(xdg_toplevel_drag_manager_v1::XdgToplevelDragManagerV1, xdg_toplevel_drag_v1::XdgToplevelDragV1);

impl Dispatch<wl_data_device::WlDataDevice, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_data_device::WlDataDevice,
        e: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            wl_data_device::Event::Enter { surface, .. } => app.dnd.push(format!("enter {}", surface.id())),
            wl_data_device::Event::Leave => app.dnd.push("leave".into()),
            wl_data_device::Event::Drop => app.dnd.push("drop".into()),
            _ => {}
        }
    }
    wayland_client::event_created_child!(App, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_source::WlDataSource, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_data_source::WlDataSource,
        e: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            wl_data_source::Event::DndDropPerformed => app.dnd.push("dropped".into()),
            wl_data_source::Event::Cancelled => app.dnd.push("cancelled".into()),
            _ => {}
        }
    }
}
noop!(xdg_activation_v1::XdgActivationV1);
noop!(ext_idle_notifier_v1::ExtIdleNotifierV1);
noop!(wayland_protocols::ext::session_lock::v1::client::ext_session_lock_manager_v1::ExtSessionLockManagerV1);
noop!(wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1::ZwpPointerConstraintsV1);
noop!(
    wayland_protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1
);
noop!(zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1);
noop!(zwp_text_input_manager_v3::ZwpTextInputManagerV3);
noop!(zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1);
noop!(xdg_positioner::XdgPositioner);
mod unheard {
    //! Objects no test needs to hear from.
    use super::*;
    use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client as inhibit;
    use wayland_protocols::wp::{alpha_modifier::v1::client as alpha, viewporter::client as viewport};
    use wayland_protocols::xdg::{decoration::zv1::client as deco, toplevel_icon::v1::client as icon};
    noop!(
        alpha::wp_alpha_modifier_v1::WpAlphaModifierV1,
        alpha::wp_alpha_modifier_surface_v1::WpAlphaModifierSurfaceV1
    );
    noop!(viewport::wp_viewporter::WpViewporter, viewport::wp_viewport::WpViewport);
    noop!(inhibit::zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1);
    noop!(inhibit::zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1);
    noop!(deco::zxdg_decoration_manager_v1::ZxdgDecorationManagerV1);
    noop!(deco::zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1);
    noop!(icon::xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1, icon::xdg_toplevel_icon_v1::XdgToplevelIconV1);
}

impl Dispatch<sc_frame::ZwlrScreencopyFrameV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &sc_frame::ZwlrScreencopyFrameV1,
        e: sc_frame::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            sc_frame::Event::Buffer { format, width, height, stride } => {
                app.export_buffer = Some((format.into(), width, height, stride))
            }
            sc_frame::Event::LinuxDmabuf { format, width, height } => app.linux_dmabuf.push((format, width, height)),
            sc_frame::Event::BufferDone => app.export_done = true,
            sc_frame::Event::Failed => app.export_failed = true,
            sc_frame::Event::Ready { .. } => app.export_ready = true,
            _ => {}
        }
    }
}

impl Dispatch<export_frame::HyprlandToplevelExportFrameV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &export_frame::HyprlandToplevelExportFrameV1,
        e: export_frame::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            export_frame::Event::Buffer { format, width, height, stride } => {
                app.export_buffer = Some((format.into(), width, height, stride))
            }
            export_frame::Event::BufferDone => app.export_done = true,
            export_frame::Event::Failed => app.export_failed = true,
            export_frame::Event::Ready { .. } => app.export_ready = true,
            _ => {}
        }
    }
}

impl Dispatch<tl_manager::ZwlrForeignToplevelManagerV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &tl_manager::ZwlrForeignToplevelManagerV1,
        e: tl_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let tl_manager::Event::Toplevel { toplevel } = e {
            app.tl_info.insert(toplevel.id(), TlInfo::default());
            app.tl.push(toplevel);
        }
    }

    wayland_client::event_created_child!(App, tl_manager::ZwlrForeignToplevelManagerV1, [
        tl_manager::EVT_TOPLEVEL_OPCODE => (tl_handle::ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<tl_handle::ZwlrForeignToplevelHandleV1, ()> for App {
    fn event(
        app: &mut Self,
        h: &tl_handle::ZwlrForeignToplevelHandleV1,
        e: tl_handle::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let i = app.tl_info.entry(h.id()).or_default();
        match e {
            tl_handle::Event::Title { title } => i.title = title,
            tl_handle::Event::AppId { app_id } => i.app_id = app_id,
            tl_handle::Event::State { state } => {
                i.states = state.as_chunks::<4>().0.iter().map(|c| u32::from_ne_bytes(*c)).collect()
            }
            tl_handle::Event::OutputEnter { .. } => i.outputs += 1,
            tl_handle::Event::Done => i.done += 1,
            tl_handle::Event::Closed => i.closed = true,
            _ => {}
        }
    }
}

impl Dispatch<ws_manager::ExtWorkspaceManagerV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ws_manager::ExtWorkspaceManagerV1,
        e: ws_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            ws_manager::Event::Workspace { workspace } => {
                app.ws_info.insert(workspace.id(), WsInfo::default());
                app.ws.push(workspace);
            }
            ws_manager::Event::Done => app.ws_done += 1,
            _ => {}
        }
    }

    wayland_client::event_created_child!(App, ws_manager::ExtWorkspaceManagerV1, [
        ws_manager::EVT_WORKSPACE_GROUP_OPCODE => (ws_group::ExtWorkspaceGroupHandleV1, ()),
        ws_manager::EVT_WORKSPACE_OPCODE => (ws_handle::ExtWorkspaceHandleV1, ()),
    ]);
}

impl Dispatch<ws_group::ExtWorkspaceGroupHandleV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ws_group::ExtWorkspaceGroupHandleV1,
        e: ws_group::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ws_group::Event::OutputEnter { .. } = e {
            app.ws_group_outputs += 1;
        }
    }
}

impl Dispatch<ws_handle::ExtWorkspaceHandleV1, ()> for App {
    fn event(
        app: &mut Self,
        h: &ws_handle::ExtWorkspaceHandleV1,
        e: ws_handle::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let info = app.ws_info.entry(h.id()).or_default();
        match e {
            ws_handle::Event::Id { id } => info.id = id,
            ws_handle::Event::Name { name } => info.name = name,
            ws_handle::Event::Coordinates { coordinates } => info.coordinates = coordinates,
            ws_handle::Event::State { state } => info.state = state.into(),
            _ => {}
        }
    }
}
noop!(wl_compositor::WlCompositor, wl_shm::WlShm, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer);
noop!(wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
noop!(wp_fifo_manager_v1::WpFifoManagerV1, wp_fifo_v1::WpFifoV1);
noop!(wp_commit_timing_manager_v1::WpCommitTimingManagerV1, wp_commit_timer_v1::WpCommitTimerV1);
noop!(wp_presentation::WpPresentation);
noop!(wp_security_context_manager_v1::WpSecurityContextManagerV1, wp_security_context_v1::WpSecurityContextV1);

impl Dispatch<wl_callback::WlCallback, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        app.frames_done += 1;
    }
}

impl Dispatch<wp_presentation_feedback::WpPresentationFeedback, ()> for App {
    fn event(
        app: &mut Self,
        _: &wp_presentation_feedback::WpPresentationFeedback,
        e: wp_presentation_feedback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            wp_presentation_feedback::Event::Presented { tv_sec_hi, tv_sec_lo, tv_nsec, refresh, .. } => {
                let secs = ((tv_sec_hi as u64) << 32) | tv_sec_lo as u64;
                app.presentation.push(format!("presented {secs}.{tv_nsec:09} refresh {refresh}"));
            }
            wp_presentation_feedback::Event::Discarded => app.presentation.push("discarded".into()),
            _ => {}
        }
    }
}

impl Dispatch<ext_tl_list::ExtForeignToplevelListV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ext_tl_list::ExtForeignToplevelListV1,
        e: ext_tl_list::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_tl_list::Event::Toplevel { toplevel } = e {
            app.ext_tl.push((toplevel, String::new(), String::new(), String::new(), false));
        }
    }

    wayland_client::event_created_child!(App, ext_tl_list::ExtForeignToplevelListV1, [
        ext_tl_list::EVT_TOPLEVEL_OPCODE => (ext_tl_handle::ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ext_tl_handle::ExtForeignToplevelHandleV1, ()> for App {
    fn event(
        app: &mut Self,
        h: &ext_tl_handle::ExtForeignToplevelHandleV1,
        e: ext_tl_handle::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(t) = app.ext_tl.iter_mut().find(|t| &t.0 == h) else { return };
        match e {
            ext_tl_handle::Event::Identifier { identifier } => t.1 = identifier,
            ext_tl_handle::Event::Title { title } => t.2 = title,
            ext_tl_handle::Event::AppId { app_id } => t.3 = app_id,
            ext_tl_handle::Event::Closed => t.4 = true,
            _ => {}
        }
    }
}

impl Dispatch<ext_tl_source_manager::ExtForeignToplevelImageCaptureSourceManagerV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ext_tl_source_manager::ExtForeignToplevelImageCaptureSourceManagerV1,
        _: ext_tl_source_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ext_output_source_manager::ExtOutputImageCaptureSourceManagerV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ext_output_source_manager::ExtOutputImageCaptureSourceManagerV1,
        _: ext_output_source_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ext_source::ExtImageCaptureSourceV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ext_source::ExtImageCaptureSourceV1,
        _: ext_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ext_copy_manager::ExtImageCopyCaptureManagerV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ext_copy_manager::ExtImageCopyCaptureManagerV1,
        _: ext_copy_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<ext_session::ExtImageCopyCaptureSessionV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ext_session::ExtImageCopyCaptureSessionV1,
        e: ext_session::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            ext_session::Event::BufferSize { width, height } => app.cap_events.push(format!("size {width}x{height}")),
            ext_session::Event::ShmFormat { .. } => app.cap_events.push("shm".into()),
            ext_session::Event::DmabufDevice { device } => {
                app.cap_events.push(format!("dmabuf device {:#x}", u64::from_ne_bytes(device.try_into().unwrap())))
            }
            ext_session::Event::DmabufFormat { format, modifiers } => {
                let mods: Vec<u64> = modifiers.chunks(8).map(|m| u64::from_ne_bytes(m.try_into().unwrap())).collect();
                app.cap_events.push(format!("dmabuf {format:#x} {mods:x?}"))
            }
            ext_session::Event::Done => app.cap_events.push("done".into()),
            ext_session::Event::Stopped => app.cap_events.push("stopped".into()),
            _ => {}
        }
    }
}
impl Dispatch<ext_frame::ExtImageCopyCaptureFrameV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ext_frame::ExtImageCopyCaptureFrameV1,
        e: ext_frame::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            ext_frame::Event::Ready => app.cap_events.push("ready".into()),
            ext_frame::Event::Failed { .. } => app.cap_events.push("failed".into()),
            _ => {}
        }
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_surface::WlSurface,
        e: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_surface::Event::PreferredBufferScale { factor } = e {
            app.buffer_scale = Some(factor);
        }
    }
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        e: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = e {
            app.frac = Some(scale);
        }
    }
}

// ---- tests ---------------------------------------------------------------------------------

#[test]
fn state_shape_and_defaults() {
    let mut uwc = Uwc::start("shape", None);
    let s = uwc.state();
    assert_eq!(s["event"], "state");
    assert_eq!(s["config_error"], Value::Null);
    let m = &s["monitors"][0];
    assert_eq!(m["tags"].as_array().unwrap().len(), 9);
    assert_eq!((num(&m["width"]), num(&m["height"])), (1000.0, 600.0));
    assert_eq!(m["viewport"]["zoom"], 1.0);
    assert_eq!(m["tags"][0]["active"], true);
    assert!(s["windows"].as_array().unwrap().is_empty());
    assert_eq!(s["backend"], "headless");
    assert_eq!(s["hints"], false);
    assert!(uwc.cmd("bogus").get("error").is_some());
    assert!(uwc.cmd("pan x y").get("error").is_some());
}

#[test]
fn display_commands_for_shells() {
    let mut uwc = Uwc::start("display", None);
    let m = uwc.state()["monitors"][0].clone();
    assert_eq!(m["powered"], true);
    assert!(m["modes"].is_array());
    let name = m["name"].as_str().unwrap().to_string();
    uwc.ok(&format!("dpms off {name}"));
    assert_eq!(uwc.state()["monitors"][0]["powered"], false);
    uwc.ok("dpms on");
    assert_eq!(uwc.state()["monitors"][0]["powered"], true);
    assert!(uwc.cmd("dpms off nowhere").get("error").is_some());
    uwc.ok(&format!("scale {name} 2"));
    assert_eq!(uwc.state()["monitors"][0]["scale"], 2.0);
    assert!(uwc.cmd("scale nowhere 2").get("error").is_some());
    assert!(uwc.cmd(&format!("mode {name} 1 1")).get("error").is_some());
}

#[test]
fn the_everyday_protocols_are_advertised() {
    let uwc = Uwc::start("globals", None);
    let c = uwc.connect();
    let have: Vec<String> = c.globals.contents().with_list(|l| l.iter().map(|g| g.interface.clone()).collect());
    for want in [
        "wp_cursor_shape_manager_v1",
        "zwlr_data_control_manager_v1",
        "ext_data_control_manager_v1",
        "zwp_virtual_keyboard_manager_v1",
        "wp_single_pixel_buffer_manager_v1",
        "zxdg_exporter_v2",
        "zxdg_importer_v2",
        "xdg_wm_dialog_v1",
        "zwp_keyboard_shortcuts_inhibit_manager_v1",
        "xdg_system_bell_v1",
        "wp_content_type_manager_v1",
        "wp_alpha_modifier_v1",
        "xdg_toplevel_icon_manager_v1",
        "ext_background_effect_manager_v1",
    ] {
        assert!(have.iter().any(|h| h == want), "missing global {want}; have {have:?}");
    }
}

#[test]
fn minimap_reports_tag_bounds_and_windows() {
    let mut uwc = Uwc::start("minimap", None);
    let mut c = uwc.connect();
    let _a = c.window("alpha", 400, 300);
    let _b = c.window("beta", 200, 100);
    let s = uwc.wait("two windows", |s| s["windows"].as_array().map(|w| w.len()) == Some(2));
    let id = win(&s, "alpha")["id"].as_u64().unwrap();
    uwc.ok(&format!("move {id} 500 400"));
    uwc.wait("alpha moved", |s| num(&win(s, "alpha")["x"]) == 500.0);
    let m = uwc.cmd("minimap");
    let tags = m["tags"].as_array().unwrap();
    assert_eq!(tags.len(), 9);
    let t1 = &tags[0];
    assert_eq!(t1["n"], 1);
    assert_eq!(t1["active"], true);
    assert_eq!(t1["occupied"], true);
    let wins = t1["windows"].as_array().unwrap();
    assert_eq!(wins.len(), 2);
    let b = &t1["bounds"];
    for w in wins {
        let r = &w["rect"];
        assert!(num(&b["x"]) <= num(&r["x"]) && num(&b["y"]) <= num(&r["y"]), "{b} {r}");
        assert!(num(&b["x"]) + num(&b["width"]) >= num(&r["x"]) + num(&r["width"]), "{b} {r}");
        assert!(num(&b["y"]) + num(&b["height"]) >= num(&r["y"]) + num(&r["height"]), "{b} {r}");
        assert!(w.get("icon").is_some() && w.get("icon_name").is_some());
    }
    assert_eq!(m["monitors"][0]["views"].as_array().unwrap().len(), 9);
    // An empty tag has no bounds.
    assert_eq!(tags[1]["occupied"], false);
    assert_eq!(tags[1]["bounds"], Value::Null);
}

#[test]
fn layer_surfaces_can_ask_for_a_background_effect() {
    let mut uwc = Uwc::start("bgfx", None);
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let mgr: ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let bar = c.layer(
        "bar",
        zwlr_layer_shell_v1::Layer::Top,
        zwlr_layer_surface_v1::Anchor::Top | zwlr_layer_surface_v1::Anchor::Left | zwlr_layer_surface_v1::Anchor::Right,
        (1000, 24),
        24,
        zwlr_layer_surface_v1::KeyboardInteractivity::None,
    );
    let fx = mgr.get_background_effect(&bar.surface, &qh, ());
    fx.set_blur_region(None);
    c.sync();
    c.sync();
    // The blur capability is advertised, and the compositor carries on with the layer up.
    assert_eq!(c.app.bg_caps, Some(1), "capability blur");
    let s = uwc.state();
    assert!(s["monitors"][0]["layers"].as_array().unwrap().iter().any(|l| l["namespace"] == "bar"));
    // One effect object per surface at a time, but another may follow.
    fx.destroy();
    let fx = mgr.get_background_effect(&bar.surface, &qh, ());
    c.sync();
    uwc.state();
    // Using it after its surface is gone is an error, for that client only.
    bar.surface.destroy();
    fx.set_blur_region(None);
    assert!(c.queue.roundtrip(&mut c.app).is_err(), "surface_destroyed");
    let mut c = uwc.connect();
    let mgr: ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1 =
        c.globals.bind(&qh_of(&c), 1..=1, ()).unwrap();
    let s = c.app.compositor.create_surface(&qh_of(&c), ());
    let _one = mgr.get_background_effect(&s, &qh_of(&c), ());
    c.sync();
    let _two = mgr.get_background_effect(&s, &qh_of(&c), ());
    assert!(c.queue.roundtrip(&mut c.app).is_err(), "background_effect_exists");
    uwc.state();
}

fn qh_of(c: &Client) -> QueueHandle<App> {
    c.queue.handle()
}

#[test]
fn focus_ms_is_an_option_and_focus_still_works() {
    let mut uwc = Uwc::start("focusfade", Some("options { focus-ms 120 }"));
    assert_eq!(uwc.cmd("get focus-ms")["value"], 120.0);
    let mut c = uwc.connect();
    let _a = c.window("fa", 100, 100);
    let _b = c.window("fb", 100, 100);
    let s = uwc.wait("two windows", |s| s["windows"].as_array().map(|w| w.len()) == Some(2));
    let (a, b) = (win(&s, "fa")["id"].as_u64().unwrap(), win(&s, "fb")["id"].as_u64().unwrap());
    uwc.ok(&format!("focus {a}"));
    let s = uwc.state();
    assert_eq!(win(&s, "fa")["focused"], true);
    assert_eq!(win(&s, "fb")["focused"], false);
    uwc.ok(&format!("focus {b}"));
    let s = uwc.state();
    assert_eq!(win(&s, "fb")["focused"], true);
}

#[test]
fn dialogs_open_over_their_parent() {
    let mut uwc = Uwc::start("dialog", None);
    let mut c = uwc.connect();
    let mut parent = c.window("parent", 400, 300);
    // Move the parent far from where a new window would open.
    let pid = win(&uwc.state(), "parent")["id"].as_u64().unwrap();
    uwc.cmd(&format!("move {pid} 3000 2500"));
    let _dialog = c.window_with_parent("dialog", 200, 100, Some(&parent));
    let s = uwc.state();
    let (p, d) = (win(&s, "parent"), win(&s, "dialog"));
    // Centred over the parent, in canvas pixels, on its tags.
    assert_eq!(num(&d["x"]) + 100.0, num(&p["x"]) + 200.0, "{d} {p}");
    assert_eq!(num(&d["y"]) + 50.0, num(&p["y"]) + 150.0, "{d} {p}");
    assert_eq!(d["tags"], p["tags"]);

    // Of a fullscreen one: in the middle of the screen, wherever that looks.
    uwc.ok(&format!("fullscreen {pid}"));
    c.sync();
    c.follow_configure("parent", &mut parent);
    uwc.ok("set view-ms 0");
    uwc.ok("panto -4000 700");
    uwc.ok("zoom 0.5 0 0");
    let _second = c.window_with_parent("second", 200, 100, Some(&parent));
    let s = uwc.state();
    let d = win(&s, "second");
    assert_eq!((num(&d["x"]), num(&d["y"])), (-4000.0 + 1000.0 - 100.0, 700.0 + 600.0 - 50.0));
    assert_eq!((num(&s["monitors"][0]["viewport"]["x"]), &d["focused"]), (-4000.0, &true.into()), "the view stays");
}

#[test]
fn windows_and_outputs_can_be_captured_through_the_ext_protocols() {
    let uwc = Uwc::start("extcap", None);
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let list: ext_tl_list::ExtForeignToplevelListV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let w = c.window("shared", 320, 200);
    c.sync();
    c.sync();
    // The window is on the list, with its title and app-id.
    let t = c.app.ext_tl.iter().find(|t| t.2 == "shared").expect("window announced");
    assert_eq!(t.3, "uwc.test");
    assert!(!t.1.is_empty(), "an identifier");
    let handle = t.0.clone();

    let sources: ext_tl_source_manager::ExtForeignToplevelImageCaptureSourceManagerV1 =
        c.globals.bind(&qh, 1..=1, ()).unwrap();
    let out_sources: ext_output_source_manager::ExtOutputImageCaptureSourceManagerV1 =
        c.globals.bind(&qh, 1..=1, ()).unwrap();
    let copy: ext_copy_manager::ExtImageCopyCaptureManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let output = c.bind_output();

    // A session on the window offers its size.
    let src = sources.create_source(&handle, &qh, ());
    let session = copy.create_session(&src, ext_copy_manager::Options::empty(), &qh, ());
    c.sync();
    assert_eq!(c.app.cap_events, ["size 320x200", "shm", "done"]);

    // A session on the output offers the output's size.
    c.app.cap_events.clear();
    let osrc = out_sources.create_source(&output, &qh, ());
    let osession = copy.create_session(&osrc, ext_copy_manager::Options::PaintCursors, &qh, ());
    c.sync();
    assert_eq!(c.app.cap_events, ["size 1000x600", "shm", "done"]);

    // A frame into a matching buffer: headless cannot render, so it fails cleanly (and never hangs).
    c.app.cap_events.clear();
    let buf = c.buffer("cap", 320, 200);
    let frame = session.create_frame(&qh, ());
    frame.attach_buffer(&buf);
    frame.capture();
    c.sync();
    assert_eq!(c.app.cap_events, ["failed"]);
    frame.destroy();

    // Closing the window closes its toplevel handle, and the session on it stops.
    c.app.cap_events.clear();
    w.toplevel.destroy();
    w.xdg.destroy();
    w.surface.destroy();
    c.sync();
    c.sync();
    assert!(c.app.ext_tl.iter().find(|t| t.2 == "shared").unwrap().4, "handle closed");
    let frame = session.create_frame(&qh, ());
    frame.attach_buffer(&buf);
    frame.capture();
    c.sync();
    assert_eq!(c.app.cap_events, ["failed", "stopped"]);
    let _ = (list, osession);
}

#[test]
fn a_virtual_pointer_moves_the_cursor_and_clicks() {
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    };
    let mut uwc = Uwc::start("vptr", None);
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let _a = c.window("A", 200, 150);
    let _b = c.window("B", 200, 150);
    let (a, b) = (win(&uwc.state(), "A")["id"].as_u64().unwrap(), win(&uwc.state(), "B")["id"].as_u64().unwrap());
    uwc.cmd(&format!("move {a} 100 100"));
    uwc.cmd(&format!("move {b} 600 300"));
    // Let the open and move animations settle: hit-testing follows what is drawn.
    for _ in 0..100 {
        if uwc.state()["monitors"][0]["animating"] == false {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let m: ZwlrVirtualPointerManagerV1 = c.globals.bind(&qh, 1..=2, ()).unwrap();
    let p: ZwlrVirtualPointerV1 = m.create_virtual_pointer(None, &qh, ());
    // Absolute motion maps onto the 1000x600 output: put the cursor over A's centre. B has the
    // focus (it opened last); a click through the virtual pointer focuses A.
    let st = uwc.state();
    assert_eq!(st["keyboard_focus"]["window"], b);
    let (vp, wa) = (&st["monitors"][0]["viewport"], win(&st, "A"));
    let (px, py) = (
        (num(&wa["x"]) - num(&vp["x"]) + num(&wa["width"]) / 2.0) as u32,
        (num(&wa["y"]) - num(&vp["y"]) + num(&wa["height"]) / 2.0) as u32,
    );
    p.motion_absolute(0, px, py, 1000, 600);
    p.frame();
    c.sync();
    let s = uwc.state();
    assert_eq!((num(&s["cursor"]["x"]), num(&s["cursor"]["y"])), (px as f64, py as f64));
    p.button(1, 0x110, wayland_client::protocol::wl_pointer::ButtonState::Pressed);
    p.button(2, 0x110, wayland_client::protocol::wl_pointer::ButtonState::Released);
    p.frame();
    c.sync();
    assert_eq!(uwc.state()["keyboard_focus"]["window"], a, "the click focused A");
    // Relative motion moves from there.
    p.motion(3, 10.0, -20.0);
    p.frame();
    c.sync();
    let s = uwc.state();
    assert_eq!((num(&s["cursor"]["x"]), num(&s["cursor"]["y"])), (px as f64 + 10.0, py as f64 - 20.0));
}

#[test]
fn window_maps_centered_and_focused() {
    let mut uwc = Uwc::start("map", None);
    let mut c = uwc.connect();
    let _w = c.window("A", 300, 200);
    let s = uwc.wait("window A", |s| s["windows"].as_array().is_some_and(|w| !w.is_empty()));
    let a = win(&s, "A");
    assert_eq!((num(&a["width"]), num(&a["height"])), (300.0, 200.0));
    // Centred on the 1000x600 view.
    assert_eq!((num(&a["x"]), num(&a["y"])), (350.0, 200.0));
    assert_eq!(a["focused"], true);
    assert_eq!(s["keyboard_focus"]["window"], a["id"], "the seat's keyboard follows window focus");
    assert_eq!(a["app_id"], "uwc.test");
    assert_eq!(a["tags"], 1);
    assert_eq!(s["monitors"][0]["tags"][0]["occupied"], true);
    // Regression: the per-turn render hook once took the backend out of the state and never put it back.
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(uwc.state()["backend"], "headless", "backend lost after event-loop turns");
}

#[test]
fn panning_moves_the_view_not_the_windows() {
    let mut uwc = Uwc::start("pan", None);
    let mut c = uwc.connect();
    let _w = c.window("A", 300, 200);
    let before = uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let a0 = win(&before, "A").clone();
    uwc.ok("pan 100 50");
    let s = uwc.state();
    assert_eq!((num(&s["monitors"][0]["viewport"]["x"]), num(&s["monitors"][0]["viewport"]["y"])), (100.0, 50.0));
    let a1 = win(&s, "A");
    assert_eq!((&a1["x"], &a1["y"]), (&a0["x"], &a0["y"]), "canvas position must not change");
    uwc.ok("panto -20 30");
    assert_eq!(uwc.state()["monitors"][0]["viewport"]["x"], -20.0);
    uwc.ok("zoom 2");
    assert_eq!(uwc.state()["monitors"][0]["viewport"]["zoom"], 2.0);
    // A window's size in canvas px is independent of the zoom.
    assert_eq!(win(&uwc.state(), "A")["width"], 300);
    assert!(uwc.cmd("zoom -1").get("error").is_some());
    assert!(uwc.cmd("zoom nan").get("error").is_some());
    uwc.ok("home");
    assert_eq!(uwc.state()["monitors"][0]["viewport"]["zoom"], 1.0);
}

#[test]
fn view_moves_ease_to_their_target() {
    let mut uwc = Uwc::start("ease", None);
    // IPC shows where the view is going at once; the view itself follows over view-ms.
    uwc.ok("pan 400 0");
    let s = uwc.state();
    assert_eq!(s["monitors"][0]["viewport"]["x"], 400.0);
    assert_eq!(s["monitors"][0]["view_moving"], true);
    // A second pan builds on the target, not on wherever the view is by now.
    uwc.ok("pan 100 0");
    assert_eq!(uwc.state()["monitors"][0]["viewport"]["x"], 500.0);
    uwc.wait("the view to settle", |s| s["monitors"][0]["view_moving"] == false);
    assert_eq!(uwc.state()["monitors"][0]["viewport"]["x"], 500.0);
    // Zoom eases too, about its anchor, and builds on the target like pans do.
    uwc.ok("panto 0 0");
    uwc.ok("zoom 2 100 100");
    uwc.ok("zoom 4 100 100");
    let s = uwc.state();
    let v = &s["monitors"][0]["viewport"];
    let f = |k: &str| v[k].as_f64().unwrap();
    assert_eq!((f("x"), f("y"), f("zoom")), (75.0, 75.0, 4.0), "{s:#}");
    assert_eq!(s["monitors"][0]["view_moving"], true);
    let s = uwc.wait("the zoom to settle", |s| s["monitors"][0]["view_moving"] == false);
    assert_eq!(s["monitors"][0]["viewport"]["zoom"], 4.0);
    // An instant change (the overview) in the middle of a move finishes it first.
    uwc.ok("panto 300 0");
    uwc.ok("overview");
    uwc.ok("overview");
    assert_eq!(uwc.state()["monitors"][0]["viewport"]["x"], 300.0);
    // view-ms 0 jumps.
    uwc.ok("set view-ms 0");
    uwc.ok("pan 40 0");
    assert_eq!(uwc.state()["monitors"][0]["view_moving"], false);
}

#[test]
fn touchpad_gestures_pan_focus_and_zoom() {
    // No backend here produces gesture events, so drive the handlers over the IPC; pan-momentum-ms 0
    // keeps a released pan from coasting on and racing the assertions.
    let mut uwc = Uwc::start("gestures", Some("options { view-ms 0\n open-ms 0\n move-ms 0\n pan-momentum-ms 0 }"));
    let mut c = uwc.connect();
    let _a = c.window("A", 200, 200);
    let _b = c.window("B", 200, 200);
    uwc.wait("both windows", |s| s["windows"].as_array().unwrap().len() == 2);
    let (a, b) = (win(&uwc.state(), "A")["id"].as_u64().unwrap(), win(&uwc.state(), "B")["id"].as_u64().unwrap());
    uwc.ok(&format!("move {a} 0 0"));
    uwc.ok(&format!("move {b} 600 0"));
    uwc.ok(&format!("focus {a}"));
    assert_eq!(uwc.state()["keyboard_focus"]["window"], a);
    let vp = |uwc: &mut Uwc| {
        let v = &uwc.state()["monitors"][0]["viewport"];
        (num(&v["x"]), num(&v["y"]), num(&v["zoom"]))
    };
    // A 3-finger swipe pans the view with the fingers (swipe-gain 2.0): fingers left 50, the view
    // goes right 100 (the canvas follows the fingers).
    let (x0, _, z0) = vp(&mut uwc);
    uwc.ok("swipe-begin 3");
    uwc.ok("swipe-update -50 0");
    uwc.ok("swipe-end");
    assert_eq!(vp(&mut uwc).0, x0 + 100.0, "3-finger swipe panned the view");
    // A pinch reported with 3 fingers is that same swipe: libinput reports 3-finger swipes as
    // pinches on some trackpads (the Magic Trackpad does).
    let x1 = vp(&mut uwc).0;
    uwc.ok("pinch-begin 3");
    uwc.ok("pinch-update -25 0 1.0");
    uwc.ok("pinch-end");
    assert_eq!(vp(&mut uwc).0, x1 + 50.0, "a 3-finger 'pinch' panned like a swipe");
    // A 2-finger pinch zooms the view.
    uwc.ok("pinch-begin 2");
    uwc.ok("pinch-update 0 0 2.0");
    uwc.ok("pinch-end");
    assert_eq!(vp(&mut uwc).2, z0 * 2.0, "2-finger pinch doubled the zoom");
    // A 4-finger swipe left focuses the window to the right (the canvas follows the fingers).
    uwc.ok("swipe-begin 4");
    uwc.ok("swipe-update -100 0");
    uwc.ok("swipe-end");
    assert_eq!(uwc.state()["keyboard_focus"]["window"], b, "swipe left focused the right-hand window");
    // A swipe that did not travel swipe-threshold far enough does nothing, nor a cancelled one,
    // nor one with an unbound finger count.
    uwc.ok("swipe-begin 4");
    uwc.ok("swipe-update 10 0");
    uwc.ok("swipe-end");
    uwc.ok("swipe-begin 4");
    uwc.ok("swipe-update -100 0");
    uwc.ok("swipe-end 1");
    uwc.ok("swipe-begin 5");
    uwc.ok("swipe-update -100 0");
    uwc.ok("swipe-end");
    assert_eq!(uwc.state()["keyboard_focus"]["window"], b);
}

#[test]
fn a_released_swipe_glides_on_and_slows_down() {
    let mut uwc = Uwc::start("fling", None);
    let x0 = uwc.state()["monitors"][0]["viewport"]["x"].as_f64().unwrap();
    // Content moving left at 2000 px/s (the view goes right), losing speed with a 600 ms constant:
    // it travels about v * (600 / 4000) = 300 px.
    uwc.ok("fling -2000 0");
    assert_eq!(uwc.state()["monitors"][0]["view_moving"], true);
    let s = uwc.wait("the glide to end", |s| s["monitors"][0]["view_moving"] == false);
    let dx = s["monitors"][0]["viewport"]["x"].as_f64().unwrap() - x0;
    assert!((200.0..400.0).contains(&dx), "glided {dx} px");
    assert_eq!(s["monitors"][0]["animating"], false);
    // Doing anything else with the view stops a glide at once.
    uwc.ok("fling 2000 0");
    uwc.ok("pan 0 10");
    assert_eq!(uwc.state()["monitors"][0]["view_moving"], true, "the pan itself eases");
    let s = uwc.wait("the pan to end", |s| s["monitors"][0]["view_moving"] == false);
    let x1 = s["monitors"][0]["viewport"]["x"].as_f64().unwrap();
    assert!(x1 > x0 + 100.0, "the second fling was cancelled before it travelled far: {x1} vs {x0}");
    // 0 turns momentum off: letting go stops dead.
    uwc.ok("set pan-momentum-ms 0");
    uwc.ok("fling -2000 0");
    assert_eq!(uwc.state()["monitors"][0]["view_moving"], false);
}

#[test]
fn dragging_a_window_moves_it_and_the_screen_edge_carries_the_view() {
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    };
    // A plain right-button drag-move bind, so the test needs no keyboard modifiers.
    let mut uwc =
        Uwc::start("drag", Some("options { open-ms 0\n move-ms 0\n view-ms 0 }\nbinds { MouseRight { drag-move; } }"));
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let _w = c.window("D", 200, 150);
    let id = win(&uwc.state(), "D")["id"].as_u64().unwrap();
    uwc.cmd(&format!("move {id} 100 100"));
    let m: ZwlrVirtualPointerManagerV1 = c.globals.bind(&qh, 1..=2, ()).unwrap();
    let p: ZwlrVirtualPointerV1 = m.create_virtual_pointer(None, &qh, ());
    let right = wayland_client::protocol::wl_pointer::ButtonState::Pressed;
    let vp = |s: &Value| (num(&s["monitors"][0]["viewport"]["x"]), num(&s["monitors"][0]["viewport"]["y"]));
    let s = uwc.state();
    let (vx0, vy0) = vp(&s);
    let (px, py) = ((100.0 - vx0 + 50.0) as u32, (100.0 - vy0 + 50.0) as u32);
    p.motion_absolute(0, px, py, 1000, 600);
    p.frame();
    p.button(1, 0x111, right);
    p.motion(2, 120.0, 40.0);
    p.frame();
    c.sync();
    let w = |uwc: &mut Uwc| {
        let s = uwc.state();
        let d = win(&s, "D");
        (num(&d["x"]), num(&d["y"]))
    };
    // The window followed the pointer: this used to overflow the stack and kill the compositor.
    assert_eq!(w(&mut uwc), (220.0, 140.0));
    // Against the right edge the view pans that way and the window stays under the pointer.
    p.motion_absolute(3, 999, 140, 1000, 600);
    p.frame();
    c.sync();
    let at = |s: &Value| (num(&win(s, "D")["x"]), vp(s).0);
    let (w0, v0) = at(&uwc.state());
    let s = uwc.wait("the view to pan", |s| vp(s).0 > v0 + 100.0);
    let (after, v1) = at(&s);
    assert!((after - w0 - (v1 - v0)).abs() <= 2.0, "the window moved with the view: {w0} -> {after}, {v0} -> {v1}");
    // ... in step: it is still under the pointer (at the same screen position).
    let on_screen = after - num(&s["monitors"][0]["viewport"]["x"]);
    assert!((0.0..1000.0).contains(&on_screen), "{on_screen}");
    p.button(4, 0x111, wayland_client::protocol::wl_pointer::ButtonState::Released);
    p.frame();
    c.sync();
    // Released: the view stops.
    std::thread::sleep(Duration::from_millis(150));
    let a = vp(&uwc.state());
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(vp(&uwc.state()), a, "the view stopped when the drag ended");
    assert_eq!(vy0, vp(&uwc.state()).1);
}

#[test]
fn jump_finds_a_window_on_any_tag_and_brings_it_into_view() {
    let mut uwc = Uwc::start("jump", None);
    let mut c = uwc.connect();
    let _a = c.window("Alpha notes", 200, 150);
    let _b = c.window("Beta build log", 200, 150);
    let s = uwc.state();
    let (a, b) = (win(&s, "Alpha notes")["id"].as_u64().unwrap(), win(&s, "Beta build log")["id"].as_u64().unwrap());
    // B is far away on the canvas.
    uwc.ok(&format!("move {b} 5000 4000"));
    uwc.ok(&format!("move {a} 100 100"));
    uwc.ok("view 1");
    uwc.ok(&format!("focus {a}"));
    uwc.wait("windows to settle", |s| s["monitors"][0]["animating"] == false);
    // Fuzzy, case-insensitive, over app-id and title: "bbl" is B's initials-ish subsequence.
    uwc.ok("jump bbl");
    let s = uwc.state();
    assert_eq!(s["keyboard_focus"]["window"], b);
    // The view went to it: it is within the screen.
    uwc.wait("the view to settle", |s| s["monitors"][0]["view_moving"] == false);
    let s = uwc.state();
    let vp = &s["monitors"][0]["viewport"];
    let wb = win(&s, "Beta build log");
    let sx = num(&wb["x"]) - num(&vp["x"]);
    assert!((0.0..1000.0).contains(&sx), "B is on screen at {sx}");
    // Back to A by window id, and a miss is an error that changes nothing.
    uwc.ok(&format!("jump #{a}"));
    assert_eq!(uwc.state()["keyboard_focus"]["window"], a);
    assert!(uwc.cmd("jump zzzzqq").get("error").is_some());
    assert!(uwc.cmd("jump").get("error").is_some());
    assert_eq!(uwc.state()["keyboard_focus"]["window"], a);
    // A minimized window comes back where you are.
    uwc.ok(&format!("minimize {b}"));
    uwc.ok("jump beta");
    let s = uwc.state();
    assert_eq!(s["keyboard_focus"]["window"], b);
    assert_eq!(win(&s, "Beta build log")["minimized"], false);
}

#[test]
fn a_panic_in_a_handler_does_not_take_the_session_down() {
    let mut uwc = Uwc::start("panic", None);
    uwc.allow_panics = true;
    let mut c = uwc.connect();
    let _w = c.window("Survivor", 200, 150);
    let id = win(&uwc.state(), "Survivor")["id"].as_u64().unwrap();
    let before = uwc.state()["windows"].as_array().unwrap().len();
    let sock = |u: &Uwc| {
        std::fs::read_dir(&u.dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .find(|e| e.file_name().to_string_lossy().ends_with(".sock"))
            .map(|e| e.path())
    };
    // The panic happens while this very request is handled; whoever asked is told.
    assert!(uwc.cmd("crash")["error"].as_str().unwrap().contains("a bug"));
    assert!(uwc.child.try_wait().unwrap().is_none(), "uwc is still running");
    // A fresh connection works, the window is still there and the wayland client is still connected.
    let s = UnixStream::connect(sock(&uwc).unwrap()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    uwc.reader = BufReader::new(s.try_clone().unwrap());
    uwc.ipc = s;
    assert_eq!(uwc.state()["windows"].as_array().unwrap().len(), before);
    uwc.ok(&format!("focus {id}"));
    c.sync();
    // A panic inside a Wayland protocol handler (a toplevel set_title, here) is survived too: uwc uses the pure
    // Rust wayland backend, so it unwinds out of the dispatch instead of aborting through libwayland's C.
    let victim = c.window("Victim", 200, 150);
    victim.toplevel.set_title("uwc-debug-panic".into());
    let _ = c.queue.roundtrip(&mut c.app);
    std::thread::sleep(Duration::from_millis(300));
    assert!(uwc.child.try_wait().unwrap().is_none(), "uwc survived a panic in a protocol handler");
    let mut c2 = uwc.connect();
    let _w2 = c2.window("After the handler panic", 200, 150);
    assert!(uwc.state()["windows"].as_array().unwrap().iter().any(|w| w["title"] == "After the handler panic"));
    // Three in a row mean something is badly wrong: the session is saved and uwc exits non-zero.
    let mut held = Vec::new();
    for _ in 0..3 {
        if let Some(Ok(mut s)) = sock(&uwc).map(UnixStream::connect) {
            let _ = writeln!(s, "crash");
            held.push(s);
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    let start = Instant::now();
    let status = loop {
        if let Some(st) = uwc.child.try_wait().unwrap() {
            break st;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "uwc should have given up");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(!status.success());
}

#[test]
fn doctor_reports_problems_and_exits_nonzero() {
    let dir = std::env::temp_dir().join(format!("uwc-test-{}-doctor", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bad = dir.join("bad.kdl");
    std::fs::write(&bad, "options { corner-radius \"wide\" }").unwrap();
    // No runtime dir and a config that does not parse: both are failures with a way out.
    let out = Command::new(env!("CARGO_BIN_EXE_uwc"))
        .args(["doctor", "-c", bad.to_str().unwrap()])
        .env_remove("XDG_RUNTIME_DIR")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("FAIL  XDG_RUNTIME_DIR is not set"), "{text}");
    assert!(text.contains("FAIL  config:"), "{text}");
    assert!(text.contains("-> "), "every problem says what to do: {text}");
    assert!(text.trim_end().ends_with("warnings") || text.contains(" failed, "), "{text}");
    // It changes nothing and does not need a compositor.
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dragged_windows_snap_to_other_windows_and_to_a_grid() {
    use wayland_client::protocol::wl_pointer::ButtonState;
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    };
    let mut uwc =
        Uwc::start("snap", Some("options { open-ms 0\n move-ms 0\n view-ms 0 }\nbinds { MouseRight { drag-move; } }"));
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let _a = c.window("Anchor", 200, 150);
    let _b = c.window("Mover", 200, 150);
    let s = uwc.state();
    let (a, b) = (win(&s, "Anchor")["id"].as_u64().unwrap(), win(&s, "Mover")["id"].as_u64().unwrap());
    let m: ZwlrVirtualPointerManagerV1 = c.globals.bind(&qh, 1..=2, ()).unwrap();
    let p: ZwlrVirtualPointerV1 = m.create_virtual_pointer(None, &qh, ());
    let at = |uwc: &mut Uwc, who: &str| {
        let s = uwc.state();
        let w = win(&s, who);
        (num(&w["x"]), num(&w["y"]))
    };
    // Put the mover at (500, 300) and drag it by (dx, dy) from its centre.
    let drag = |uwc: &mut Uwc, c: &mut Client, dx: f64, dy: f64| {
        uwc.ok(&format!("move {b} 500 300"));
        let s = uwc.state();
        let vp = &s["monitors"][0]["viewport"];
        let (px, py) = ((500.0 - num(&vp["x"]) + 100.0) as u32, (300.0 - num(&vp["y"]) + 75.0) as u32);
        p.motion_absolute(0, px, py, 1000, 600);
        p.frame();
        p.button(1, 0x111, ButtonState::Pressed);
        p.motion(2, dx, dy);
        p.frame();
        p.button(3, 0x111, ButtonState::Released);
        p.frame();
        c.sync();
    };
    uwc.ok(&format!("move {a} 100 100"));
    // Within 8 px of the anchor's right edge (300) and top (100): both snap flush.
    drag(&mut uwc, &mut c, 305.0 - 500.0, 103.0 - 300.0);
    assert_eq!(at(&mut uwc, "Mover"), (300.0, 100.0));
    // Its own right edge to the anchor's left edge (100): 100 - 200 = -100 for its x.
    drag(&mut uwc, &mut c, -97.0 - 500.0, 250.0 - 300.0);
    assert_eq!(at(&mut uwc, "Mover").0, -100.0);
    // Out of range: left alone.
    drag(&mut uwc, &mut c, 320.0 - 500.0, 130.0 - 300.0);
    assert_eq!(at(&mut uwc, "Mover"), (320.0, 130.0));
    // snap-distance 0 turns window snapping off, and the grid then rounds.
    uwc.ok("set snap-distance 0");
    drag(&mut uwc, &mut c, 305.0 - 500.0, 103.0 - 300.0);
    assert_eq!(at(&mut uwc, "Mover"), (305.0, 103.0));
    uwc.ok("set snap-grid 50");
    drag(&mut uwc, &mut c, 277.0 - 500.0, 331.0 - 300.0);
    assert_eq!(at(&mut uwc, "Mover"), (300.0, 350.0));
}

#[test]
fn dragging_a_window_under_another_moves_that_window() {
    use wayland_client::protocol::wl_pointer::ButtonState;
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    };
    let mut uwc = Uwc::start(
        "dragunder",
        Some("options { open-ms 0\n move-ms 0\n view-ms 0\n snap-distance 0 }\nbinds {\nMouseRight { drag-move; }\nMouseMiddle { drag-resize; }\n}"),
    );
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let _a = c.window("Below", 200, 150);
    let _b = c.window("Above", 200, 150);
    let s = uwc.state();
    let (a, b) = (win(&s, "Below")["id"].as_u64().unwrap(), win(&s, "Above")["id"].as_u64().unwrap());
    uwc.ok(&format!("move {a} 100 100"));
    uwc.ok(&format!("move {b} 600 100"));
    let m: ZwlrVirtualPointerManagerV1 = c.globals.bind(&qh, 1..=2, ()).unwrap();
    let p: ZwlrVirtualPointerV1 = m.create_virtual_pointer(None, &qh, ());
    assert_eq!(uwc.state()["keyboard_focus"]["window"], b, "Above is on top and focused");
    let s = uwc.state();
    let vp = &s["monitors"][0]["viewport"];
    let (px, py) = ((200.0 - num(&vp["x"])) as u32, (175.0 - num(&vp["y"])) as u32);
    // Press on the lower window: focusing it raises it (the window list is reordered), and it is that
    // window that moves, not whichever took its place in the list.
    p.motion_absolute(0, px, py, 1000, 600);
    p.frame();
    p.button(1, 0x111, ButtonState::Pressed);
    p.motion(2, 30.0, 20.0);
    p.frame();
    p.button(3, 0x111, ButtonState::Released);
    p.frame();
    c.sync();
    let s = uwc.state();
    assert_eq!(s["keyboard_focus"]["window"], a);
    assert_eq!((num(&win(&s, "Below")["x"]), num(&win(&s, "Below")["y"])), (130.0, 120.0));
    assert_eq!((num(&win(&s, "Above")["x"]), num(&win(&s, "Above")["y"])), (600.0, 100.0), "the other one stayed");
    // The same for a resize drag started on a window that is not on top.
    let (px, py) = ((600.0 + 100.0 - num(&vp["x"])) as u32, (100.0 + 75.0 - num(&vp["y"])) as u32);
    c.app.asked = None;
    p.motion_absolute(4, px, py, 1000, 600);
    p.frame();
    p.button(5, 0x112, ButtonState::Pressed);
    p.motion(6, 40.0, 30.0);
    p.frame();
    p.button(7, 0x112, ButtonState::Released);
    p.frame();
    c.sync();
    let s = uwc.state();
    assert_eq!(s["keyboard_focus"]["window"], b);
    // The client is asked for the new size (this test client does not redraw at it).
    assert_eq!(c.app.asked, Some((240, 180)), "{}", s["windows"]);
}

#[test]
fn hooks_run_commands_with_the_event_in_their_environment() {
    let log = std::env::temp_dir().join(format!("uwc-test-{}-hooks.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let l = log.display();
    let line =
        r#"printf '%s|%s|%s|%s\n' $UWC_EVENT $UWC_APP_ID $UWC_TITLE $UWC_TAGSET >> LOG"#.replace("LOG", &l.to_string());
    let cfg = format!(
        "hooks {{\n window-open \"{line}\"\n window-close \"{line}\"\n focus \"{line}\"\n tag-change \"{line}\"\n}}\n"
    );
    let mut uwc = Uwc::start("hooks", Some(&cfg));
    assert!(uwc.state()["config_error"].is_null(), "{}", uwc.state()["config_error"]);
    let mut c = uwc.connect();
    let w = c.window("Hooked", 200, 150);
    let read = || std::fs::read_to_string(&log).unwrap_or_default();
    let wait_for = |want: &str| {
        let start = Instant::now();
        while !read().lines().any(|l| l == want) {
            assert!(start.elapsed() < Duration::from_secs(5), "waiting for {want:?}, have:\n{}", read());
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait_for("window-open|uwc.test|Hooked|1");
    wait_for("focus|uwc.test|Hooked|1");
    uwc.ok("view 2");
    wait_for("tag-change|2||");
    uwc.ok("view 1");
    wait_for("tag-change|1||");
    w.toplevel.destroy();
    w.xdg.destroy();
    w.surface.destroy();
    c.sync();
    wait_for("window-close|uwc.test|Hooked|1");
    // A bad hook name is a config error, not silence.
    let bad_cfg = std::env::temp_dir().join(format!("uwc-test-{}-hooks-bad.kdl", std::process::id()));
    std::fs::write(&bad_cfg, "hooks { sunrise \"x\" }").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_uwc")).args(["-t", "-c", bad_cfg.to_str().unwrap()]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown hook `sunrise`"), "{:?}", out);
    let _ = std::fs::remove_file(&bad_cfg);
    let _ = std::fs::remove_file(&log);
}

#[test]
fn hot_zones_fire_once_when_the_pointer_rests_in_a_corner() {
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    };
    let mut uwc = Uwc::start(
        "hot",
        Some("options { hot-zone-delay-ms 150 }\nhot-zones {\n top-left { view-tag 2; }\n bottom-right { view-tag 3; }\n}"),
    );
    assert!(uwc.state()["config_error"].is_null());
    let c = uwc.connect();
    let qh = c.queue.handle();
    let m: ZwlrVirtualPointerManagerV1 = c.globals.bind(&qh, 1..=2, ()).unwrap();
    let p: ZwlrVirtualPointerV1 = m.create_virtual_pointer(None, &qh, ());
    let mut c = c;
    let active = |uwc: &mut Uwc| {
        let s = uwc.state();
        s["monitors"][0]["tags"].as_array().unwrap().iter().position(|t| t["active"] == true).unwrap() + 1
    };
    p.motion_absolute(0, 500, 300, 1000, 600);
    p.frame();
    c.sync();
    assert_eq!(active(&mut uwc), 1);
    // Passing through the corner without resting does nothing.
    p.motion_absolute(1, 0, 0, 1000, 600);
    p.frame();
    p.motion_absolute(2, 500, 300, 1000, 600);
    p.frame();
    c.sync();
    std::thread::sleep(Duration::from_millis(350));
    assert_eq!(active(&mut uwc), 1, "no dwell, no action");
    // Resting in it fires.
    p.motion_absolute(3, 0, 0, 1000, 600);
    p.frame();
    c.sync();
    uwc.wait("the top-left zone to fire", |s| s["monitors"][0]["tags"][1]["active"] == true);
    // Staying does not fire again; going to the other corner fires that one.
    p.motion_absolute(4, 999, 599, 1000, 600);
    p.frame();
    c.sync();
    uwc.wait("the bottom-right zone to fire", |s| s["monitors"][0]["tags"][2]["active"] == true);
    // Bad zone names and actions are config errors.
    for bad in ["hot-zones { middle { zoom-reset; } }", "hot-zones { left { } }", "hot-zones { left { sing; } }"] {
        let f = std::env::temp_dir().join(format!("uwc-test-{}-hot.kdl", std::process::id()));
        std::fs::write(&f, bad).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_uwc")).args(["-t", "-c", f.to_str().unwrap()]).output().unwrap();
        assert!(!out.status.success(), "{bad}");
        let _ = std::fs::remove_file(&f);
    }
}

#[test]
fn the_keyboard_layout_is_reported_switched_and_remembered_per_window() {
    let mut uwc = Uwc::start(
        "layout",
        Some("input { keyboard { xkb-layout \"us,de\" } }\noptions { per-window-layout true\n open-ms 0 }"),
    );
    assert!(uwc.state()["config_error"].is_null(), "{}", uwc.state()["config_error"]);
    let s = uwc.state();
    assert_eq!((s["keyboard_layout"]["index"].as_u64(), s["keyboard_layout"]["count"].as_u64()), (Some(0), Some(2)));
    assert!(s["keyboard_layout"]["name"].as_str().unwrap().contains("English"), "{}", s["keyboard_layout"]);
    uwc.ok("layout next");
    let s = uwc.state();
    assert_eq!(s["keyboard_layout"]["index"], 1);
    assert!(s["keyboard_layout"]["name"].as_str().unwrap().contains("German"), "{}", s["keyboard_layout"]);
    uwc.ok("layout 0");
    assert_eq!(uwc.state()["keyboard_layout"]["index"], 0);
    assert!(uwc.cmd("layout 2").get("error").is_some());
    assert!(uwc.cmd("layout sideways").get("error").is_some());
    // Each window keeps the layout it was typed in.
    let mut c = uwc.connect();
    let _a = c.window("Writer", 200, 150);
    let _b = c.window("Coder", 200, 150);
    let s = uwc.state();
    let (a, b) = (win(&s, "Writer")["id"].as_u64().unwrap(), win(&s, "Coder")["id"].as_u64().unwrap());
    uwc.ok(&format!("focus {a}"));
    uwc.ok("layout 1");
    uwc.ok(&format!("focus {b}"));
    assert_eq!(uwc.state()["keyboard_layout"]["index"], 0, "a window that never chose gets the first layout");
    uwc.ok(&format!("focus {a}"));
    assert_eq!(uwc.state()["keyboard_layout"]["index"], 1, "Writer is back in German");
}

#[test]
fn num_lock_can_be_on_from_the_start_and_outlives_a_reload() {
    let keyboard = |more: &str| format!("input {{ keyboard {{ xkb-layout \"us,de\"; {more} }} }}");
    let mut uwc = Uwc::start("numlock", Some(&keyboard("numlock")));
    let locks = |uwc: &mut Uwc| {
        let k = uwc.state()["keyboard_layout"].clone();
        (k["num_lock"].as_bool().unwrap(), k["caps_lock"].as_bool().unwrap(), k["index"].as_u64().unwrap())
    };
    assert_eq!(locks(&mut uwc), (true, false, 0));
    let mut c = uwc.connect();
    c.keyboard();
    let _w = c.window("A", 200, 150);
    c.sync();
    assert_eq!(c.app.locked_mods, 0x10, "the app hears it");
    uwc.tap(K_CAPS);
    uwc.ok("layout next");
    // The same keyboard section: nothing happens to the keyboard. Another keymap keeps the locks.
    let path = uwc.dir.join("config.kdl");
    std::fs::write(&path, keyboard("numlock") + "\noptions { border-width 7 }").unwrap();
    uwc.ok("reload");
    assert_eq!(locks(&mut uwc), (true, true, 1), "nothing changed there");
    std::fs::write(&path, keyboard("xkb-options \"compose:ralt\"")).unwrap();
    uwc.ok("reload");
    assert_eq!(locks(&mut uwc), (true, true, 0));
    c.sync();
    assert_eq!(c.app.locked_mods, 0x12);
    // Switched off by hand it stays off, also when the config is read again.
    uwc.tap(K_NUM);
    uwc.tap(K_CAPS);
    std::fs::write(&path, keyboard("xkb-options \"compose:menu\"")).unwrap();
    uwc.ok("reload");
    assert_eq!(locks(&mut uwc), (false, false, 0));
}

#[test]
fn hostile_ipc_input_is_refused_and_the_compositor_keeps_running() {
    use std::os::unix::fs::PermissionsExt;
    let mut uwc = Uwc::start("hostile", None);
    let mut c = uwc.connect();
    let _w = c.window("W", 200, 150);
    // The control socket is for its owner only.
    let sock = std::fs::read_dir(&uwc.dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .find(|e| e.file_name().to_string_lossy().ends_with(".sock"))
        .unwrap()
        .path();
    assert_eq!(std::fs::metadata(&sock).unwrap().permissions().mode() & 0o077, 0, "group/other have no access");
    // Numbers a script could send to overflow, go negative or become infinite are errors, not crashes.
    for bad in [
        "move 1 1e308 0",
        "move 1 nan 0",
        "zoom 1e308",
        "pan inf 0",
        "panto -1e300 1e300",
        "fling 1e308 1e308",
        "resize 1 99999999999 1",
        "window-scale 1 1e308",
    ] {
        let r = uwc.cmd(bad);
        assert!(r.get("error").is_some(), "{bad} -> {r}");
    }
    // A line that never ends is cut off, without taking the compositor with it.
    let mut s = UnixStream::connect(&sock).unwrap();
    s.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
    let junk = vec![b'a'; 64 * 1024];
    for _ in 0..64 {
        if s.write_all(&junk).is_err() {
            break;
        }
    }
    assert!(uwc.child.try_wait().unwrap().is_none(), "uwc is still running");
    assert_eq!(uwc.state()["windows"].as_array().unwrap().len(), 1);
}

/// Commands in no sensible order, with far-off numbers: each gets an answer and none of them trips uwc up (the log is
/// checked for panics at the end of every test, and a debug build panics on overflows). Always the same ones.
#[test]
fn random_commands_do_not_trip_it_up() {
    let mut uwc = Uwc::start("random", Some("options { snap-grid 7 }\nbinds defaults=true { }"));
    let mut c = uwc.connect();
    let wins: Vec<_> = (0..5).map(|i| c.window(&format!("R{i}"), 200 + 90 * i, 150)).collect();
    let ids: Vec<u64> = (0..5).map(|i| win(&uwc.state(), &format!("R{i}"))["id"].as_u64().unwrap()).collect();
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut pick = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 20) as usize % n
    };
    let numbers = ["0", "-1", "300", "-40.5", "1e6", "-1e9", "1e9", "0.001"];
    let layouts = ["master-stack", "dwindle", "spiral", "columns", "row", "monocle"];
    let plain = [
        "home",
        "overview",
        "back",
        "forward",
        "tile cycle",
        "tile off",
        "action tile-promote",
        "action toggle-maximize",
        "action toggle-fullscreen",
        "action toggle-float",
        "action toggle-pin",
        "action jump-hints",
        "action switch-windows",
        "action fit-window",
        "action restore-window",
        "action move-group right",
        "action resize-window left",
        "action view-all",
        "action cycle-tag next",
        "swipe-begin 3",
        "swipe-update 40 -30",
        "swipe-end",
    ];
    for _ in 0..1500 {
        let (id, n, m, tag) = (ids[pick(5)], numbers[pick(8)], numbers[pick(8)], 1 + pick(9));
        let line = match pick(16) {
            0 => format!("move {id} {n} {m}"),
            1 => format!("resize {id} {n} {m}"),
            2 => format!("pan {n} {m}"),
            3 => format!("panto {n} {m}"),
            4 => format!("zoom {n} {m} {m}"),
            5 => format!("fling {n} {m}"),
            6 => format!("tile {}", layouts[pick(6)]),
            7 => format!("tile once {}", layouts[pick(6)]),
            8 => format!("send {id} {tag}"),
            9 => format!("view {tag}"),
            10 => format!("focus {id}"),
            11 => format!("{} {id}", ["minimize", "restore", "pin", "unpin", "summon", "above", "maximize"][pick(7)]),
            _ => plain[pick(plain.len())].to_string(),
        };
        let answer = uwc.cmd(&line);
        assert!(!answer["error"].as_str().is_some_and(|e| e.contains("a bug")), "{line}: {answer}");
    }
    let s = uwc.state();
    assert_eq!(s["windows"].as_array().unwrap().len(), 5);
    assert!(s["windows"].as_array().unwrap().iter().filter(|w| w["focused"] == true).count() <= 1);
    c.sync();
    drop(wins);
}

#[test]
fn clients_with_extreme_numbers_cannot_crash_the_compositor() {
    let mut uwc = Uwc::start("extreme", None);
    let sizes = [0u32, 1, 4096, i32::MAX as u32, u32::MAX];
    let zones = [i32::MIN, -1, 0, 1, i32::MAX];
    let margins = [i32::MIN, -5, 0, i32::MAX];
    // Layer surfaces with every combination of silly sizes, exclusive zones and margins. A client the
    // compositor disconnects (a protocol error) is fine; a compositor that panics is not (every test
    // checks the log for that when it ends).
    for &w in &sizes {
        for &z in &zones {
            for &m in &margins {
                let mut c = uwc.connect();
                let qh = c.queue.handle();
                let surface = c.app.compositor.create_surface(&qh, ());
                let l = c.app.layer_shell.get_layer_surface(
                    &surface,
                    None,
                    zwlr_layer_shell_v1::Layer::Top,
                    "x".into(),
                    &qh,
                    (),
                );
                l.set_size(w, w);
                l.set_anchor(zwlr_layer_surface_v1::Anchor::all());
                l.set_exclusive_zone(z);
                l.set_margin(m, m, m, m);
                surface.commit();
                let _ = c.queue.roundtrip(&mut c.app);
                if let Some(st) = uwc.child.try_wait().unwrap() {
                    let log = std::fs::read_to_string(uwc.dir.join("uwc.log")).unwrap_or_default();
                    let at: Vec<&str> = log
                        .lines()
                        .filter(|l| l.contains("panic") || l.contains("overflow") || l.contains("src/"))
                        .take(12)
                        .collect();
                    let _ = at;
                    panic!("uwc exited ({st}) with size {w} zone {z} margin {m}: {}", &log[..log.len().min(2500)]);
                }
            }
        }
    }
    assert!(uwc.child.try_wait().unwrap().is_none(), "uwc survived the layer surfaces");
    let _ = uwc.state();
    // Popups with extreme positioners, and windows with extreme size hints.
    for off in [i32::MIN, -1, 0, i32::MAX] {
        let mut c = uwc.connect();
        let parent = c.window("P", 200, 150);
        let qh = c.queue.handle();
        let pos = c.app.wm.create_positioner(&qh, ());
        pos.set_size(120, 60);
        pos.set_anchor_rect(off, off, i32::MAX, i32::MAX);
        pos.set_offset(off, off);
        pos.set_anchor(xdg_positioner::Anchor::BottomRight);
        pos.set_gravity(xdg_positioner::Gravity::BottomRight);
        pos.set_constraint_adjustment(xdg_positioner::ConstraintAdjustment::all());
        let surface = c.app.compositor.create_surface(&qh, ());
        let xdg = c.app.wm.get_xdg_surface(&surface, &qh, ());
        let popup = xdg.get_popup(Some(&parent.xdg), &pos, &qh, ());
        surface.commit();
        let _ = c.queue.roundtrip(&mut c.app);
        popup.destroy();
        parent.toplevel.set_min_size(i32::MAX, i32::MAX);
        parent.toplevel.set_max_size(i32::MAX, 1);
        parent.xdg.set_window_geometry(off, off, i32::MAX, i32::MAX);
        parent.surface.commit();
        let _ = c.queue.roundtrip(&mut c.app);
    }
    assert!(uwc.child.try_wait().unwrap().is_none(), "uwc survived the popups");
    // Many windows at once.
    let mut c = uwc.connect();
    let wins: Vec<_> = (0..150).map(|i| c.window(&format!("w{i}"), 40, 30)).collect();
    assert!(uwc.state()["windows"].as_array().unwrap().len() >= 100);
    drop(wins);
    assert!(uwc.cmd("overview").get("ok").is_some());
}

#[test]
fn windows_animate_in_moves_and_tag_switches() {
    let mut uwc = Uwc::start("fx", Some("options { open-ms 300\nmove-ms 300\ntag-ms 300 }"));
    let mut c = uwc.connect();
    let _w = c.window("A", 300, 200);
    // Opening fades and grows in; the reported position is the resting one throughout.
    let s = uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let id = win(&s, "A")["id"].as_u64().unwrap();
    assert_eq!((num(&win(&s, "A")["x"]), num(&win(&s, "A")["y"])), (350.0, 200.0));
    assert_eq!(s["monitors"][0]["animating"], true, "{s:#}");
    let s = uwc.wait("the open to finish", |s| s["monitors"][0]["animating"] == false);
    assert_eq!(num(&win(&s, "A")["x"]), 350.0);
    // A move by IPC reports its target at once and glides there.
    uwc.ok(&format!("move {id} 600 400"));
    let s = uwc.state();
    assert_eq!((num(&win(&s, "A")["x"]), num(&win(&s, "A")["y"])), (600.0, 400.0));
    assert_eq!(s["monitors"][0]["animating"], true);
    let s = uwc.wait("the glide to finish", |s| s["monitors"][0]["animating"] == false);
    assert_eq!(num(&win(&s, "A")["x"]), 600.0);
    // A window that comes into view with a tag switch fades in; going away is instant.
    uwc.ok("view 2");
    assert_eq!(uwc.state()["monitors"][0]["animating"], false);
    uwc.ok("view 1");
    assert_eq!(uwc.state()["monitors"][0]["animating"], true);
    uwc.wait("the fade to finish", |s| s["monitors"][0]["animating"] == false);
    // The options turn each off.
    uwc.ok("set move-ms 0");
    uwc.ok("set tag-ms 0");
    uwc.ok(&format!("move {id} 100 100"));
    uwc.ok("view 2");
    uwc.ok("view 1");
    assert_eq!(uwc.state()["monitors"][0]["animating"], false);
    uwc.ok("set open-ms 0");
    let _b = c.window("B", 200, 100);
    let s = uwc.wait("B", |s| s["windows"].as_array().unwrap().len() == 2);
    assert_eq!(s["monitors"][0]["animating"], false);
}

#[test]
fn closing_windows_fade_out() {
    // The fade itself needs a renderer (nested.py checks it pixel by pixel); headless skips the
    // ghost, but closing must behave with the option on: the window goes, focus falls back at
    // once (not after the fade), and nothing is left animating.
    let mut uwc = Uwc::start("close", Some("options { close-ms 300 }"));
    let mut c = uwc.connect();
    let wa = c.window("A", 300, 200);
    let _wb = c.window("B", 200, 100);
    let s = uwc.wait("two windows", |s| s["windows"].as_array().unwrap().len() == 2);
    let (ia, ib) = (win(&s, "A")["id"].as_u64().unwrap(), win(&s, "B")["id"].as_u64().unwrap());
    assert_eq!(uwc.cmd("get close-ms")["value"], 300.0);

    uwc.ok(&format!("close {ia}"));
    c.sync();
    c.dispatch_pending();
    wa.toplevel.destroy();
    wa.xdg.destroy();
    wa.surface.destroy();
    c.sync();
    let s = uwc.wait("A gone", |s| s["windows"].as_array().unwrap().len() == 1);
    assert_eq!(win(&s, "B")["focused"], true, "focus falls back at once, not after the fade");
    assert_eq!(win(&s, "B")["id"].as_u64().unwrap(), ib);
    uwc.wait("nothing left animating", |s| s["monitors"][0]["animating"] == false);
}

#[test]
fn move_resize_focus_close() {
    let mut uwc = Uwc::start("wm", None);
    let mut c = uwc.connect();
    let wa = c.window("A", 300, 200);
    let mut wb = c.window("B", 200, 100);
    let s = uwc.wait("two windows", |s| s["windows"].as_array().unwrap().len() == 2);
    let (ia, ib) = (win(&s, "A")["id"].as_u64().unwrap(), win(&s, "B")["id"].as_u64().unwrap());
    assert_eq!(win(&s, "B")["focused"], true, "newest window takes focus");

    uwc.ok(&format!("move {ia} -500 4000"));
    let a = uwc.state();
    assert_eq!((num(&win(&a, "A")["x"]), num(&win(&a, "A")["y"])), (-500.0, 4000.0), "the canvas is unbounded");

    uwc.ok(&format!("focus {ia}"));
    let s = uwc.state();
    assert_eq!(win(&s, "A")["focused"], true);
    assert_eq!(win(&s, "B")["focused"], false);
    // Keyboard focus follows into an off-screen window by panning to it.
    let vp = &s["monitors"][0]["viewport"];
    assert!(num(&vp["y"]) > 3000.0, "view should have moved to the window: {vp}");

    uwc.ok(&format!("resize {ib} 400 250"));
    std::thread::sleep(Duration::from_millis(50));
    c.follow_configure("B", &mut wb);
    uwc.wait("B resized", |s| win(s, "B")["width"] == 400 && win(s, "B")["height"] == 250);
    assert!(uwc.cmd("focus 9999").get("error").is_some());

    uwc.ok(&format!("close {ia}"));
    c.sync();
    c.dispatch_pending();
    assert_eq!(c.app.closed.len(), 1, "client is asked to close");
    wa.toplevel.destroy();
    wa.xdg.destroy();
    wa.surface.destroy();
    c.sync();
    let s = uwc.wait("A gone", |s| s["windows"].as_array().unwrap().len() == 1);
    assert_eq!(win(&s, "B")["focused"], true, "focus falls back to the remaining window");
}

#[test]
fn tags_are_separate_workspaces() {
    let mut uwc = Uwc::start("tags", None);
    let mut c = uwc.connect();
    let _a = c.window("A", 300, 200);
    uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    uwc.ok("pan 700 0"); // tag 1's view moves

    uwc.ok("view 2");
    let s = uwc.state();
    assert_eq!(s["monitors"][0]["tags"][1]["active"], true);
    assert_eq!(s["monitors"][0]["tags"][0]["active"], false);
    // Tag 2 has its own viewport, still at the origin.
    assert_eq!(s["monitors"][0]["viewport"]["x"], 0.0);
    let _b = c.window("B", 100, 100);
    let s = uwc.wait("B", |s| s["windows"].as_array().unwrap().len() == 2);
    assert_eq!(win(&s, "B")["tags"], 2, "a new window opens on the visible tag");
    assert_eq!(win(&s, "A")["tags"], 1);

    uwc.ok("view 1");
    let s = uwc.state();
    assert_eq!(s["monitors"][0]["viewport"]["x"], 700.0, "tag 1 keeps its own viewport");
    assert_eq!(win(&s, "A")["focused"], true);

    uwc.ok("toggleview 2");
    let s = uwc.state();
    assert!(s["monitors"][0]["tags"][0]["active"] == true && s["monitors"][0]["tags"][1]["active"] == true);
    assert!(uwc.cmd("view 10").get("error").is_some());
    assert!(uwc.cmd("view 0").get("error").is_some());
}

#[test]
fn a_tap_of_a_modifier_and_keys_that_act_when_let_go() {
    let cfg = r#"binds {
        Mod { view-tag 3; }
        Mod+W { view-tag 4; }
        A { view-tag 5; }
        A on-release=true { view-tag 6; }
        Mod+L on-release=true { view-tag 7; }
    }"#;
    let mut uwc = Uwc::start("tap", Some(cfg));
    let tag = |uwc: &mut Uwc| {
        let s = uwc.state();
        let tags = s["monitors"][0]["tags"].as_array().unwrap();
        tags.iter().position(|t| t["active"] == true).unwrap() + 1
    };
    let mut p = Pointer::new(&uwc);
    assert_eq!(tag(&mut uwc), 1);
    uwc.ok(&format!("key down {K_SUPER}"));
    assert_eq!(tag(&mut uwc), 1, "not yet");
    uwc.ok(&format!("key up {K_SUPER}"));
    assert_eq!(tag(&mut uwc), 3, "Super alone, let go");

    // Held for something else.
    uwc.ok(&format!("key down {K_SUPER}"));
    uwc.tap(K_W);
    uwc.ok(&format!("key up {K_SUPER}"));
    assert_eq!(tag(&mut uwc), 4, "another key");
    uwc.ok(&format!("key down {K_SUPER}"));
    p.press(&mut uwc, 0x110, wl_pointer::ButtonState::Pressed);
    p.press(&mut uwc, 0x110, wl_pointer::ButtonState::Released);
    uwc.ok(&format!("key up {K_SUPER}"));
    assert_eq!(tag(&mut uwc), 4, "a click");
    uwc.ok(&format!("key down {K_SHIFT}"));
    uwc.tap(K_SUPER);
    uwc.ok(&format!("key up {K_SHIFT}"));
    assert_eq!(tag(&mut uwc), 4, "with Shift it is another bind");

    // An ordinary key acts whatever happened meanwhile, also when its modifier went up first.
    uwc.ok("view 1");
    uwc.ok(&format!("key down {K_A}"));
    assert_eq!(tag(&mut uwc), 5);
    uwc.tap(K_H);
    uwc.ok(&format!("key up {K_A}"));
    assert_eq!(tag(&mut uwc), 6);
    uwc.ok(&format!("key down {K_SUPER}"));
    uwc.ok(&format!("key down {K_L}"));
    assert_eq!(tag(&mut uwc), 6);
    uwc.ok(&format!("key up {K_SUPER}"));
    uwc.ok(&format!("key up {K_L}"));
    assert_eq!(tag(&mut uwc), 7);
}

#[test]
fn a_moving_pointer_does_not_flood_subscribers() {
    let mut uwc = Uwc::start("news", None);
    let mut sub = UnixStream::connect(uwc.dir.join(format!("uwc-{}.sock", uwc.display))).unwrap();
    writeln!(sub, "subscribe").unwrap();
    sub.set_read_timeout(Some(Duration::from_millis(400))).unwrap();
    let mut lines = BufReader::new(sub);
    let mut told = move || {
        let (mut n, mut last) = (0, Value::Null);
        let mut line = String::new();
        while lines.read_line(&mut line).is_ok_and(|n| n > 0) {
            (n, last) = (n + 1, serde_json::from_str(&line).unwrap());
            line.clear();
        }
        (n, last)
    };
    told();
    let mut p = Pointer::new(&uwc);
    let start = Instant::now();
    for _ in 0..200 {
        p.p.motion(0, 1.0, 0.0);
        p.p.frame();
        p.c.sync();
    }
    let took = start.elapsed().as_millis() as u64;
    let at = cursor(&uwc.state());
    let (n, last) = told();
    assert!((1..=3 + took / 100).contains(&n), "{n} snapshots in {took} ms");
    assert_eq!(cursor(&last), at, "the last one says where it stopped");
    // Something that did change is told at once, also right after that.
    let start = Instant::now();
    uwc.ok("view 2");
    let (n, last) = told();
    assert!(n >= 1 && start.elapsed() < Duration::from_millis(900));
    assert_eq!(last["monitors"][0]["tags"][1]["active"], true);
}

#[test]
fn subscribers_see_changes_coalesced() {
    let mut uwc = Uwc::start("sub", None);
    let mut sub = UnixStream::connect(uwc.dir.join(format!("uwc-{}.sock", uwc.display))).unwrap();
    sub.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    writeln!(sub, "subscribe").unwrap();
    let mut r = BufReader::new(sub.try_clone().unwrap());
    let mut l = String::new();
    r.read_line(&mut l).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&l).unwrap()["event"], "state");

    for _ in 0..50 {
        writeln!(uwc.ipc, "pan 1 0").unwrap();
    }
    std::thread::sleep(Duration::from_millis(300));
    // Drain the 50 replies so the connection stays healthy.
    for _ in 0..50 {
        uwc.line();
    }
    sub.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
    let mut events = 0;
    loop {
        l.clear();
        match r.read_line(&mut l) {
            Ok(n) if n > 0 => events += 1,
            _ => break,
        }
    }
    assert!((1..50).contains(&events), "{events} events for 50 pans");
}

#[test]
fn config_error_is_reported_and_old_config_kept() {
    let dir_cfg = "options { border-width 5 }";
    let mut uwc = Uwc::start("cfg", Some(dir_cfg));
    let got = uwc.cmd("get border-width");
    assert_eq!(got["value"], 5);
    std::fs::write(uwc.dir.join("config.kdl"), "options { nonsense 1 }").unwrap();
    let r = uwc.cmd("reload");
    assert!(r["error"].as_str().unwrap().contains("nonsense"), "{r}");
    let s = uwc.state();
    assert!(s["config_error"].as_str().unwrap().contains("nonsense"));
    assert_eq!(uwc.cmd("get border-width")["value"], 5, "the old config stays");
    std::fs::write(uwc.dir.join("config.kdl"), "options { border-width 7 }").unwrap();
    uwc.ok("reload");
    assert_eq!(uwc.cmd("get border-width")["value"], 7);
    let s = uwc.state();
    assert_eq!(s["config_error"], Value::Null);
    assert!(num(&s["config_rev"]) >= 2.0);
}

#[test]
fn overview_fits_all_windows_and_toggles_back() {
    let mut uwc = Uwc::start("overview", None);
    let mut c = uwc.connect();
    let _a = c.window("A", 300, 200);
    let _b = c.window("B", 300, 200);
    let s = uwc.wait("two", |s| s["windows"].as_array().unwrap().len() == 2);
    let ib = win(&s, "B")["id"].as_u64().unwrap();
    uwc.ok(&format!("move {ib} 3000 2000"));
    uwc.ok("overview");
    let z = num(&uwc.state()["monitors"][0]["viewport"]["zoom"]);
    assert!(z < 0.5, "zoomed out to fit both windows: {z}");
    uwc.ok("overview");
    assert_eq!(uwc.state()["monitors"][0]["viewport"]["zoom"], 1.0);
}

#[test]
fn quit_ends_the_compositor() {
    let mut uwc = Uwc::start("quit", None);
    uwc.ok("quit");
    let start = Instant::now();
    while uwc.child.try_wait().unwrap().is_none() {
        assert!(start.elapsed() < Duration::from_secs(5), "did not exit");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn bars_reserve_space_and_windows_open_in_the_rest() {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity as K};
    let mut uwc = Uwc::start("bar", None);
    let mut c = uwc.connect();
    // A 30 px bar along the top edge, full width (width 0 = stretch between the anchors).
    let _bar = c.layer(
        "bar",
        zwlr_layer_shell_v1::Layer::Top,
        Anchor::Top | Anchor::Left | Anchor::Right,
        (0, 30),
        30,
        K::None,
    );
    let s = uwc.wait("bar", |s| !s["monitors"][0]["layers"].as_array().unwrap().is_empty());
    let m = &s["monitors"][0];
    let bar = &m["layers"][0];
    assert_eq!((&bar["namespace"], &bar["layer"]), (&"bar".into(), &"top".into()));
    assert_eq!((num(&bar["x"]), num(&bar["y"]), num(&bar["width"]), num(&bar["height"])), (0.0, 0.0, 1000.0, 30.0));
    let wa = &m["work_area"];
    assert_eq!((num(&wa["y"]), num(&wa["height"])), (30.0, 570.0), "the bar's exclusive zone is reserved");

    // A window opens centred in what is left: y = 30 + (570 - 200) / 2.
    let _w = c.window("A", 300, 200);
    let s = uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let a = win(&s, "A");
    assert_eq!((num(&a["x"]), num(&a["y"])), (350.0, 215.0));
    // The bar is screen-fixed: panning and zooming leave it alone.
    uwc.ok("pan 500 500");
    uwc.ok("zoom 0.5");
    let bar = &uwc.state()["monitors"][0]["layers"][0];
    assert_eq!((num(&bar["x"]), num(&bar["y"]), num(&bar["width"])), (0.0, 0.0, 1000.0));
}

#[test]
fn an_exclusive_launcher_takes_the_keyboard_and_gives_it_back() {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity as K};
    let mut uwc = Uwc::start("launcher", None);
    let mut c = uwc.connect();
    let _w = c.window("A", 300, 200);
    uwc.wait("A", |s| win(s, "A")["focused"] == true);

    let l = c.layer("launcher", zwlr_layer_shell_v1::Layer::Overlay, Anchor::empty(), (400, 300), 0, K::Exclusive);
    let s = uwc.wait("launcher has the keyboard", |s| {
        s["monitors"][0]["layers"].as_array().unwrap().iter().any(|l| l["keyboard"] == true)
    });
    assert_eq!(s["keyboard_focus"]["layer"], "launcher");
    let la = &s["monitors"][0]["layers"][0];
    // Centred when not anchored.
    assert_eq!((num(&la["x"]), num(&la["y"])), (300.0, 150.0));
    assert!(uwc.cmd("focus 1").get("ok").is_some());
    let s = uwc.state();
    assert_eq!(
        s["monitors"][0]["layers"][0]["keyboard"], true,
        "window focus does not take it from an exclusive layer"
    );
    assert_eq!(s["keyboard_focus"]["layer"], "launcher");

    l.layer.destroy();
    l.surface.destroy();
    c.sync();
    let s = uwc.wait("launcher gone", |s| s["monitors"][0]["layers"].as_array().unwrap().is_empty());
    assert_eq!(win(&s, "A")["focused"], true);
    assert_eq!(s["keyboard_focus"]["window"], win(&s, "A")["id"], "the window gets the seat's keyboard back");
}

#[test]
fn set_changes_options_live_and_rejects_bad_values() {
    let mut uwc = Uwc::start("set", Some("vars { accent \"#7aa2f7\" }\noptions { corner-radius 12 }"));
    let rev = num(&uwc.state()["config_rev"]);
    uwc.ok("set focus-color \"$accent\"");
    assert_eq!(uwc.cmd("get focus-color")["value"], "#7aa2f7ff", "vars from the file work in set");
    uwc.ok("set focus-gradient \"#ff0000\" \"#00ff00\" \"#0000ff\" angle=30");
    let g = uwc.cmd("get focus-gradient")["value"].clone();
    assert_eq!(g["angle"], 30.0);
    assert_eq!(g["colors"].as_array().unwrap().len(), 3);
    uwc.ok("set inactive-opacity 0.8");
    assert_eq!(uwc.cmd("get inactive-opacity")["value"], 0.8);
    assert!(num(&uwc.state()["config_rev"]) > rev, "config_rev tells shells to get again");

    for bad in [
        "set corner-radius -3",
        "set opacity 2",
        "set nonsense 1",
        "set mod-key \"Alt\"",
        "set",
        "set focus-gradient \"#fff\"",
    ] {
        assert!(uwc.cmd(bad).get("error").is_some(), "should refuse: {bad}");
    }
    assert_eq!(uwc.cmd("get corner-radius")["value"], 12.0, "a refused set changes nothing");
    // `set` lasts until the next reload, like in uwm.
    uwc.ok("reload");
    assert_eq!(uwc.cmd("get inactive-opacity")["value"], 1.0);
    assert_eq!(uwc.cmd("get focus-gradient")["value"], Value::Null);
}

#[test]
fn bars_see_tags_as_workspaces_and_can_switch_them() {
    const ACTIVE: u32 = 1;
    let mut uwc = Uwc::start("workspaces", None);
    let mut c = uwc.connect();
    let m = c.bind_workspaces();
    assert_eq!(c.app.ws.len(), 9);
    let names: Vec<String> = c.app.ws.iter().map(|h| c.app.ws_info[&h.id()].name.clone()).collect();
    assert_eq!(names, (1..=9).map(|i| i.to_string()).collect::<Vec<_>>());
    let three = c.app.ws_info[&c.ws("3").0.id()].clone();
    assert_eq!(three.id, "uwc-tag-3");
    assert_eq!(three.coordinates, 3u32.to_ne_bytes().to_vec());
    assert_eq!((c.ws("1").1, c.ws("2").1), (ACTIVE, 0));
    assert!(c.app.ws_done >= 1);

    // A click on workspace 3: activate + commit views it alone.
    c.ws("3").0.activate();
    m.commit();
    c.sync();
    let s = uwc.wait("tag 3 viewed", |s| s["monitors"][0]["tags"][2]["active"] == true);
    assert_eq!(s["monitors"][0]["tags"][0]["active"], false);
    c.sync();
    assert_eq!((c.ws("1").1, c.ws("3").1), (0, ACTIVE), "the bar is told");

    // Changes from elsewhere (IPC, keys) reach the bar too, with a done.
    let done = c.app.ws_done;
    uwc.ok("toggleview 5");
    std::thread::sleep(Duration::from_millis(50));
    c.sync();
    assert_eq!((c.ws("3").1, c.ws("5").1), (ACTIVE, ACTIVE));
    assert!(c.app.ws_done > done);

    // A deactivation makes the batch a toggle.
    c.ws("3").0.deactivate();
    m.commit();
    c.sync();
    uwc.wait("only tag 5", |s| {
        s["monitors"][0]["tags"][2]["active"] == false && s["monitors"][0]["tags"][4]["active"] == true
    });
    // Deactivating the last visible tag is ignored.
    c.ws("5").0.deactivate();
    m.commit();
    c.sync();
    assert_eq!(uwc.state()["monitors"][0]["tags"][4]["active"], true);
    // Requests without a commit do nothing.
    c.ws("7").0.activate();
    c.sync();
    assert_eq!(uwc.state()["monitors"][0]["tags"][6]["active"], false);

    // A wl_output bound after the manager still gets the group announced on it.
    assert_eq!(c.app.ws_group_outputs, 0);
    let _o = c.bind_output();
    std::thread::sleep(Duration::from_millis(50));
    c.sync();
    assert_eq!(c.app.ws_group_outputs, 1);
}

#[test]
fn pinned_windows_stay_on_screen_and_on_every_tag() {
    let mut uwc = Uwc::start("pin", None);
    let mut c = uwc.connect();
    let _a = c.window("A", 300, 200);
    let s = uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let a = win(&s, "A").clone();
    let id = a["id"].as_u64().unwrap();
    uwc.ok(&format!("pin {id}"));
    assert_eq!(win(&uwc.state(), "A")["pinned"], true);
    // Panning moves the canvas under it: its canvas position follows the fixed screen spot.
    uwc.ok("pan 500 -100");
    let s = uwc.state();
    assert_eq!((num(&win(&s, "A")["x"]), num(&win(&s, "A")["y"])), (num(&a["x"]) + 500.0, num(&a["y"]) - 100.0));
    // Shown on every tag: it keeps the focus across a tag switch.
    uwc.ok("view 4");
    let s = uwc.state();
    assert_eq!(win(&s, "A")["focused"], true);
    assert_eq!(s["keyboard_focus"]["window"], id);
    // Unpinned, it lands on the canvas where it was on screen, on the tag in view.
    uwc.ok(&format!("unpin {id}"));
    let s = uwc.state();
    let a2 = win(&s, "A");
    assert_eq!((a2["pinned"].clone(), a2["tags"].clone()), (false.into(), 8.into()));
    // Tag 4's view is at the origin, so the screen spot (350, 200) is canvas (350, 200).
    assert_eq!((num(&a2["x"]), num(&a2["y"])), (350.0, 200.0));
}

#[test]
fn minimized_windows_leave_and_come_back_where_you_are() {
    let mut uwc = Uwc::start("minimize", None);
    let mut c = uwc.connect();
    let _a = c.window("A", 300, 200);
    let _b = c.window("B", 300, 200);
    let s = uwc.wait("two", |s| s["windows"].as_array().unwrap().len() == 2);
    let (ia, ib) = (win(&s, "A")["id"].as_u64().unwrap(), win(&s, "B")["id"].as_u64().unwrap());
    uwc.ok(&format!("minimize {ib}"));
    let s = uwc.state();
    assert_eq!(win(&s, "B")["minimized"], true);
    assert_eq!(s["keyboard_focus"]["window"], ia, "focus moves to what is left");
    // Restored on another tag: it comes to you.
    uwc.ok("view 3");
    uwc.ok(&format!("restore {ib}"));
    let s = uwc.state();
    let b = win(&s, "B");
    assert_eq!(
        (b["minimized"].clone(), b["tags"].clone(), b["focused"].clone()),
        (false.into(), 4.into(), true.into())
    );
}

#[test]
fn a_window_that_hides_itself_unmaps_and_comes_back_where_it_was() {
    let mut uwc = Uwc::start("unmap", None);
    let mut c = uwc.connect();
    let a = c.window("A", 300, 200);
    let _b = c.window("B", 300, 200);
    let s = uwc.wait("two", |s| s["windows"].as_array().unwrap().len() == 2);
    let (ia, ib) = (win(&s, "A")["id"].as_u64().unwrap(), win(&s, "B")["id"].as_u64().unwrap());
    let (ax, ay) = (win(&s, "A")["x"].clone(), win(&s, "A")["y"].clone());

    // A NULL buffer attach is the client hiding its window: it vanishes and focus moves on.
    uwc.ok(&format!("focus {ia}"));
    a.surface.attach(None, 0, 0);
    a.surface.commit();
    c.sync();
    let s = uwc.wait("A hidden", |s| s["windows"].as_array().unwrap().len() == 1);
    assert_eq!(win(&s, "B")["id"].as_u64().unwrap(), ib);
    assert_eq!(s["keyboard_focus"]["window"], ib, "focus falls to what is left");

    // Committing a buffer again maps it where it was, not centred, with the same id.
    a.surface.attach(Some(&a._buf), 0, 0);
    a.surface.commit();
    c.sync();
    let s = uwc.wait("A back", |s| s["windows"].as_array().unwrap().len() == 2);
    let w = win(&s, "A");
    assert_eq!((w["id"].clone(), w["x"].clone(), w["y"].clone()), (ia.into(), ax, ay));

    // The session keeps a window that hid itself, so it can be restored next time.
    uwc.ok("session save");
    let file =
        std::env::temp_dir().join(format!("uwc-test-{}-unmap", std::process::id())).join("state/uwc/session.json");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved["windows"].as_array().unwrap().len(), 2);
}

#[test]
fn fullscreen_covers_the_output_and_gives_the_size_back() {
    let mut uwc = Uwc::start("fullscreen", None);
    let mut c = uwc.connect();
    let mut a = c.window("A", 300, 200);
    let s = uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let (id, x, y) = (win(&s, "A")["id"].as_u64().unwrap(), win(&s, "A")["x"].clone(), win(&s, "A")["y"].clone());

    uwc.ok(&format!("fullscreen {id}"));
    std::thread::sleep(Duration::from_millis(50));
    c.follow_configure("A", &mut a);
    let s = uwc.wait("fullscreen size", |s| win(s, "A")["width"] == 1000);
    assert_eq!((win(&s, "A")["height"].clone(), win(&s, "A")["fullscreen"].clone()), (600.into(), true.into()));
    assert!(uwc.cmd(&format!("pin {id}")).get("error").is_some(), "no pinning while fullscreen");

    uwc.ok(&format!("unfullscreen {id}"));
    std::thread::sleep(Duration::from_millis(50));
    c.follow_configure("A", &mut a);
    let s = uwc.wait("size back", |s| win(s, "A")["width"] == 300);
    let w = win(&s, "A");
    assert_eq!((w["height"].clone(), w["fullscreen"].clone()), (200.into(), false.into()));
    assert_eq!((w["x"].clone(), w["y"].clone()), (x, y), "same place on the canvas");

    // The client can ask for it too.
    a.toplevel.set_fullscreen(None);
    c.sync();
    std::thread::sleep(Duration::from_millis(50));
    c.follow_configure("A", &mut a);
    uwc.wait("client-requested fullscreen", |s| win(s, "A")["fullscreen"] == true && win(s, "A")["width"] == 1000);
    a.toplevel.unset_fullscreen();
    c.sync();
    std::thread::sleep(Duration::from_millis(50));
    c.follow_configure("A", &mut a);
    uwc.wait("client left fullscreen", |s| win(s, "A")["fullscreen"] == false && win(s, "A")["width"] == 300);
}

#[test]
fn windowed_fullscreen_is_between_uwc_and_the_program() {
    let cfg = "rule { match title=\"Video\"; windowed-fullscreen true }";
    let mut uwc = Uwc::start("windowed", Some(cfg));
    let mut c = uwc.connect();
    let mut a = c.window("Video", 300, 200);
    let s = uwc.wait("Video", |s| !s["windows"].as_array().unwrap().is_empty());
    let id = win(&s, "Video")["id"].as_u64().unwrap();
    let place = |uwc: &mut Uwc| {
        let s = uwc.state();
        let w = win(&s, "Video").clone();
        let size = (w["width"].as_i64().unwrap(), w["height"].as_i64().unwrap());
        (w["x"].clone(), w["y"].clone(), size, w["fullscreen"] == true, w["windowed_fullscreen"] == true)
    };
    let (x, y, size, ..) = place(&mut uwc);
    let top = a.toplevel.clone();
    let mut told = |c: &mut Client, uwc: &mut Uwc| {
        c.sync();
        uwc.state();
        c.sync();
        if c.app.asked.is_some() {
            c.follow_configure("Video", &mut a);
        }
        c.app.fullscreen
    };

    // Its own button: a rule keeps it in its window.
    top.set_fullscreen(None);
    assert!(told(&mut c, &mut uwc));
    assert_eq!(place(&mut uwc), (x.clone(), y.clone(), size, false, true));
    top.unset_fullscreen();
    assert!(!told(&mut c, &mut uwc));
    assert_eq!(place(&mut uwc), (x.clone(), y.clone(), size, false, false));

    // By hand, then really fullscreen, then back in one step.
    uwc.ok(&format!("windowed-fullscreen {id}"));
    assert!(told(&mut c, &mut uwc));
    uwc.ok(&format!("fullscreen {id}"));
    assert!(told(&mut c, &mut uwc));
    assert_eq!(place(&mut uwc).2, (1000, 600));
    // From fullscreen into the window: the size it had, and the program never hears that it is over.
    let ends = c.app.fullscreen_ends;
    uwc.ok(&format!("windowed-fullscreen {id}"));
    assert!(told(&mut c, &mut uwc));
    assert_eq!(c.app.fullscreen_ends, ends);
    assert_eq!(place(&mut uwc), (x.clone(), y.clone(), size, false, true));
    uwc.ok(&format!("unfullscreen {id}"));
    assert!(!told(&mut c, &mut uwc));
    assert_eq!(place(&mut uwc), (x, y, size, false, false));
}

const RULES: &str = r#"
rule {
    match title="Pip"
    open { pinned; size 320 180; position 20 20; focus false }
}
rule {
    match title="Later"
    open { tag 5 }
}
rule {
    match title="Hidden*"
    open { minimized }
}
rule {
    match title="Big"
    open { fullscreen }
}
rule {
    match app-id="uwc.*" focused=false
    exclude title="Pip"
    border-width 9
}
"#;

#[test]
fn open_rules_place_size_and_hide_new_windows() {
    let mut uwc = Uwc::start("open-rules", Some(RULES));
    let mut c = uwc.connect();
    let _main = c.window("Main", 300, 200);
    let main = win(&uwc.wait("Main", |s| !s["windows"].as_array().unwrap().is_empty()), "Main")["id"].clone();

    let _pip = c.window("Pip", 500, 500);
    let s = uwc.wait("Pip", |s| s["windows"].as_array().unwrap().len() == 2);
    let pip = win(&s, "Pip");
    assert_eq!(
        (pip["pinned"].clone(), pip["width"].clone(), pip["height"].clone()),
        (true.into(), 320.into(), 180.into())
    );
    assert_eq!((num(&pip["x"]), num(&pip["y"])), (20.0, 20.0), "a pinned window's position is a screen spot");
    assert_eq!(s["keyboard_focus"]["window"], main, "focus false keeps the keyboard where it was");

    let _later = c.window("Later", 100, 100);
    let s = uwc.wait("Later", |s| s["windows"].as_array().unwrap().len() == 3);
    assert_eq!(win(&s, "Later")["tags"], 16);
    assert_eq!(s["keyboard_focus"]["window"], main, "a window opening out of sight does not take the keyboard");

    let _hidden = c.window("Hidden scratch", 100, 100);
    let s = uwc.wait("Hidden", |s| s["windows"].as_array().unwrap().len() == 4);
    assert_eq!(win(&s, "Hidden scratch")["minimized"], true);

    let _big = c.window("Big", 100, 100);
    let s = uwc.wait("Big", |s| s["windows"].as_array().unwrap().len() == 5);
    let big = win(&s, "Big");
    assert_eq!(
        (big["fullscreen"].clone(), big["width"].clone(), big["height"].clone()),
        (true.into(), 1000.into(), 600.into()),
        "fullscreen from the very first configure"
    );
}

#[test]
fn decoration_rules_follow_window_state_live() {
    let mut uwc = Uwc::start("deco-rules", Some(RULES));
    let mut c = uwc.connect();
    let _a = c.window("A", 300, 200);
    let _b = c.window("B", 300, 200);
    let s = uwc.wait("two", |s| s["windows"].as_array().unwrap().len() == 2);
    let (a, b) = (win(&s, "A")["id"].as_u64().unwrap(), win(&s, "B")["id"].as_u64().unwrap());
    let bw = |uwc: &mut Uwc, id: u64| uwc.cmd(&format!("get-window {id}"))["options"]["border-width"].clone();
    let base = uwc.cmd("get border-width")["value"].clone();
    assert_ne!(base, 9);
    // B has focus; the focused=false rule thickens A's border only.
    assert_eq!((bw(&mut uwc, a), bw(&mut uwc, b)), (9.into(), base.clone()));
    uwc.ok(&format!("focus {a}"));
    assert_eq!((bw(&mut uwc, a), bw(&mut uwc, b)), (base, 9.into()), "the rule follows focus");

    // Rules over IPC: later ones win, and `rule clear` / reload drop them.
    uwc.ok(r#"rule { match title="A"; opacity 0.5; border-width 3 }"#);
    let o = uwc.cmd(&format!("get-window {a}"))["options"].clone();
    assert_eq!((o["opacity"].clone(), o["border-width"].clone()), (0.5.into(), 3.into()));
    assert_eq!(uwc.cmd("rules"), serde_json::json!({"event": "rules", "file": 5, "ipc": 1}));
    for bad in [r#"rule { match app-id=1 }"#, "rule { sloppy-focus false }", "rule nonsense", "rule { opacity 9 }"] {
        assert!(uwc.cmd(bad).get("error").is_some(), "should refuse: {bad}");
    }
    uwc.ok("rule clear");
    assert_eq!(uwc.cmd(&format!("get-window {a}"))["options"]["opacity"], 1.0);
    uwc.ok(r#"rule { opacity 0.7 }"#);
    uwc.ok("reload");
    assert_eq!(uwc.cmd("rules")["ipc"], 0, "reload drops IPC rules");
}

#[test]
fn bookmarks_remember_views_per_tag() {
    let mut uwc = Uwc::start("bookmarks", None);
    uwc.ok("panto 1000 -500");
    uwc.ok("zoom 0.5");
    uwc.ok("bookmark save 1");
    let saved = uwc.state()["monitors"][0]["viewport"].clone();
    uwc.ok("home");
    uwc.ok("bookmark goto 1");
    assert_eq!(uwc.state()["monitors"][0]["viewport"], saved);
    let bm = uwc.state()["monitors"][0]["tags"][0]["bookmarks"].clone();
    assert_eq!(bm.as_array().unwrap().len(), 1);
    assert_eq!(bm[0]["n"], 1);
    // Another tag has its own.
    uwc.ok("view 2");
    assert!(uwc.cmd("bookmark goto 1").get("error").is_some());
    for bad in ["bookmark goto 0", "bookmark goto 10", "bookmark jump 1", "bookmark save"] {
        assert!(uwc.cmd(bad).get("error").is_some(), "should refuse: {bad}");
    }
}

#[test]
fn uwc_msg_talks_to_the_compositor() {
    let mut uwc = Uwc::start("msg", None);
    let sock = uwc.dir.join(format!("uwc-{}.sock", uwc.display));
    let msg = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_uwc")).arg("msg").args(args).env("UWC_SOCKET", &sock).output().unwrap()
    };
    let out = msg(&["state"]);
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["event"], "state");
    assert_eq!(String::from_utf8_lossy(&out.stdout).lines().count(), 1, "one JSON line");

    // Arguments are joined into the command line; a shell-unquoted color is a bare KDL string.
    assert!(msg(&["set", "focus-color", "#ff0000"]).status.success());
    assert_eq!(uwc.cmd("get focus-color")["value"], "#ff0000ff");
    assert!(msg(&["rule", "{ match app-id=\"mpv\"; opacity 0.9 }"]).status.success());
    assert_eq!(uwc.cmd("rules")["ipc"], 1);

    // Errors: caught locally before connecting, or reported by the compositor; both exit 1.
    let bad = msg(&["pan", "x"]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("not a number"));
    let bad = msg(&["focus", "999"]);
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("no window 999"));

    let pretty = msg(&["-p", "get", "corner-radius"]);
    assert!(String::from_utf8_lossy(&pretty.stdout).lines().count() > 1);
    let help = msg(&["--help"]);
    assert!(String::from_utf8_lossy(&help.stdout).contains("bookmark save N"));

    // subscribe streams: the first snapshot arrives, then one per change.
    let mut sub = Command::new(env!("CARGO_BIN_EXE_uwc"))
        .args(["msg", "subscribe"])
        .env("UWC_SOCKET", &sock)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(sub.stdout.take().unwrap()).lines();
    let first: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(first["event"], "state");
    uwc.ok("pan 7 0");
    let next: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(next["monitors"][0]["viewport"]["x"], 7);
    let _ = sub.kill();
    let _ = sub.wait();
}

#[test]
fn zoomed_windows_are_asked_to_render_sharper() {
    let mut uwc = Uwc::start("sharp-zoom", Some("options { zoom-settle-ms 60 }"));
    let mut c = uwc.connect();
    let w = c.window("A", 300, 200);
    uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let qh = c.queue.handle();
    let mgr: wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let _fs = mgr.get_fractional_scale(&w.surface, &qh, ());
    c.sync();
    assert_eq!(c.app.frac, Some(120), "scale 1 at zoom 1");

    let settle = |c: &mut Client| {
        std::thread::sleep(Duration::from_millis(150));
        c.sync();
    };
    uwc.ok("set view-ms 0"); // these are about render scale, not easing
    uwc.ok("zoom 2");
    c.sync();
    assert_eq!(c.app.frac, Some(120), "not while the zoom may still be moving");
    settle(&mut c);
    assert_eq!(c.app.frac, Some(240), "2x once it settled");
    assert_eq!(c.app.buffer_scale, Some(2), "and the integer preferred buffer scale for older clients");

    uwc.ok("zoom 8");
    settle(&mut c);
    assert_eq!(c.app.frac, Some(360), "capped at zoom-render-scale-max 3");
    uwc.ok("zoom 0.5");
    settle(&mut c);
    assert_eq!(c.app.frac, Some(120), "zoomed out: no lower than zoom-render-scale-min 1");
    uwc.ok("set zoom-render-scale-min 0.5");
    settle(&mut c);
    assert_eq!(c.app.frac, Some(60), "unless that allows it");

    // A pinned window is not zoomed, so it renders at the output scale.
    let id = win(&uwc.state(), "A")["id"].as_u64().unwrap();
    uwc.ok(&format!("pin {id}"));
    settle(&mut c);
    assert_eq!(c.app.frac, Some(120));
}

#[test]
fn windows_have_their_own_scale_on_the_canvas() {
    let mut uwc = Uwc::start(
        "window-scale",
        Some("options { zoom-settle-ms 40 }\nrule { match title=\"Small\"; open { scale 0.5 } }"),
    );
    let mut c = uwc.connect();
    let w = c.window("A", 300, 200);
    let s = uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let a = win(&s, "A").clone();
    let id = a["id"].as_u64().unwrap();
    assert_eq!((num(&a["x"]), num(&a["y"]), num(&a["scale"])), (350.0, 200.0, 1.0));

    // Half size around its centre (500, 300): the footprint is 150x100 at (425, 250).
    uwc.ok(&format!("window-scale {id} 0.5"));
    let a = win(&uwc.state(), "A").clone();
    assert_eq!((num(&a["x"]), num(&a["y"]), num(&a["scale"])), (425.0, 250.0, 0.5));
    assert_eq!((num(&a["width"]), num(&a["height"])), (300.0, 200.0), "the client keeps its size");

    // It renders for the scale it is shown at: view zoom x its own scale.
    let qh = c.queue.handle();
    let mgr: wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let _fs = mgr.get_fractional_scale(&w.surface, &qh, ());
    uwc.ok("set view-ms 0"); // these are about render scale, not easing
    uwc.ok("zoom 4");
    std::thread::sleep(Duration::from_millis(120));
    c.sync();
    assert_eq!(c.app.frac, Some(240), "zoom 4 x scale 0.5 = 2");

    for bad in [format!("window-scale {id} 9"), format!("window-scale {id} 0"), "window-scale 999 1".to_string()] {
        assert!(uwc.cmd(&bad).get("error").is_some(), "should refuse: {bad}");
    }
    uwc.ok(&format!("fullscreen {id}"));
    assert!(uwc.cmd(&format!("window-scale {id} 1")).get("error").is_some(), "not while fullscreen");

    let _small = c.window("Small", 200, 100);
    let s = uwc.wait("Small", |s| s["windows"].as_array().unwrap().len() == 2);
    assert_eq!(num(&win(&s, "Small")["scale"]), 0.5, "open {{ scale }} from a rule");
}

#[test]
fn saving_a_shader_file_reloads_it() {
    let mut uwc = Uwc::start("shader-watch", Some("options { background-shader \"bg.glsl\" }"));
    // Relative paths are next to the config file.
    std::fs::write(
        uwc.dir.join("bg.glsl"),
        "vec4 background(vec2 p, vec2 s, float t, vec2 v, float z) { return vec4(1.0); }\n",
    )
    .unwrap();
    uwc.ok("reload");
    let rev = num(&uwc.state()["config_rev"]);
    std::thread::sleep(Duration::from_millis(1100)); // the mtime has 1 s resolution on some filesystems
    std::fs::write(
        uwc.dir.join("bg.glsl"),
        "vec4 background(vec2 p, vec2 s, float t, vec2 v, float z) { return vec4(0.5); }\n",
    )
    .unwrap();
    uwc.wait("reload after the shader changed", |s| num(&s["config_rev"]) > rev);
    assert_eq!(uwc.cmd("get background-shader")["value"], "bg.glsl");
}

#[test]
fn the_canvas_comes_back_after_a_restart() {
    let state = std::env::temp_dir().join(format!("uwc-test-{}-session-state", std::process::id()));
    let file = state.join("uwc/session.json");
    let where_a;
    {
        let mut uwc = Uwc::start_with_state("session1", None, &state);
        let mut c = uwc.connect();
        let _a = c.window("A", 300, 200);
        let _b = c.window("B", 200, 100);
        let s = uwc.wait("two", |s| s["windows"].as_array().unwrap().len() == 2);
        let (a, b) = (win(&s, "A")["id"].as_u64().unwrap(), win(&s, "B")["id"].as_u64().unwrap());
        uwc.ok(&format!("move {a} 1234 567"));
        uwc.ok(&format!("window-scale {a} 0.75"));
        // Scaling keeps the centre, so the corner moved: remember where it is now.
        let s = uwc.state();
        where_a = (num(&win(&s, "A")["x"]), num(&win(&s, "A")["y"]));
        uwc.ok(&format!("pin {b}"));
        uwc.ok("panto 40 50");
        uwc.ok("bookmark save 2");
        uwc.ok("view 3");
        uwc.ok("panto 500 -200");
        uwc.ok("session save");
        assert!(file.exists());
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "the session file names your windows: owner only, was {mode:o}");
        }
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["windows"].as_array().unwrap().len(), 2);
        uwc.ok("quit");
        let start = Instant::now();
        while uwc.child.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    let mut uwc = Uwc::start_with_state("session2", None, &state);
    let s = uwc.state();
    let m = &s["monitors"][0];
    assert_eq!(m["tags"][2]["active"], true, "the tags in view come back");
    assert_eq!((num(&m["viewport"]["x"]), num(&m["viewport"]["y"])), (500.0, -200.0), "and their views");
    assert_eq!(m["tags"][0]["bookmarks"][0]["n"], 2, "and the bookmarks");

    let mut c = uwc.connect();
    let _a = c.window("A", 640, 480);
    let s = uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let a = win(&s, "A");
    assert_eq!((num(&a["x"]), num(&a["y"]), num(&a["scale"])), (where_a.0, where_a.1, 0.75), "where it was, its scale");
    assert_eq!((num(&a["width"]), num(&a["height"])), (300.0, 200.0), "its size, in the first configure");
    assert_eq!(a["tags"], 1);
    let _b = c.window("B", 200, 100);
    let s = uwc.wait("B", |s| s["windows"].as_array().unwrap().len() == 2);
    assert_eq!(win(&s, "B")["pinned"], true);
    // Nothing remembered for this one: it opens as usual.
    let _c2 = c.window("C", 100, 100);
    let s = uwc.wait("C", |s| s["windows"].as_array().unwrap().len() == 3);
    assert_eq!(win(&s, "C")["tags"], 4, "on the tag in view");

    uwc.ok("session forget");
    assert!(!file.exists());
    assert!(uwc.cmd("session").get("error").is_some());
    drop(uwc);
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn a_row_of_windows_goes_on_and_the_view_goes_along() {
    let state = std::env::temp_dir().join(format!("uwc-test-{}-row-state", std::process::id()));
    let cfg = r#"options { tile-gap 10; tile-inner-gap 10; view-ms 0; move-ms 0 }
        binds {
            MouseLeft { drag-move; }
            MouseRight { drag-resize; }
            H { move-window "left"; }
            L { resize-window "right"; }
            W { focus-direction "left"; }
            R { close-window; }
        }"#;
    let mut uwc = Uwc::start_with_state("row1", Some(cfg), &state);
    let mut apps = Apps(vec![]);
    uwc.ok("tile row");
    for t in ["A", "B", "C"] {
        apps.open(&mut uwc, t);
    }
    // Two fit on the screen; the third is next to them, and the view goes there.
    apps.wait_rect(&mut uwc, "A", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 580));
    apps.wait_rect(&mut uwc, "C", (1000, 10, 485, 580));
    uwc.wait("the view to follow", |s| s["monitors"][0]["viewport"]["x"] == 495.0);
    // Keyboard focus takes the view back, only as far as it has to.
    uwc.tap(K_W);
    assert_eq!(uwc.view_x(), 495.0, "B is in view already");
    uwc.tap(K_W);
    uwc.wait("A in view", |s| s["monitors"][0]["viewport"]["x"] == 0.0);
    // A new window opens beside the focused one.
    apps.open(&mut uwc, "D");
    apps.wait_rect(&mut uwc, "D", (505, 10, 485, 580));
    apps.wait_rect(&mut uwc, "B", (1000, 10, 485, 580));
    // Keys that move and resize windows stay within the row.
    uwc.tap(K_H);
    apps.wait_rect(&mut uwc, "D", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "A", (505, 10, 485, 580));
    uwc.tap(K_H);
    uwc.tap(K_L);
    apps.wait_rect(&mut uwc, "D", (10, 10, 535, 580));
    apps.wait_rect(&mut uwc, "A", (555, 10, 485, 580));
    uwc.ok("tile ratio 1");
    apps.wait_rect(&mut uwc, "D", (10, 10, 980, 580));
    uwc.ok("tile ratio 0.25");
    apps.wait_rect(&mut uwc, "D", (10, 10, 238, 580));
    apps.wait_rect(&mut uwc, "A", (258, 10, 485, 580));
    let s = uwc.state();
    assert!(s["windows"].as_array().unwrap().iter().all(|w| w["floating"] == false));
    settle(&mut uwc);

    // Dropped between two others, and made wider by its edge.
    pointer_drag(&mut apps.0[3].0, 0x110, (100, 300), (700, 300));
    apps.wait_rect(&mut uwc, "A", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "D", (505, 10, 238, 580));
    settle(&mut uwc);
    pointer_drag(&mut apps.0[3].0, 0x111, (700, 300), (799, 300));
    apps.wait_rect(&mut uwc, "D", (505, 10, 337, 580));
    apps.wait_rect(&mut uwc, "B", (852, 10, 485, 580));

    // Order and widths are there again after a restart, whatever comes first.
    uwc.ok("session save");
    uwc.ok("quit");
    let start = Instant::now();
    while uwc.child.try_wait().unwrap().is_none() {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(apps);
    let mut uwc = Uwc::start_with_state("row2", Some(cfg), &state);
    let mut apps = Apps(vec![]);
    for t in ["C", "D", "B", "A"] {
        apps.open(&mut uwc, t);
    }
    apps.wait_rect(&mut uwc, "D", (505, 10, 337, 580));
    apps.wait_rect(&mut uwc, "B", (852, 10, 485, 580));
    apps.wait_rect(&mut uwc, "C", (1347, 10, 485, 580));

    // Closing the last one: the view does not stay on nothing.
    let c = win(&uwc.state(), "C")["id"].as_u64().unwrap();
    uwc.ok(&format!("focus {c}"));
    uwc.wait("the end of the row", |s| s["monitors"][0]["viewport"]["x"] == 842.0);
    drop(apps.0.remove(0));
    let s = uwc.wait("C to close", |s| s["windows"].as_array().unwrap().iter().all(|w| w["title"] != "C"));
    assert_eq!(win(&s, "B")["focused"], true, "its neighbour, though A was used last");
    assert!(uwc.view_x() <= 842.0);
    let a = win(&s, "A")["id"].as_u64().unwrap();
    uwc.ok(&format!("focus {a}"));
    uwc.wait("the start of the row", |s| s["monitors"][0]["viewport"]["x"] == 0.0);
    let b = win(&s, "B")["id"].as_u64().unwrap();
    uwc.ok(&format!("focus {b}"));
    uwc.wait("B whole", |s| s["monitors"][0]["viewport"]["x"] == 347.0);
    drop(apps);
    drop(uwc);
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn a_window_or_a_bar_can_be_picked_with_a_click() {
    use wl_pointer::ButtonState::{Pressed, Released};
    let mut uwc = Uwc::start("pick", Some("options { open-ms 0; move-ms 0; view-ms 0; hot-zone-delay-ms 0 }"));
    let mut c = uwc.connect();
    let _a = c.window("say \"hi\"", 300, 200);
    let mut b = uwc.connect();
    let _bar = top_bar(&mut b, 40);
    let id = win(&uwc.state(), "say \"hi\"")["id"].clone();
    uwc.ok(&format!("move {id} 100 100"));
    uwc.ok("home");
    let mut p = Pointer::new(&uwc);
    // Someone else asks; the answer comes with the click, and the click is nobody else's.
    let path = uwc.dir.join(format!("uwc-{}.sock", uwc.display));
    let mut ask = UnixStream::connect(path).unwrap();
    ask.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut answers = BufReader::new(ask.try_clone().unwrap());
    let mut pick = |uwc: &mut Uwc| {
        ask.write_all(b"pick-window\n").unwrap();
        uwc.wait("a cross", |s| s["cursor"]["shape"] == "crosshair");
    };
    let mut answer = |uwc: &mut Uwc| -> Value {
        uwc.wait("the usual pointer", |s| s["cursor"]["shape"] != "crosshair");
        let mut l = String::new();
        answers.read_line(&mut l).unwrap();
        serde_json::from_str(&l).unwrap()
    };
    let mut click = |uwc: &mut Uwc, x: f64, y: f64, button: u32| {
        p.to(uwc, x, y);
        p.press(uwc, button, Pressed);
        p.press(uwc, button, Released);
    };
    pick(&mut uwc);
    click(&mut uwc, 200.0, 150.0, 0x110);
    let got = answer(&mut uwc);
    assert_eq!((got["window"]["id"].clone(), got["layer"].clone()), (id, Value::Null));
    let matches = got["match"].as_str().unwrap().to_string();
    uwc.ok(&format!("rule {{ match {matches}; opacity 0.25 }}"));
    let id = got["window"]["id"].clone();
    assert_eq!(uwc.cmd(&format!("get-window {id}"))["options"]["opacity"], 0.25, "{matches} matches it");
    pick(&mut uwc);
    click(&mut uwc, 500.0, 20.0, 0x110);
    let got = answer(&mut uwc);
    assert_eq!((got["window"].clone(), got["layer"]["namespace"].clone()), (Value::Null, "bar".into()));
    assert_eq!(got["match"], "namespace=\"bar\" layer=\"top\"");
    pick(&mut uwc);
    click(&mut uwc, 800.0, 500.0, 0x110);
    let got = answer(&mut uwc);
    assert_eq!((got["event"].clone(), got["match"].clone()), ("picked".into(), Value::Null), "nothing there");
    // Another button, or Escape: never mind.
    pick(&mut uwc);
    click(&mut uwc, 200.0, 150.0, 0x111);
    assert_eq!(answer(&mut uwc)["error"], "nothing was picked");
    pick(&mut uwc);
    uwc.tap(K_ESC);
    assert_eq!(answer(&mut uwc)["error"], "nothing was picked");
    // Whoever asked is gone: so is the cross.
    pick(&mut uwc);
    ask.shutdown(std::net::Shutdown::Both).unwrap();
    uwc.wait("the usual pointer", |s| s["cursor"]["shape"] != "crosshair");
}

#[test]
fn a_widget_lies_under_the_windows_and_never_has_the_keyboard() {
    use wl_pointer::ButtonState::{Pressed, Released};
    let config = "options { open-ms 0; move-ms 0; view-ms 0; hot-zone-delay-ms 0 }\n\
                  rule { match title=\"Clock\"; open { widget; position 100 100 } }\n\
                  rule { match widget=true; opacity 0.5 }";
    let mut uwc = Uwc::start("widget", Some(config));
    let mut c = uwc.connect();
    let _a = c.window("A", 300, 200);
    let _clock = c.window("Clock", 400, 300);
    let id = |s: &Value, t: &str| win(s, t)["id"].as_u64().unwrap();
    let s = uwc.state();
    let (a, clock) = (id(&s, "A"), id(&s, "Clock"));
    let focused = |uwc: &mut Uwc| -> Vec<u64> {
        let s = uwc.state();
        let all = s["windows"].as_array().unwrap().iter();
        all.filter(|w| w["focused"] == true).map(|w| w["id"].as_u64().unwrap()).collect()
    };
    assert_eq!((win(&s, "Clock")["widget"].clone(), win(&s, "A")["widget"].clone()), (true.into(), false.into()));
    assert_eq!(focused(&mut uwc), [a], "opening does not bring it the keyboard");
    assert_eq!(uwc.cmd(&format!("get-window {clock}"))["options"]["opacity"], 0.5, "a rule sees it");
    uwc.ok(&format!("move {a} 300 200"));
    uwc.ok("home");
    // Neither does the pointer, a click, or the keys; and it stays under the other one.
    let mut p = Pointer::new(&uwc);
    p.to(&mut uwc, 900.0, 550.0);
    p.to(&mut uwc, 150.0, 150.0);
    assert_eq!(uwc.state()["cursor"]["under"], format!("window:{clock}"), "the mouse works on it");
    p.press(&mut uwc, 0x110, Pressed);
    p.press(&mut uwc, 0x110, Released);
    assert_eq!(focused(&mut uwc), [a]);
    p.to(&mut uwc, 400.0, 300.0);
    assert_eq!(uwc.state()["cursor"]["under"], format!("window:{a}"));
    for action in ["focus-next-window", "focus-direction left", "switch-windows"] {
        uwc.ok(&format!("action {action}"));
        assert_eq!(focused(&mut uwc), [a], "{action}");
    }
    assert_eq!(uwc.cmd("jump Clock")["error"], "no window matches `Clock`");
    // No slot in a layout, and no window to go to when the last one is gone.
    uwc.ok("tile columns");
    assert_eq!(rect4(&uwc.state(), "Clock"), (100, 100, 400, 300));
    uwc.ok("tile off");
    uwc.ok(&format!("send {a} 2"));
    assert_eq!(focused(&mut uwc), [0u64; 0]);
    assert_eq!(uwc.state()["monitors"][0]["tags"][0]["occupied"], false);
}

#[test]
fn a_window_kept_above_stays_there_with_its_dialogs() {
    let config = "options { open-ms 0; move-ms 0; view-ms 0 }\nbinds { W { toggle-above; } }\n\
                  rule { match title=\"Note\"; open { above; position 100 100 } }\n\
                  rule { match above=true; opacity 0.5 }";
    let mut uwc = Uwc::start("above", Some(config));
    let mut c = uwc.connect();
    let note = c.window("Note", 300, 200);
    let _big = c.window("Big", 800, 500);
    let s = uwc.state();
    assert_eq!((win(&s, "Note")["above"].clone(), win(&s, "Big")["above"].clone()), (true.into(), false.into()));
    let id = |s: &Value, t: &str| win(s, t)["id"].as_u64().unwrap();
    let (note_id, big_id) = (id(&s, "Note"), id(&s, "Big"));
    assert_eq!(uwc.cmd(&format!("get-window {note_id}"))["options"]["opacity"], 0.5, "a rule sees it");
    // The one in use is under it: the pointer (which the keyboard follows, without raising) finds the note.
    uwc.ok(&format!("move {big_id} 0 0"));
    uwc.ok(&format!("focus {big_id}"));
    let mut p = Pointer::new(&uwc);
    let mut over = |uwc: &mut Uwc, x: f64, y: f64| {
        uwc.ok("home");
        p.to(uwc, 900.0, 550.0);
        p.to(uwc, x, y);
        uwc.state()["windows"].as_array().unwrap().iter().find(|w| w["focused"] == true).unwrap()["title"].clone()
    };
    assert_eq!((over(&mut uwc, 200.0, 150.0), over(&mut uwc, 600.0, 400.0)), ("Note".into(), "Big".into()));
    // So does a dialog of it, over the note itself.
    let _ask = c.window_with_parent("Ask", 200, 100, Some(&note));
    let ask_id = id(&uwc.state(), "Ask");
    uwc.ok(&format!("move {ask_id} 150 120"));
    uwc.ok(&format!("focus {big_id}"));
    assert_eq!((over(&mut uwc, 200.0, 150.0), over(&mut uwc, 110.0, 110.0)), ("Ask".into(), "Note".into()));
    // Off again with the key: then the one used last is on top.
    uwc.ok(&format!("focus {note_id}"));
    uwc.tap(K_W);
    assert_eq!(win(&uwc.state(), "Note")["above"], false);
    uwc.ok(&format!("focus {big_id}"));
    assert_eq!(over(&mut uwc, 200.0, 150.0), "Big");
}

#[test]
fn a_tag_has_a_name_and_a_layout_it_starts_with() {
    let head = "options { tile-gap 10; tile-inner-gap 10; tile-ratio 0.5; view-ms 0; move-ms 0 }\n";
    let config = format!("{head}tag 1 {{ layout \"columns\" }}\ntag 3 {{ name \"web\"; layout \"row\" }}");
    let mut uwc = Uwc::start("tagname", Some(&config));
    let mut bar = uwc.connect();
    let _m = bar.bind_workspaces();
    assert_eq!(bar.app.ws_info[&bar.ws("web").0.id()].id, "uwc-tag-3");
    let s = uwc.state();
    let tags = &s["monitors"][0]["tags"];
    assert_eq!((tags[2]["name"].clone(), tags[0]["name"].clone()), ("web".into(), Value::Null));
    assert!(tags[0]["tiling"].is_null(), "nothing to lay out yet");
    let mut apps = Apps(vec![]);
    apps.open(&mut uwc, "A");
    apps.open(&mut uwc, "B");
    apps.wait_rect(&mut uwc, "A", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 580));

    // A bar takes its room from the tiles, and gives it back.
    let mut b = uwc.connect();
    let strip = top_bar(&mut b, 40);
    apps.wait_rect(&mut uwc, "A", (10, 50, 485, 540));
    drop(strip);
    drop(b);
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 580));

    // Turned off by hand it stays off, whatever opens.
    uwc.ok("tile off");
    apps.open(&mut uwc, "C");
    assert!(uwc.state()["monitors"][0]["tags"][0]["tiling"].is_null());
    uwc.ok("view 3");
    apps.open(&mut uwc, "D");
    apps.wait_rect(&mut uwc, "D", (10, 10, 485, 580));

    // A changed config: a layout that is new there starts, the rest is left alone, bars hear the name.
    let path = uwc.dir.join("config.kdl");
    std::fs::write(
        &path,
        format!("{head}tag 1 {{ layout \"columns\" }}\ntag 3 {{ name \"www\"; layout \"dwindle\" }}"),
    )
    .unwrap();
    uwc.ok("reload");
    let s = uwc.state();
    let tags = &s["monitors"][0]["tags"];
    assert_eq!((tags[2]["name"].clone(), tags[2]["tiling"]["layout"].clone()), ("www".into(), "dwindle".into()));
    assert!(tags[0]["tiling"].is_null());
    std::thread::sleep(Duration::from_millis(50));
    bar.sync();
    assert_eq!(bar.app.ws_info[&bar.ws("www").0.id()].id, "uwc-tag-3");
}

#[test]
fn a_script_can_do_what_a_key_bind_does() {
    let cfg = "options { open-ms 0; move-ms 0; view-ms 0 }\nmode \"resize\" { Escape { leave-mode; } }";
    let mut uwc = Uwc::start("action", Some(cfg));
    let mut c = uwc.connect();
    let (_a, _b) = (c.window("A", 200, 100), c.window("B", 200, 100));
    let id = |s: &Value, t: &str| win(s, t)["id"].as_u64().unwrap();
    let s = uwc.state();
    uwc.ok(&format!("move {} 100 100", id(&s, "A")));
    uwc.ok(&format!("move {} 400 100", id(&s, "B")));
    uwc.ok(&format!("focus {}", id(&s, "B")));
    // As in the config, or as a shell leaves it: without the quotes.
    uwc.ok("action focus-direction \"left\"");
    assert_eq!(win(&uwc.state(), "A")["focused"], true);
    uwc.ok("action focus-direction right");
    assert_eq!(win(&uwc.state(), "B")["focused"], true);
    uwc.ok("action send-to-tag 3");
    assert_eq!(win(&uwc.state(), "B")["tags"], 4);
    uwc.ok("action enter-mode resize");
    assert_eq!(uwc.state()["key_mode"], "resize");
    // Nothing that starts a program: the config is for that.
    for bad in [
        "spawn \"true\"",
        "spawn-sh \"true\"",
        "toggle-app foot foot",
        "drag-move",
        "enter-mode nope",
        "frobnicate",
        "",
        "quit; quit",
        "view-tag 2 { quit; }",
    ] {
        assert!(uwc.cmd(&format!("action {bad}"))["error"].is_string(), "{bad}");
    }
}

#[test]
fn in_monocle_every_window_has_the_whole_area() {
    let cfg = "options { tile-gap 10; view-ms 0; move-ms 0 }\n\
               binds { H { focus-direction \"left\"; }\n L { focus-direction \"right\"; } }\ninclude \"not-there.kdl\" optional=true";
    let mut uwc = Uwc::start("monocle", Some(cfg));
    assert_eq!(uwc.state()["config_error"], Value::Null);
    let mut apps = Apps(vec![]);
    uwc.ok("tile monocle");
    for t in ["A", "B", "C"] {
        apps.open(&mut uwc, t);
    }
    for t in ["A", "B", "C"] {
        apps.wait_rect(&mut uwc, t, (10, 10, 980, 580));
    }
    let focused = |uwc: &mut Uwc| {
        let s = uwc.state();
        s["windows"].as_array().unwrap().iter().find(|w| w["focused"] == true).unwrap()["title"].clone()
    };
    let mut seen = vec![focused(&mut uwc)];
    for key in [K_L, K_H, K_H, K_H, K_L] {
        uwc.tap(key);
        seen.push(focused(&mut uwc));
    }
    assert_eq!(seen, ["C", "C", "B", "A", "A", "B"]);
}

#[test]
fn a_tags_tiling_layout_comes_back_after_a_restart() {
    let state = std::env::temp_dir().join(format!("uwc-test-{}-tiling-state", std::process::id()));
    {
        let mut uwc = Uwc::start_with_state("tile-session1", None, &state);
        uwc.ok("set tile-gap 10");
        uwc.ok("set tile-inner-gap 10");
        uwc.ok("tile dwindle");
        uwc.ok("tile ratio 0.6");
        uwc.ok("session save");
        uwc.ok("quit");
        let start = Instant::now();
        while uwc.child.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let mut uwc = Uwc::start_with_state("tile-session2", None, &state);
    let s = uwc.state();
    let t = &s["monitors"][0]["tags"][0]["tiling"];
    assert_eq!((t["layout"].clone(), t["ratio"].clone()), ("dwindle".into(), 0.6.into()), "layout and split");
    assert_eq!(
        (t["x"].clone(), t["y"].clone(), t["width"].clone(), t["height"].clone()),
        (0.into(), 0.into(), 1000.into(), 600.into()),
        "and the area it works in"
    );
    assert!(s["monitors"][0]["tags"][1]["tiling"].is_null(), "untiled tags stay untiled");
    // Windows tile into it as they open: the first fills the area, the second takes the 0.4 side.
    uwc.ok("set tile-gap 10");
    uwc.ok("set tile-inner-gap 10");
    let mut apps = Apps(vec![]);
    apps.open(&mut uwc, "A");
    apps.open(&mut uwc, "B");
    let s = uwc.state();
    assert!(s["windows"].as_array().unwrap().iter().all(|w| w["floating"] == false));
    assert_eq!(rect4(&s, "A").0, 10, "tiled into the restored layout");
    drop(apps);
    drop(uwc);
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn taskbars_list_and_control_windows() {
    const ACTIVATED: u32 = 2;
    const MINIMIZED: u32 = 1;
    const MAXIMIZED: u32 = 0;
    const FULLSCREEN: u32 = 3;
    let mut uwc = Uwc::start("foreign-toplevel", None);
    let mut c = uwc.connect();
    let wa = c.window("A", 300, 200);
    let _wb = c.window("B", 300, 200);
    let s = uwc.wait("two", |s| s["windows"].as_array().unwrap().len() == 2);
    let (a, b) = (win(&s, "A")["id"].as_u64().unwrap(), win(&s, "B")["id"].as_u64().unwrap());
    let qh = c.queue.handle();
    let seat: wayland_client::protocol::wl_seat::WlSeat = c.globals.bind(&qh, 1..=7, ()).unwrap();
    let _o: wl_output::WlOutput = c.globals.bind(&qh, 1..=4, ()).unwrap();
    let _m: tl_manager::ZwlrForeignToplevelManagerV1 = c.globals.bind(&qh, 1..=3, ()).unwrap();
    c.sync();

    // The list, at once on bind.
    assert_eq!(c.app.tl.len(), 2);
    let (ha, ia) = c.tl("A");
    let (hb, ib) = c.tl("B");
    assert_eq!((ia.app_id.as_str(), ia.outputs, ia.done >= 1), ("uwc.test", 1, true));
    assert!(ib.states.contains(&ACTIVATED) && !ia.states.contains(&ACTIVATED), "B has focus");

    // A taskbar click.
    ha.activate(&seat);
    c.sync();
    let s = uwc.state();
    assert_eq!(s["keyboard_focus"]["window"], a);
    c.sync();
    assert!(c.tl("A").1.states.contains(&ACTIVATED) && !c.tl("B").1.states.contains(&ACTIVATED), "the bar is told");

    ha.set_minimized();
    c.sync();
    assert_eq!(win(&uwc.state(), "A")["minimized"], true);
    c.sync();
    assert!(c.tl("A").1.states.contains(&MINIMIZED));
    ha.activate(&seat);
    c.sync();
    assert_eq!(win(&uwc.state(), "A")["minimized"], false, "activating a minimized window restores it");
    uwc.ok("view 4");
    ha.activate(&seat);
    c.sync();
    let s = uwc.state();
    assert_eq!((&s["monitors"][0]["tags"][0]["active"], &win(&s, "A")["focused"]), (&true.into(), &true.into()));

    hb.set_maximized();
    c.sync();
    assert_eq!(win(&uwc.state(), "B")["maximized"], true);
    c.sync();
    assert!(c.tl("B").1.states.contains(&MAXIMIZED));
    hb.unset_maximized();

    hb.set_fullscreen(None);
    c.sync();
    assert_eq!(win(&uwc.state(), "B")["fullscreen"], true);
    c.sync();
    assert!(c.tl("B").1.states.contains(&FULLSCREEN));

    // Close asks the app; when its window goes, the handle is closed.
    hb.close();
    c.sync();
    c.dispatch_pending();
    assert_eq!(c.app.closed.len(), 1);
    wa.toplevel.destroy();
    wa.xdg.destroy();
    wa.surface.destroy();
    c.sync();
    uwc.wait("A gone", |s| s["windows"].as_array().unwrap().len() == 1);
    c.sync();
    assert!(c.tl("A").1.closed);

    // A window opened later shows up.
    let _wc = c.window("C", 100, 100);
    uwc.wait("C", |s| s["windows"].as_array().unwrap().len() == 2);
    c.sync();
    assert_eq!(c.tl("C").1.title, "C");
    let _ = b;
}

#[test]
fn window_previews_offer_the_window_and_fail_cleanly_without_a_renderer() {
    let mut uwc = Uwc::start("export", None);
    let mut c = uwc.connect();
    let _a = c.window("A", 300, 200);
    let s = uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let a = win(&s, "A")["id"].as_u64().unwrap() as u32;
    let qh = c.queue.handle();
    let m: export_manager::HyprlandToplevelExportManagerV1 = c.globals.bind(&qh, 1..=2, ()).unwrap();

    let frame = m.capture_toplevel(0, a, &qh, ());
    c.sync();
    // ARGB8888 (0) at the window's size, stride 4 per pixel, then buffer_done (v2).
    assert_eq!(c.app.export_buffer, Some((0, 300, 200, 1200)));
    assert!(c.app.export_done);
    let buf = c.buffer("cap", 300, 200);
    frame.copy(&buf, 1);
    c.sync();
    assert!(c.app.export_failed && !c.app.export_ready, "headless has no renderer: failed, not a hang");

    c.app.export_failed = false;
    let _f2 = m.capture_toplevel(0, 9999, &qh, ());
    c.sync();
    assert!(c.app.export_failed, "an unknown window fails at once");
}

#[test]
fn screencopy_offers_the_output_and_fails_cleanly_without_a_renderer() {
    let uwc = Uwc::start("screencopy", None);
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let out: wl_output::WlOutput = c.globals.bind(&qh, 1..=4, ()).unwrap();
    let m: sc_manager::ZwlrScreencopyManagerV1 = c.globals.bind(&qh, 1..=3, ()).unwrap();
    let frame = m.capture_output(0, &out, &qh, ());
    c.sync();
    assert_eq!(c.app.export_buffer, Some((0, 1000, 600, 4000)), "the whole output, ARGB8888");
    assert!(c.app.export_done, "buffer_done (v3)");
    let buf = c.buffer("sc", 1000, 600);
    frame.copy(&buf);
    c.sync();
    assert!(c.app.export_failed && !c.app.export_ready, "headless: failed, not a hang");

    // A region, in logical px.
    c.app.export_buffer = None;
    let _f = m.capture_output_region(0, &out, 10, 20, 300, 200, &qh, ());
    c.sync();
    assert_eq!(c.app.export_buffer, Some((0, 300, 200, 1200)));
    drop(uwc);
}

#[test]
fn activation_focuses_a_window_and_flags_an_unseen_one_urgent() {
    let mut uwc = Uwc::start("activate", None);
    let mut a = uwc.connect();
    let wa = a.window("A", 300, 200);
    let mut b = uwc.connect();
    let wb = b.window("B", 200, 100);
    let s = uwc.wait("two windows", |s| s["windows"].as_array().unwrap().len() == 2);
    assert_eq!(win(&s, "B")["focused"], true, "the newest window takes focus");

    // B (a launcher) hands A a token; A activates itself with it and takes the focus.
    b.keyboard();
    let act_b = b.activation();
    let token = b.get_token_for(&act_b, Some(b.app.key_serial));
    let act_a = a.activation();
    act_a.activate(token, &wa.surface);
    a.sync();
    uwc.wait("A focused by the activation", |s| win(s, "A")["focused"] == true);

    // A window on an unseen tag cannot be focused: the request flags it urgent instead, and
    // focusing it (which reveals it) answers the request.
    uwc.ok("set tag-ms 0");
    uwc.ok("view 2");
    let wc = a.window("C", 100, 100);
    uwc.ok("view 1");
    let s = uwc.state();
    assert_eq!(win(&s, "C")["urgent"], false);
    let token = b.get_token_for(&act_b, Some(b.app.key_serial));
    act_a.activate(token, &wc.surface);
    a.sync();
    let s = uwc.wait("C flagged urgent", |s| win(s, "C")["urgent"] == true);
    let ic = win(&s, "C")["id"].as_u64().unwrap();
    uwc.ok(&format!("focus {ic}"));
    let s = uwc.wait("C revealed and focused", |s| win(s, "C")["focused"] == true);
    assert_eq!(win(&s, "C")["urgent"], false, "focus answers the request");

    // B asks for the keyboard without anyone having touched it: with no event to show for it, or with one from
    // before another window was used. It is marked, and nothing moves.
    uwc.ok("view 1");
    let ia = win(&uwc.state(), "A")["id"].clone();
    let ib = win(&uwc.state(), "B")["id"].clone();
    uwc.ok(&format!("focus {ib}"));
    b.sync();
    let old = b.app.key_serial;
    for serial in [None, Some(old)] {
        uwc.ok(&format!("focus {ia}"));
        let token = b.get_token_for(&act_b, serial);
        act_b.activate(token, &wb.surface);
        b.sync();
        let s = uwc.state();
        assert_eq!((&win(&s, "A")["focused"], &win(&s, "B")["urgent"]), (&true.into(), &true.into()), "{serial:?}");
        uwc.ok(&format!("not-urgent {ib}"));
        assert_eq!(win(&uwc.state(), "B")["urgent"], false);
    }
    uwc.ok("set focus-on-activation \"always\"");
    let token = b.get_token(&act_b);
    act_b.activate(token, &wb.surface);
    b.sync();
    assert_eq!(win(&uwc.state(), "B")["focused"], true);
}

#[test]
fn idle_notifications_fire_unless_inhibited() {
    let mut uwc = Uwc::start("idle", None);
    let mut c = uwc.connect();
    let w = c.window("A", 200, 100);
    uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let seat = c.bind_seat();
    let notifier = c.idle_notifier();

    // No input happens, so a notification fires once its timeout passes.
    let _n1 = c.idle_notification(&notifier, &seat, 150, 1);
    std::thread::sleep(Duration::from_millis(600));
    c.sync();
    assert_eq!(c.app.idle_fired, vec![1], "the idle notification fired");

    // While an inhibitor lives (a video player), nothing fires...
    let manager = c.idle_inhibit_manager();
    let qh = c.queue.handle();
    let inhibitor = manager.create_inhibitor(&w.surface, &qh, ());
    c.sync();
    let _n2 = c.idle_notification(&notifier, &seat, 150, 2);
    std::thread::sleep(Duration::from_millis(600));
    c.sync();
    assert!(!c.app.idle_fired.contains(&2), "an inhibitor pauses the notifications");

    // ...unless nobody sees it: on another tag it does not count, and it does again back here.
    let inhibited = |uwc: &mut Uwc, on: bool| uwc.wait("idle_inhibited", |s| s["idle_inhibited"] == on);
    inhibited(&mut uwc, true);
    uwc.ok("view 2");
    inhibited(&mut uwc, false);
    uwc.ok("view 1");
    inhibited(&mut uwc, true);
    uwc.ok("set view-ms 0");
    uwc.ok("pan 5000 0");
    inhibited(&mut uwc, false);
    uwc.ok("pan -5000 0");
    inhibited(&mut uwc, true);

    // ...and when it goes, they fire again.
    inhibitor.destroy();
    c.sync();
    std::thread::sleep(Duration::from_millis(600));
    c.sync();
    assert!(c.app.idle_fired.contains(&2), "the notification fires once the inhibitor is gone");

    // A rule can ask for it too, for a game played with a gamepad.
    uwc.ok(r#"rule { match title="A" focused=true; inhibit-idle true }"#);
    inhibited(&mut uwc, true);
    uwc.ok("view 2");
    inhibited(&mut uwc, false);
    // A surface that is no window at all counts too: small programs exist just for this.
    let bare = c.app.compositor.create_surface(&qh, ());
    let _small = manager.create_inhibitor(&bare, &qh, ());
    c.sync();
    inhibited(&mut uwc, true);
}

#[test]
fn popup_grabs_are_taken_and_end_cleanly() {
    let mut uwc = Uwc::start("grab", None);
    let mut c = uwc.connect();
    let w = c.window("A", 300, 200);
    uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let seat = c.bind_seat();

    // A grabbed popup (a menu): the grab is taken without a protocol error.
    let popup = c.popup(&w, &seat, true);
    assert!(!c.app.popup_done);
    // The window can still be driven over IPC while the grab is held.
    assert_eq!(uwc.state()["windows"].as_array().unwrap().len(), 1);

    // The client dismissing its own popup ends the grab (popup_done, no error).
    popup.destroy();
    w.surface.commit();
    c.sync();
    uwc.ok("close 1");
    c.sync();
    assert_eq!(c.app.closed.len(), 1, "client is asked to close");
    w.toplevel.destroy();
    w.xdg.destroy();
    w.surface.destroy();
    c.sync();
    let s = uwc.wait("the window gone", |s| s["windows"].as_array().unwrap().is_empty());
    assert_eq!(s["monitors"][0]["animating"], false);
}

#[test]
fn multiple_monitors_share_the_canvas() {
    let mut uwc = Uwc::start_screens("multi", "1000x600,1000x600");
    let mut c = uwc.connect();
    let _a = c.window("A", 300, 200);
    let s = uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());

    // Two outputs tiled left to right; the pointer's monitor is the focused one.
    let ms = s["monitors"].as_array().unwrap();
    assert_eq!(ms.len(), 2);
    assert_eq!((num(&ms[0]["width"]), num(&ms[1]["x"])), (1000.0, 1000.0));
    assert_eq!(ms[0]["focused"], true);
    assert_eq!(ms[1]["focused"], false);

    // A pan moves only the pointer's monitor's view; the window follows the monitor that
    // shows it.
    uwc.ok("pan 700 0");
    let s = uwc.wait("monitor 1 panned", |s| s["monitors"][0]["viewport"]["x"] == 700.0);
    assert_eq!(s["monitors"][1]["viewport"]["x"], 0.0, "the other monitor keeps its view");
    uwc.wait("the pan to settle", |s| s["monitors"][0]["view_moving"] == false);
    assert_eq!(win(&uwc.state(), "A")["monitor"], "HEADLESS-2");
}

#[test]
fn a_session_lock_covers_the_screen_and_unlocks() {
    let mut uwc = Uwc::start("lock", None);
    let mut c = uwc.connect();
    let _w = c.window("A", 300, 200);
    let s = uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let id = win(&s, "A")["id"].clone();

    // A lock screen client: the lock is confirmed once it covers the output, and it takes
    // the keyboard (no window has focus while the session is locked).
    let output = c.bind_output();
    let lock = c.lock(&output);
    c.wait_lock("locked");
    assert_eq!(uwc.cmd("action quit")["error"], "the screen is locked");
    assert_eq!(uwc.state()["keyboard_focus"]["window"], serde_json::Value::Null);

    // Unlocking ends the lock: the window has the keyboard again.
    lock.unlock_and_destroy();
    c.sync();
    let s = uwc.wait("unlocked", |s| s["keyboard_focus"]["window"] == id);
    assert_eq!(s["keyboard_focus"]["window"], id);
}

#[test]
fn nothing_gets_past_the_lock_screen() {
    use wl_pointer::ButtonState::{Pressed, Released};
    let mut uwc = Uwc::start("lock-input", Some("options { open-ms 0; move-ms 0; view-ms 0; snap-distance 0 }"));
    let (mut c, mut l) = (uwc.connect(), uwc.connect());
    let seat = c.bind_seat();
    let w = c.window("A", 300, 200);
    let id = win(&uwc.state(), "A")["id"].clone();
    uwc.ok(&format!("move {id} 100 100"));
    uwc.ok("home");
    for x in [&mut c, &mut l] {
        x.mouse();
        x.keyboard();
    }
    let output = l.bind_output();
    let mut p = Pointer::new(&uwc);
    p.to(&mut uwc, 200.0, 200.0);
    let presses = |log: Vec<String>| log.iter().filter(|e| e.starts_with("press")).count();
    let lock = |l: &mut Client| {
        l.app.lock_events.clear();
        let lock = l.lock(&output);
        l.wait_lock("locked");
        lock
    };

    // The mouse has not moved since the screen was locked: a click is the lock screen's all the same.
    let held = lock(&mut l);
    c.mouse_log();
    p.press(&mut uwc, 0x110, Pressed);
    p.press(&mut uwc, 0x110, Released);
    assert_eq!((presses(c.mouse_log()), presses(l.mouse_log())), (0, 1));
    held.unlock_and_destroy();
    l.sync();
    p.press(&mut uwc, 0x110, Pressed);
    p.press(&mut uwc, 0x110, Released);
    assert_eq!((presses(c.mouse_log()), presses(l.mouse_log())), (1, 0), "the window's again");

    // An open menu holds the keyboard: it closes, and the lock screen gets the keys.
    let menu = c.popup(&w, &seat, true);
    let held = lock(&mut l);
    c.sync();
    assert!(c.app.popup_done, "the menu closes");
    menu.destroy();
    c.key_log();
    l.key_log();
    uwc.tap(K_A);
    assert_eq!((c.key_log(), l.key_log()), (vec![], vec!["down 30".to_string(), "up 30".to_string()]));
    // Nor does one that opens now get them.
    c.app.popup_done = false;
    let menu = c.popup(&w, &seat, true);
    assert!(c.app.popup_done);
    uwc.tap(K_A);
    assert_eq!((c.key_log(), l.key_log()), (vec![], vec!["down 30".to_string(), "up 30".to_string()]));
    menu.destroy();
    held.unlock_and_destroy();
    l.sync();

    // A window that is being moved stays where it is then.
    uwc.ok("key down 125");
    p.press(&mut uwc, 0x110, Pressed);
    p.to(&mut uwc, 250.0, 200.0);
    let held = lock(&mut l);
    p.to(&mut uwc, 400.0, 400.0);
    p.press(&mut uwc, 0x110, Released);
    uwc.ok("key up 125");
    held.unlock_and_destroy();
    l.sync();
    p.to(&mut uwc, 200.0, 200.0);
    assert_eq!(rect4(&uwc.state(), "A"), (150, 100, 300, 200));

    // A drag-and-drop does not drop what it carries.
    let qh = c.queue.handle();
    let manager: wl_data_device_manager::WlDataDeviceManager = c.globals.bind(&qh, 3..=3, ()).unwrap();
    let device = manager.get_data_device(&seat, &qh, ());
    let source = manager.create_data_source(&qh, ());
    source.offer("text/plain".into());
    source.set_actions(wl_data_device_manager::DndAction::Move);
    let _pointer = seat.get_pointer(&qh, ());
    c.sync();
    p.press(&mut uwc, 0x110, Pressed);
    c.sync();
    device.start_drag(Some(&source), &w.surface, None, c.app.button_serial);
    c.sync();
    p.to(&mut uwc, 210.0, 210.0);
    c.sync();
    assert_eq!(c.app.dnd, [format!("enter {}", w.surface.id())]);
    let held = lock(&mut l);
    c.sync();
    assert_eq!(c.app.dnd.last().map(String::as_str), Some("cancelled"), "{:?}", c.app.dnd);
    p.press(&mut uwc, 0x110, Released);
    held.unlock_and_destroy();
    l.sync();
    c.mouse_log();
    p.press(&mut uwc, 0x110, Pressed);
    p.press(&mut uwc, 0x110, Released);
    assert!(presses(c.mouse_log()) > 0, "and the pointer goes about as before");
}

#[test]
fn pointer_constraints_activate_over_the_window() {
    let mut uwc = Uwc::start("constraints", None);
    let mut c = uwc.connect();
    let w = c.window("A", 300, 200);
    uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let seat = c.bind_seat();
    let qh = c.queue.handle();
    let manager = c
        .globals
        .bind::<wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1::ZwpPointerConstraintsV1, _, _>(&qh, 1..=1, ())
        .expect("zwp_pointer_constraints_v1");

    let pointer = seat.get_pointer(&qh, ());
    use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1::Lifetime;

    // The pointer sits over the window, so a confinement activates right away.
    let confined = manager.confine_pointer(&w.surface, &pointer, None, Lifetime::Oneshot, &qh, ());
    c.wait_constraint("confined");
    confined.destroy();
    c.sync();

    // A lock takes over: the cursor is held still and the client reads the deltas.
    let _locked = manager.lock_pointer(&w.surface, &pointer, None, Lifetime::Oneshot, &qh, ());
    c.wait_constraint("locked");
}

#[test]
fn a_program_can_put_the_pointer_elsewhere_on_its_window() {
    let mut uwc = Uwc::start("pointerwarp", Some("options { open-ms 0; move-ms 0; view-ms 0; hot-zone-delay-ms 0 }"));
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let w = c.window("A", 300, 200);
    // The window without the shadow its program draws around it.
    w.xdg.set_window_geometry(10, 20, 280, 160);
    w.surface.commit();
    c.sync();
    let id = win(&uwc.state(), "A")["id"].clone();
    uwc.ok(&format!("move {id} 100 100"));
    uwc.ok("home");
    uwc.ok("zoom 0.5 0 0");
    let seat = c.bind_seat();
    let pointer = seat.get_pointer(&qh, ());
    let warp: wp_pointer_warp_v1::WpPointerWarpV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    c.sync();
    let mut other = uwc.connect();
    let mut p = Pointer::new(&uwc);
    p.to(&mut uwc, 100.0, 100.0);
    c.sync();
    let serial = c.app.pointer_serial;
    c.app.pointer.clear();
    // 50,60 on the surface is 40,40 on the window, which is at 50,50 on the screen at half its size.
    warp.warp_pointer(&w.surface, &pointer, 50.0, 60.0, serial);
    c.sync();
    assert_eq!(cursor(&uwc.state()), (70.0, 70.0));
    c.sync();
    assert_eq!(c.app.pointer, ["motion 50,60"], "and hears of it like of any other move");
    // Not with another serial, not off the surface, and not for a program that does not have the pointer.
    warp.warp_pointer(&w.surface, &pointer, 80.0, 80.0, serial + 1);
    warp.warp_pointer(&w.surface, &pointer, 300.0, 80.0, serial);
    c.sync();
    let (seat, oh) = (other.bind_seat(), other.queue.handle());
    let own = seat.get_pointer(&oh, ());
    let sneaky: wp_pointer_warp_v1::WpPointerWarpV1 = other.globals.bind(&oh, 1..=1, ()).unwrap();
    let o = other.window("B", 100, 100);
    let b = win(&uwc.state(), "B")["id"].clone();
    uwc.ok(&format!("move {b} 1000 800"));
    p.to(&mut uwc, 70.0, 70.0);
    sneaky.warp_pointer(&o.surface, &own, 10.0, 10.0, serial);
    other.sync();
    assert_eq!(cursor(&uwc.state()), (70.0, 70.0));

    // The other way a program does it: hold the pointer, say where it should be, let go.
    use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1 as constraints;
    let manager: constraints::ZwpPointerConstraintsV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let lock = manager.lock_pointer(&w.surface, &pointer, None, constraints::Lifetime::Oneshot, &qh, ());
    c.wait_constraint("locked");
    lock.set_cursor_position_hint(110.0, 120.0);
    w.surface.commit();
    lock.destroy();
    c.sync();
    assert_eq!(cursor(&uwc.state()), (100.0, 100.0));
}

#[test]
fn a_torn_off_tab_goes_along_with_the_drag() {
    use wl_pointer::ButtonState::{Pressed, Released};
    let mut uwc =
        Uwc::start("tabs", Some("options { open-ms 0; move-ms 0; view-ms 0; hot-zone-delay-ms 0; snap-distance 0 }"));
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let seat = c.bind_seat();
    let _pointer = seat.get_pointer(&qh, ());
    let manager: wl_data_device_manager::WlDataDeviceManager = c.globals.bind(&qh, 3..=3, ()).unwrap();
    let device = manager.get_data_device(&seat, &qh, ());
    let drags: xdg_toplevel_drag_manager_v1::XdgToplevelDragManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let tabs = c.window("Tabs", 300, 200);
    let dock = c.window("Dock", 300, 200);
    let id = |s: &Value, t: &str| win(s, t)["id"].as_u64().unwrap();
    let s = uwc.state();
    uwc.ok(&format!("move {} 50 50", id(&s, "Tabs")));
    uwc.ok(&format!("move {} 600 50", id(&s, "Dock")));
    uwc.ok("home");
    let mut p = Pointer::new(&uwc);
    let start = |uwc: &mut Uwc, p: &mut Pointer, c: &mut Client| {
        p.press(uwc, 0x110, Pressed);
        c.sync();
        let source = manager.create_data_source(&qh, ());
        source.offer("text/plain".into());
        source.set_actions(wl_data_device_manager::DndAction::Move);
        let drag = drags.get_xdg_toplevel_drag(&source, &qh, ());
        (source, drag)
    };

    // The tab leaves its window, and gets one of its own under the pointer.
    p.to(&mut uwc, 100.0, 60.0);
    let (source, drag) = start(&mut uwc, &mut p, &mut c);
    device.start_drag(Some(&source), &tabs.surface, None, c.app.button_serial);
    c.sync();
    p.to(&mut uwc, 200.0, 400.0);
    let torn = c.window_asking("Torn", 200, 150, |t| drag.attach(t, 20, 10));
    assert_eq!(rect4(&uwc.state(), "Torn"), (180, 390, 200, 150));
    p.to(&mut uwc, 500.0, 300.0);
    assert_eq!(rect4(&uwc.state(), "Torn"), (480, 290, 200, 150));
    c.sync();
    c.app.dnd.clear();
    // What is behind it is what it could be dropped on.
    p.to(&mut uwc, 700.0, 100.0);
    c.sync();
    assert_eq!(c.app.dnd, [format!("enter {}", dock.surface.id())]);
    p.to(&mut uwc, 400.0, 400.0);
    p.press(&mut uwc, 0x110, Released);
    c.sync();
    assert_eq!(c.app.dnd.last().map(String::as_str), Some("cancelled"), "let go over nothing: {:?}", c.app.dnd);
    let at = rect4(&uwc.state(), "Torn");
    assert_eq!(at, (380, 390, 200, 150), "its window stays there");
    p.by(&mut uwc, 30.0, 30.0);
    assert_eq!(rect4(&uwc.state(), "Torn"), at, "for good");
    let s = uwc.state();
    assert_eq!(win(&s, "Torn")["focused"], true, "and takes the pointer again");
    drag.destroy();
    source.destroy();

    // The only tab of a window: the window itself goes along. Its program takes it away over the other one.
    let (source, drag) = start(&mut uwc, &mut p, &mut c);
    drag.attach(&torn.toplevel, 0, 0);
    device.start_drag(Some(&source), &torn.surface, None, c.app.button_serial);
    c.sync();
    p.to(&mut uwc, 750.0, 100.0);
    let s = uwc.state();
    assert_eq!(rect4(&s, "Torn"), (700, 60, 200, 150), "held where it was taken: {}", win(&s, "Torn"));
    c.sync();
    assert_eq!(c.app.dnd.last(), Some(&format!("enter {}", dock.surface.id())));
    torn.surface.attach(None, 0, 0);
    torn.surface.commit();
    c.sync();
    p.by(&mut uwc, 10.0, 0.0);
    p.press(&mut uwc, 0x110, Released);
    c.sync();
    assert!(uwc.state()["windows"].as_array().unwrap().iter().all(|w| w["title"] != "Torn"));
    // Nothing is held any more: the pointer goes about as before.
    c.app.pointer.clear();
    p.by(&mut uwc, 10.0, 0.0);
    c.sync();
    assert!(c.app.pointer.last().is_some_and(|e| e.starts_with("motion")), "{:?}", c.app.pointer);
}

#[test]
fn text_input_follows_the_keyboard_focus() {
    let mut uwc = Uwc::start("textinput", None);
    let mut c = uwc.connect();
    let seat = c.bind_seat();
    let qh = c.queue.handle();
    let manager = c
        .globals
        .bind::<zwp_text_input_manager_v3::ZwpTextInputManagerV3, _, _>(&qh, 1..=1, ())
        .expect("zwp_text_input_manager_v3");

    // Like a toolkit: the text input exists before the window takes the keyboard, and the
    // compositor enters it when the focus arrives.
    let _ti = manager.get_text_input(&seat, &qh, ());
    let _w = c.window("A", 300, 200);
    uwc.wait("ti enter", |s| !s["windows"].as_array().unwrap().is_empty());
    c.sync();
    assert!(c.app.ti_enter, "text input entered the focused window");

    // Closing the window takes the keyboard, and the text input leaves with it.
    uwc.ok("close 1");
    c.wait_ti_leave();
    assert!(c.app.ti_leave, "text input left with the focus");
}

// ---- tiling --------------------------------------------------------------------------------------

/// A window's (x, y, width, height) over IPC.
fn rect4(s: &Value, title: &str) -> (i64, i64, i64, i64) {
    let w = win(s, title);
    let n = |k: &str| w[k].as_i64().unwrap();
    (n("x"), n("y"), n("width"), n("height"))
}

/// One client per window, so each follows its own configure.
struct Apps(Vec<(Client, Window, String)>);

impl Apps {
    fn open(&mut self, uwc: &mut Uwc, title: &str) {
        let mut c = uwc.connect();
        let w = c.window(title, 300, 200);
        let n = self.0.len() + 1;
        uwc.wait(title, |s| s["windows"].as_array().unwrap().len() == n);
        self.0.push((c, w, title.to_string()));
        self.follow();
    }

    /// Draw every window at the size it was last asked for, like a toolkit.
    fn follow(&mut self) {
        for (c, w, name) in &mut self.0 {
            c.follow_configure(name, w);
        }
    }

    /// Follow configures until `title` has `want`, since sizes arrive a round trip after the move.
    fn wait_rect(&mut self, uwc: &mut Uwc, title: &str, want: (i64, i64, i64, i64)) -> Value {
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

fn tiling_uwc(name: &str) -> Uwc {
    let mut uwc = Uwc::start(name, None);
    uwc.ok("set tile-gap 10");
    uwc.ok("set tile-inner-gap 10");
    uwc.ok("set tile-ratio 0.5");
    uwc
}

#[test]
fn tiling_lays_windows_out_and_keeps_them_there() {
    // The screen is 1000x600 at the origin: with gaps of 10 the master column is 485 wide, and the
    // stack beside it shares 580 px of height.
    let mut uwc = tiling_uwc("tiling");
    let mut apps = Apps(vec![]);
    for t in ["A", "B", "C"] {
        apps.open(&mut uwc, t);
    }
    let ids: Vec<u64> = ["A", "B", "C"].iter().map(|t| win(&uwc.state(), t)["id"].as_u64().unwrap()).collect();

    uwc.ok("tile master-stack");
    apps.wait_rect(&mut uwc, "A", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 285));
    let s = apps.wait_rect(&mut uwc, "C", (505, 305, 485, 285));
    let t = &s["monitors"][0]["tags"][0]["tiling"];
    assert_eq!(
        (t["layout"].clone(), t["ratio"].clone(), t["masters"].clone()),
        ("master-stack".into(), 0.5.into(), 1.into())
    );
    assert_eq!(
        (t["x"].clone(), t["y"].clone(), t["width"].clone(), t["height"].clone()),
        (0.into(), 0.into(), 1000.into(), 600.into())
    );
    assert!(s["monitors"][0]["tags"][1]["tiling"].is_null(), "only the tag in use is tiled");
    assert!(s["windows"].as_array().unwrap().iter().all(|w| w["floating"] == false));

    // Panning only moves the camera: the tiles stay where they are on the canvas.
    uwc.ok("pan 300 0");
    let s = uwc.state();
    assert_eq!(rect4(&s, "B"), (505, 10, 485, 285));
    assert_eq!(s["monitors"][0]["tags"][0]["tiling"]["x"], 0);
    uwc.ok("home");

    // A new window joins the layout: the stack now has three.
    apps.open(&mut uwc, "D");
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 187));
    apps.wait_rect(&mut uwc, "C", (505, 207, 485, 187));
    apps.wait_rect(&mut uwc, "D", (505, 404, 485, 186));
    assert_eq!(rect4(&uwc.state(), "A"), (10, 10, 485, 580));

    // Minimizing one closes the gap; restoring puts it back in.
    let id_d = win(&uwc.state(), "D")["id"].as_u64().unwrap();
    uwc.ok(&format!("minimize {id_d}"));
    apps.wait_rect(&mut uwc, "C", (505, 305, 485, 285));
    uwc.ok(&format!("restore {id_d}"));
    apps.wait_rect(&mut uwc, "D", (505, 404, 485, 186));

    // Moving a tile by hand takes it out of the layout, and the others close up around the gap.
    uwc.ok(&format!("move {} 300 250", ids[1]));
    let s = apps.wait_rect(&mut uwc, "C", (505, 10, 485, 285));
    assert_eq!(rect4(&s, "B").0, 300);
    assert_eq!((win(&s, "B")["floating"].clone(), win(&s, "C")["floating"].clone()), (true.into(), false.into()));
    apps.wait_rect(&mut uwc, "D", (505, 305, 485, 285));
    // Floated windows can be put back.
    uwc.ok(&format!("unfloat {}", ids[1]));
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 187));
    uwc.ok(&format!("float {}", ids[1]));
    apps.wait_rect(&mut uwc, "D", (505, 305, 485, 285));
    uwc.ok(&format!("unfloat {}", ids[1]));

    // Layout options re-place everything: two masters, and a wider master column.
    uwc.ok("tile masters 2");
    apps.wait_rect(&mut uwc, "B", (10, 305, 485, 285));
    uwc.ok("tile masters 1");
    uwc.ok("tile ratio 0.6");
    let s = apps.wait_rect(&mut uwc, "A", (10, 10, 582, 580));
    assert_eq!(s["monitors"][0]["tags"][0]["tiling"]["ratio"], 0.6);
    assert!(uwc.cmd("tile ratio 2").get("error").is_some());
    assert!(uwc.cmd("tile nonsense").get("error").is_some());
    assert!(uwc.cmd("float 9999").get("error").is_some());

    // Stepping through the layouts ends in off, which leaves the windows where they are.
    uwc.ok("tile ratio 0.5");
    let mut seen = vec![];
    for _ in 0..7 {
        uwc.ok("tile cycle");
        seen.push(uwc.state()["monitors"][0]["tags"][0]["tiling"]["layout"].clone());
    }
    let want: Vec<Value> = ["dwindle", "spiral", "columns", "row", "monocle", "", "master-stack"]
        .map(|l| if l.is_empty() { Value::Null } else { l.into() })
        .to_vec();
    assert_eq!(seen, want);
    uwc.ok("tile off");
    apps.follow();
    let s = uwc.state();
    assert!(s["monitors"][0]["tags"][0]["tiling"].is_null());
    assert!(s["windows"].as_array().unwrap().iter().all(|w| w["floating"] == true));
    let before = rect4(&s, "C");
    apps.open(&mut uwc, "E");
    assert_eq!(rect4(&uwc.state(), "C"), before, "nothing is tiled any more");
}

#[test]
fn keys_swap_promote_and_widen_tiles() {
    let mut uwc = tiling_uwc("tile-keys");
    let mut apps = Apps(vec![]);
    uwc.ok("tile master-stack");
    for t in ["A", "B", "C", "D"] {
        apps.open(&mut uwc, t);
    }
    // A at the left, B, C and D under each other at the right.
    apps.wait_rect(&mut uwc, "D", (505, 404, 485, 186));
    apps.wait_rect(&mut uwc, "A", (10, 10, 485, 580));
    // Up past C, and no further than there are windows on that side.
    uwc.ok("action move-window up");
    apps.wait_rect(&mut uwc, "C", (505, 404, 485, 186));
    uwc.ok("action move-window right");
    uwc.ok("action move-window left");
    apps.wait_rect(&mut uwc, "D", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "A", (505, 207, 485, 187));
    // To the front, with the others in their order after it; the one that is there already lets the next one be it.
    let s = uwc.state();
    uwc.ok(&format!("focus {}", win(&s, "C")["id"]));
    uwc.ok("home");
    uwc.ok("action tile-promote");
    apps.wait_rect(&mut uwc, "C", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "D", (505, 10, 485, 187));
    uwc.ok("action tile-promote");
    apps.wait_rect(&mut uwc, "C", (505, 10, 485, 187));
    let s = apps.wait_rect(&mut uwc, "D", (10, 10, 485, 580));
    assert_eq!(win(&s, "D")["focused"], true);
    // Wider: by 50 px (`move-step`), whichever side of the split it is on.
    uwc.ok("action resize-window right");
    apps.wait_rect(&mut uwc, "D", (10, 10, 535, 580));
    uwc.ok("action focus-direction right");
    uwc.ok("action resize-window right");
    uwc.ok("action resize-window right");
    apps.wait_rect(&mut uwc, "D", (10, 10, 435, 580));
    let s = uwc.state();
    assert!(s["windows"].as_array().unwrap().iter().all(|w| w["floating"] == false), "none left the layout");
    // From list to list, coming in at the front.
    let mut layouts = Vec::new();
    for _ in 0..4 {
        uwc.ok("action tile-cycle columns row off");
        layouts.push(uwc.state()["monitors"][0]["tags"][0]["tiling"]["layout"].clone());
    }
    assert_eq!(layouts, [Value::from("columns"), "row".into(), Value::Null, "columns".into()]);
    assert!(uwc.cmd("action tile-cycle columns nope")["error"].is_string());
}

#[test]
fn tile_once_arranges_and_leaves_the_windows_floating() {
    let mut uwc = tiling_uwc("tileonce");
    let mut apps = Apps(vec![]);
    for t in ["A", "B"] {
        apps.open(&mut uwc, t);
    }
    uwc.ok("tile once columns");
    apps.wait_rect(&mut uwc, "A", (10, 10, 485, 580));
    let s = apps.wait_rect(&mut uwc, "B", (505, 10, 485, 580));
    assert!(s["monitors"][0]["tags"][0]["tiling"].is_null(), "nothing stays on");
    assert!(s["windows"].as_array().unwrap().iter().all(|w| w["floating"] == true));
    // A third window is left alone, and moving one is just moving it.
    apps.open(&mut uwc, "C");
    assert_eq!(rect4(&uwc.state(), "A"), (10, 10, 485, 580));
    let ia = win(&uwc.state(), "A")["id"].as_u64().unwrap();
    uwc.ok(&format!("move {ia} 40 40"));
    assert_eq!(rect4(&uwc.state(), "B"), (505, 10, 485, 580));
}

#[test]
fn the_tile_area_is_what_the_view_shows_when_the_layout_is_turned_on() {
    let mut uwc = tiling_uwc("tilearea");
    let mut apps = Apps(vec![]);
    apps.open(&mut uwc, "A");
    uwc.ok("pan 500 100");
    uwc.ok("tile columns");
    let s = apps.wait_rect(&mut uwc, "A", (510, 110, 980, 580));
    assert_eq!(s["monitors"][0]["tags"][0]["tiling"]["x"], 500);
    // Zoomed out it covers more canvas; run `tile` again to re-anchor.
    uwc.ok("zoom 0.5");
    uwc.ok("tile columns");
    let s = uwc.state();
    let t = &s["monitors"][0]["tags"][0]["tiling"];
    assert_eq!((t["width"].clone(), t["height"].clone()), (2000.into(), 1200.into()));
}

#[test]
fn tiling_leaves_rule_floated_windows_and_dialogs_alone() {
    let cfg = "options {\n tile-gap 10\n tile-inner-gap 10\n tile-ratio 0.5\n}\nrule {\n match title=\"Float*\"\n open { float }\n}\n";
    let mut uwc = Uwc::start("tilefloat", Some(cfg));
    let mut apps = Apps(vec![]);
    apps.open(&mut uwc, "A");
    apps.open(&mut uwc, "Float1");
    uwc.ok("tile master-stack");
    let s = apps.wait_rect(&mut uwc, "A", (10, 10, 980, 580));
    assert_eq!(win(&s, "Float1")["floating"], true);
    assert_eq!(rect4(&s, "Float1").2, 300, "the floating window keeps its own size");

    // A dialog opens over its parent instead of taking a slot.
    let (c, parent, _) = &mut apps.0[0];
    let _dlg = c.window_with_parent("Dialog", 200, 100, Some(&*parent));
    let s = uwc.wait("dialog", |s| s["windows"].as_array().unwrap().len() == 3);
    assert_eq!(win(&s, "Dialog")["floating"], true);
    assert_eq!(rect4(&s, "A"), (10, 10, 980, 580));
}

fn tiling_pointer_config() -> &'static str {
    "options {\n tile-gap 10\n tile-inner-gap 10\n tile-ratio 0.5\n}\nbinds {\n MouseLeft { drag-move; }\n MouseRight { drag-resize; }\n}\n"
}

/// Let the open and move animations settle: hit-testing follows what is drawn.
fn settle(uwc: &mut Uwc) {
    for _ in 0..200 {
        if uwc.state()["monitors"][0]["animating"] == false {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("animations did not settle");
}

/// A virtual pointer on `c`'s connection that presses `button` at `from`, moves to `to` and lets go
/// (screen px on the 1000x600 output).
fn pointer_drag(c: &mut Client, button: u32, from: (u32, u32), to: (u32, u32)) {
    use wayland_client::protocol::wl_pointer::ButtonState;
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    };
    let qh = c.queue.handle();
    let m: ZwlrVirtualPointerManagerV1 = c.globals.bind(&qh, 1..=2, ()).unwrap();
    let p: ZwlrVirtualPointerV1 = m.create_virtual_pointer(None, &qh, ());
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

#[test]
fn a_tile_that_will_not_shrink_gets_room_and_a_fixed_size_window_floats() {
    let mut uwc = tiling_uwc("tilemin");
    let mut apps = Apps(vec![]);
    for t in ["A", "B", "C"] {
        apps.open(&mut uwc, t);
    }
    // C announces a minimum height: it gets it, and B takes the rest of the stack.
    apps.0[2].1.toplevel.set_min_size(300, 450);
    apps.0[2].1.surface.commit();
    apps.0[2].0.sync();
    uwc.ok("tile master-stack");
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 120));
    apps.wait_rect(&mut uwc, "C", (505, 140, 485, 450));

    // A client that announces nothing but draws bigger than it was told is given the room too.
    uwc.ok("tile off");
    apps.0[2].1.toplevel.set_min_size(0, 0);
    apps.0[2].1.surface.commit();
    uwc.ok("tile master-stack");
    apps.wait_rect(&mut uwc, "C", (505, 305, 485, 285));
    let (c, w, _) = &mut apps.0[2];
    let big = c.buffer("C-big", 485, 400);
    w.surface.attach(Some(&big), 0, 0);
    w.surface.commit();
    w._buf = big;
    c.sync();
    apps.wait_rect(&mut uwc, "C", (505, 190, 485, 400));
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 170));

    // A window with one fixed size is not tiled.
    apps.open(&mut uwc, "F");
    apps.0[3].1.toplevel.set_min_size(300, 200);
    apps.0[3].1.toplevel.set_max_size(300, 200);
    apps.0[3].1.surface.commit();
    apps.0[3].0.sync();
    let s = uwc.wait("F floats", |s| win(s, "F")["floating"] == true);
    assert_eq!(win(&s, "C")["floating"], false);
    // The others have closed up around it: three tiles, not four.
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 170));
}

#[test]
fn dropping_a_tile_on_another_swaps_them_and_resizing_moves_the_split() {
    let mut uwc = Uwc::start("tiledrag", Some(tiling_pointer_config()));
    let mut apps = Apps(vec![]);
    for t in ["A", "B", "C"] {
        apps.open(&mut uwc, t);
    }
    uwc.ok("tile master-stack");
    apps.wait_rect(&mut uwc, "A", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "C", (505, 305, 485, 285));
    settle(&mut uwc);

    // Carry A (the master) onto C: the two swap places.
    pointer_drag(&mut apps.0[0].0, 0x110, (250, 300), (750, 450));
    let s = apps.wait_rect(&mut uwc, "A", (505, 305, 485, 285));
    assert_eq!(rect4(&s, "C"), (10, 10, 485, 580));
    assert_eq!(rect4(&s, "B"), (505, 10, 485, 285));
    assert!(s["windows"].as_array().unwrap().iter().all(|w| w["floating"] == false));
    settle(&mut uwc);

    // Dropped in a gap or anywhere inside the area: back into its slot.
    pointer_drag(&mut apps.0[1].0, 0x110, (750, 150), (500, 300));
    let s = apps.wait_rect(&mut uwc, "B", (505, 10, 485, 285));
    assert_eq!(win(&s, "B")["floating"], false);
    settle(&mut uwc);

    // Resizing a tile with the mouse moves the split with the pointer's horizontal travel.
    pointer_drag(&mut apps.0[2].0, 0x111, (700, 400), (798, 400));
    let s = uwc.state();
    let ratio = s["monitors"][0]["tags"][0]["tiling"]["ratio"].as_f64().unwrap();
    assert!((ratio - 0.601).abs() < 0.005, "ratio {ratio}");
    apps.wait_rect(&mut uwc, "C", (10, 10, 583, 580));
    assert_eq!(win(&uwc.state(), "A")["floating"], false);
}

/// Commit a fresh buffer on `w` asking for a frame callback, and wait (bounded) for it.
fn commit_and_wait_for_frame(c: &mut Client, w: &Window, name: &str, size: (i32, i32)) -> bool {
    let qh = c.queue.handle();
    let before = c.app.frames_done;
    w.surface.frame(&qh, ());
    let buf = c.buffer(name, size.0, size.1);
    w.surface.attach(Some(&buf), 0, 0);
    w.surface.commit();
    let start = Instant::now();
    while c.app.frames_done == before {
        if start.elapsed() > Duration::from_secs(2) {
            return false;
        }
        c.dispatch_pending();
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

/// How long a commit on `surface` waits for its frame callback.
fn frame_wait(c: &mut Client, surface: &wl_surface::WlSurface) -> Duration {
    let qh = c.queue.handle();
    let before = c.app.frames_done;
    surface.frame(&qh, ());
    surface.commit();
    let start = Instant::now();
    while c.app.frames_done == before {
        assert!(start.elapsed() < Duration::from_secs(5), "no frame callback at all");
        c.dispatch_pending();
        std::thread::sleep(Duration::from_millis(5));
    }
    start.elapsed()
}

#[test]
fn only_windows_in_view_draw_at_full_speed() {
    let mut uwc = Uwc::start("frames", Some("options { view-ms 0; open-ms 0; }"));
    let mut c = uwc.connect();
    let w = c.window("A", 300, 200);
    let mut other = uwc.connect();
    let o = other.window("B", 200, 100);
    uwc.wait("both", |s| s["windows"].as_array().unwrap().len() == 2);
    let (a, b) = (win(&uwc.state(), "A")["id"].clone(), win(&uwc.state(), "B")["id"].clone());
    let (fast, slow) = (Duration::from_millis(500), Duration::from_millis(700));
    assert!(frame_wait(&mut c, &w.surface) < fast);
    // The other window keeps the screen busy, which is no reason to draw what is not on it.
    std::thread::spawn(move || {
        for _ in 0..1000 {
            o.surface.commit();
            other.sync();
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    // Each way of not being on a screen: out of view, another tag, under a fullscreen window, the monitor off.
    for (hide, show) in [
        ("pan 5000 0".to_string(), "pan -5000 0".to_string()),
        ("view 2".into(), "view 1".into()),
        (format!("fullscreen {b}"), format!("unfullscreen {b}")),
        ("dpms off".into(), "dpms on".into()),
    ] {
        uwc.ok(&hide);
        let t = frame_wait(&mut c, &w.surface);
        assert!(t > slow, "{hide}: still told after {t:?}");
        uwc.ok(&show);
        let t = frame_wait(&mut c, &w.surface);
        assert!(t < fast, "{show}: only told after {t:?}");
    }
    // Partly in view is in view.
    uwc.ok(&format!("move {a} -299 0"));
    uwc.ok("panto 0 0");
    assert!(frame_wait(&mut c, &w.surface) < fast);

    // The lock screen draws, what is behind it does not.
    let mut l = uwc.connect();
    let output = l.bind_output();
    let (lock, surface) = l.lock_with_surface(&output);
    l.wait_lock("locked");
    for _ in 0..3 {
        assert!(frame_wait(&mut l, &surface) < fast, "a lock screen has to be able to move");
    }
    assert!(frame_wait(&mut c, &w.surface) > slow);
    lock.unlock_and_destroy();
    l.sync();
    assert!(frame_wait(&mut c, &w.surface) < fast);
}

#[test]
fn a_frame_asked_for_just_before_the_window_leaves_the_view_still_comes() {
    let mut uwc = Uwc::start("frames-late", Some("options { view-ms 0; open-ms 0; }"));
    let mut c = uwc.connect();
    let w = c.window("A", 300, 200);
    uwc.wait("A", |s| s["windows"].as_array().unwrap().len() == 1);
    for (hide, show) in [("pan 5000 0", "pan -5000 0"), ("dpms off", "dpms on"), ("view 2", "view 1")] {
        c.sync();
        let qh = c.queue.handle();
        let before = c.app.frames_done;
        // The screen has just drawn something, so the answer is a refresh away and hiding is sooner.
        uwc.ok("move 1 10 10");
        w.surface.frame(&qh, ());
        w.surface.commit();
        c.conn.flush().unwrap();
        uwc.ok(hide);
        let start = Instant::now();
        while c.app.frames_done == before {
            assert!(start.elapsed() < Duration::from_secs(4), "{hide}: the program waits for ever");
            c.dispatch_pending();
            std::thread::sleep(Duration::from_millis(5));
        }
        uwc.ok(show);
    }
}

#[test]
fn presentation_feedback_is_answered_with_a_monotonic_time() {
    let uwc = Uwc::start("presentation", None);
    let mut c = uwc.connect();
    let w = c.window("Video", 200, 150);
    let qh = c.queue.handle();
    let pres: wp_presentation::WpPresentation = c.globals.bind(&qh, 1..=2, ()).unwrap();
    let _fb = pres.feedback(&w.surface, &qh, ());
    assert!(commit_and_wait_for_frame(&mut c, &w, "video-a", (200, 150)), "the frame callback arrives");
    c.sync();
    assert_eq!(c.app.presentation.len(), 1, "one feedback, one answer: {:?}", c.app.presentation);
    let said = c.app.presentation[0].clone();
    assert!(said.starts_with("presented "), "{said}");
    // The clock is CLOCK_MONOTONIC: seconds since boot, not since 1970.
    let secs: u64 = said["presented ".len()..].split('.').next().unwrap().parse().unwrap();
    assert!(secs < 365 * 24 * 3600 * 20, "a monotonic time, not the wall clock: {said}");
    // Feedback for a commit that another commit replaces before it is shown is discarded, never lost.
    let _a = pres.feedback(&w.surface, &qh, ());
    let buf = c.buffer("video-b", 200, 150);
    w.surface.attach(Some(&buf), 0, 0);
    w.surface.commit();
    let _b = pres.feedback(&w.surface, &qh, ());
    w.surface.attach(Some(&buf), 0, 0);
    w.surface.commit();
    let start = Instant::now();
    while c.app.presentation.len() < 3 && start.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(20));
        c.sync();
    }
    assert_eq!(c.app.presentation.len(), 3, "every request is answered: {:?}", c.app.presentation);
}

/// Programs send a lot at once; and what they are done with, like the picture of an icon, they free.
#[test]
fn what_is_taken_away_can_be_made_again_at_once() {
    use wayland_protocols::wp::alpha_modifier::v1::client::wp_alpha_modifier_v1::WpAlphaModifierV1;
    use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1;
    use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1::{
        Lifetime, ZwpPointerConstraintsV1,
    };
    use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
    use wayland_protocols::xdg::decoration::zv1::client::zxdg_decoration_manager_v1::ZxdgDecorationManagerV1;
    use wayland_protocols::xdg::toplevel_icon::v1::client::xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1;

    let mut uwc = Uwc::start("at-once", Some("options { open-ms 0; close-ms 0; move-ms 0; view-ms 0 }"));
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let seat = c.bind_seat();
    let pointer = seat.get_pointer(&qh, ());
    let w = c.window("W", 200, 150);
    let id = win(&uwc.state(), "W")["id"].clone();
    uwc.ok(&format!("move {id} 100 100"));
    uwc.ok("home");
    Pointer::new(&uwc).to(&mut uwc, 150.0, 150.0);

    // An icon: its picture may go once the icon object has (Chromium does this).
    let icons: XdgToplevelIconManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let icon = icons.create_icon(&qh, ());
    let picture = c.buffer("icon", 16, 16);
    icon.add_buffer(&picture, 1);
    icons.set_icon(&w.toplevel, Some(&icon));
    icon.destroy();
    picture.destroy();
    w.surface.commit();
    c.sync();
    let icon = win(&uwc.state(), "W")["icon"].clone();
    assert!(icon.is_string(), "and it is still the window's: {icon}");

    // The pointer held in place, and again: what is taken away last is not the new one.
    let constraints: ZwpPointerConstraintsV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let held = |uwc: &mut Uwc| uwc.state()["cursor"]["hidden"] == true;
    for _ in 0..2 {
        let first = constraints.lock_pointer(&w.surface, &pointer, None, Lifetime::Persistent, &qh, ());
        first.destroy();
        let conf = constraints.confine_pointer(&w.surface, &pointer, None, Lifetime::Persistent, &qh, ());
        conf.destroy();
        let last = constraints.lock_pointer(&w.surface, &pointer, None, Lifetime::Persistent, &qh, ());
        c.sync();
        assert!(held(&mut uwc));
        last.destroy();
        c.sync();
        assert!(!held(&mut uwc));
    }

    let inhibit: ZwpKeyboardShortcutsInhibitManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    inhibit.inhibit_shortcuts(&w.surface, &seat, &qh, ()).destroy();
    let _last = inhibit.inhibit_shortcuts(&w.surface, &seat, &qh, ());
    c.sync();
    let alpha: WpAlphaModifierV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    alpha.get_surface(&w.surface, &qh, ()).destroy();
    alpha.get_surface(&w.surface, &qh, ()).destroy();
    let viewporter: WpViewporter = c.globals.bind(&qh, 1..=1, ()).unwrap();
    viewporter.get_viewport(&w.surface, &qh, ()).destroy();
    viewporter.get_viewport(&w.surface, &qh, ()).destroy();
    let scales: wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    scales.get_fractional_scale(&w.surface, &qh, ()).destroy();
    scales.get_fractional_scale(&w.surface, &qh, ()).destroy();
    let fifo: wp_fifo_manager_v1::WpFifoManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    fifo.get_fifo(&w.surface, &qh, ()).destroy();
    fifo.get_fifo(&w.surface, &qh, ()).destroy();
    let timing: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    timing.get_timer(&w.surface, &qh, ()).destroy();
    timing.get_timer(&w.surface, &qh, ()).destroy();
    let blur: ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    blur.get_background_effect(&w.surface, &qh, ()).destroy();
    blur.get_background_effect(&w.surface, &qh, ()).destroy();
    let deco: ZxdgDecorationManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    deco.get_toplevel_decoration(&w.toplevel, &qh, ()).destroy();
    deco.get_toplevel_decoration(&w.toplevel, &qh, ()).destroy();
    c.sync();

    // A window that is hidden and shown again (GTK, Qt): the same surface with a new role object.
    w.surface.attach(None, 0, 0);
    w.surface.commit();
    w.toplevel.destroy();
    w.xdg.destroy();
    let xdg = c.app.wm.get_xdg_surface(&w.surface, &qh, ());
    let toplevel = xdg.get_toplevel(&qh, ());
    toplevel.set_title("Again".into());
    w.surface.commit();
    c.sync();
    let buf = c.buffer("again", 200, 150);
    w.surface.attach(Some(&buf), 0, 0);
    w.surface.commit();
    c.sync();
    let titles = |s: &Value| s["windows"].as_array().unwrap().iter().map(|w| w["title"].clone()).collect::<Vec<_>>();
    assert_eq!(titles(&uwc.state()), ["Again"]);
    // And a layer surface.
    let (layer, anchor) = (zwlr_layer_shell_v1::Layer::Top, zwlr_layer_surface_v1::Anchor::Top);
    let none = zwlr_layer_surface_v1::KeyboardInteractivity::None;
    let bar = c.layer("bar", layer, anchor, (300, 24), 24, none);
    bar.surface.attach(None, 0, 0);
    bar.layer.destroy();
    bar.surface.commit();
    let again = c.app.layer_shell.get_layer_surface(&bar.surface, None, layer, "bar2".into(), &qh, ());
    again.set_size(300, 30);
    again.set_anchor(anchor);
    bar.surface.commit();
    c.sync();
    let buf = c.buffer("bar2", 300, 30);
    bar.surface.attach(Some(&buf), 0, 0);
    bar.surface.commit();
    c.sync();
    let s = uwc.state();
    let layers = s["monitors"][0]["layers"].as_array().unwrap();
    assert_eq!(layers.iter().map(|l| l["namespace"].clone()).collect::<Vec<_>>(), ["bar2"]);
}

#[test]
fn a_client_waiting_on_fifo_barriers_keeps_running() {
    let mut uwc = Uwc::start("fifo", None);
    let mut c = uwc.connect();
    let w = c.window("Fifo", 200, 150);
    let qh = c.queue.handle();
    let mgr: wp_fifo_manager_v1::WpFifoManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let fifo = mgr.get_fifo(&w.surface, &qh, ());
    // Every commit waits for the previous one's barrier and sets its own, the way a vsynced game does.
    for i in 0..12 {
        fifo.wait_barrier();
        fifo.set_barrier();
        assert!(commit_and_wait_for_frame(&mut c, &w, "fifo", (200, 150)), "commit {i} was held for good");
    }
    // A hidden window is never drawn, and must not stall either.
    uwc.ok("view 2");
    for i in 0..6 {
        fifo.wait_barrier();
        fifo.set_barrier();
        let buf = c.buffer("fifo-hidden", 200, 150);
        w.surface.attach(Some(&buf), 0, 0);
        w.surface.commit();
        c.sync();
        std::thread::sleep(Duration::from_millis(40));
        let _ = i;
    }
    uwc.ok("view 1");
    assert!(commit_and_wait_for_frame(&mut c, &w, "fifo-back", (200, 150)), "back on screen it still runs");
}

#[test]
fn a_commit_with_a_timestamp_is_applied_at_that_time() {
    let uwc = Uwc::start("commit-timing", None);
    let mut c = uwc.connect();
    let w = c.window("Timed", 200, 150);
    let qh = c.queue.handle();
    let mgr: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let timer = mgr.get_timer(&w.surface, &qh, ());
    // CLOCK_MONOTONIC now, from the same clock the compositor uses.
    let now = {
        let mut ts = std::mem::MaybeUninit::<[i64; 2]>::uninit();
        // Safety: clock_gettime fills the two words of a timespec.
        unsafe {
            extern "C" {
                fn clock_gettime(clk: i32, ts: *mut [i64; 2]) -> i32;
            }
            assert_eq!(clock_gettime(1, ts.as_mut_ptr()), 0);
            ts.assume_init()
        }
    };
    let target = Duration::new(now[0] as u64, now[1] as u32) + Duration::from_millis(400);
    timer.set_timestamp((target.as_secs() >> 32) as u32, target.as_secs() as u32, target.subsec_nanos());
    let start = Instant::now();
    assert!(commit_and_wait_for_frame(&mut c, &w, "timed", (200, 150)), "the timed commit is applied in the end");
    let took = start.elapsed();
    assert!(took >= Duration::from_millis(300), "not before its time ({took:?})");
    assert!(took < Duration::from_millis(1500), "but not much after ({took:?})");
}

/// The interfaces a connection's registry offers.
fn offered_globals(conn: &Connection) -> Vec<String> {
    struct Probe;
    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Probe {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    let (globals, _queue) = registry_queue_init::<Probe>(conn).unwrap();
    globals.contents().with_list(|l| l.iter().map(|g| g.interface.clone()).collect())
}

#[test]
fn sandboxed_clients_do_not_see_the_privileged_globals() {
    use std::os::unix::net::UnixListener;
    let uwc = Uwc::start("sandbox", None);
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let mgr: wp_security_context_manager_v1::WpSecurityContextManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let path = uwc.dir.join("sandbox.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let (close, _other_end) = UnixStream::pair().unwrap();
    let ctx = mgr.create_listener(listener.as_fd(), close.as_fd(), &qh, ());
    ctx.set_sandbox_engine("org.flatpak".into());
    ctx.set_app_id("org.example.App".into());
    ctx.commit();
    c.sync();
    // Give the compositor a turn to start listening, then connect the way the sandboxed app would.
    let sandboxed = {
        let start = Instant::now();
        loop {
            match UnixStream::connect(&path) {
                Ok(s) => break Connection::from_socket(s).unwrap(),
                Err(e) => assert!(start.elapsed() < Duration::from_secs(3), "connecting to the sandbox socket: {e}"),
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let ordinary = offered_globals(&c.conn);
    let inside = offered_globals(&sandboxed);
    let privileged = [
        "zwlr_layer_shell_v1",
        "zwlr_screencopy_manager_v1",
        "zwlr_virtual_pointer_manager_v1",
        "zwp_virtual_keyboard_manager_v1",
        "zwlr_data_control_manager_v1",
        "ext_data_control_manager_v1",
        "ext_session_lock_manager_v1",
        "zwlr_output_manager_v1",
        "zwlr_output_power_manager_v1",
        "zwlr_gamma_control_manager_v1",
        "ext_image_copy_capture_manager_v1",
        "ext_output_image_capture_source_manager_v1",
        "ext_foreign_toplevel_image_capture_source_manager_v1",
        "ext_foreign_toplevel_list_v1",
        "zwlr_foreign_toplevel_manager_v1",
        "hyprland_toplevel_export_manager_v1",
        "ext_workspace_manager_v1",
        "zwp_input_method_manager_v2",
        "wp_security_context_manager_v1",
    ];
    for g in privileged {
        assert!(ordinary.iter().any(|i| i == g), "an ordinary client sees {g}: {ordinary:?}");
        assert!(!inside.iter().any(|i| i == g), "a sandboxed client must not see {g}");
    }
    // What an app needs is still there.
    for g in [
        "wl_compositor",
        "wl_shm",
        "xdg_wm_base",
        "wl_seat",
        "wl_data_device_manager",
        "wl_output",
        "ext_background_effect_manager_v1",
    ] {
        assert!(inside.iter().any(|i| i == g), "a sandboxed client sees {g}: {inside:?}");
    }
}

#[test]
fn blur_radius_is_an_option_and_a_per_window_rule() {
    let mut uwc = Uwc::start("blur-option", Some("rule { match title=\"Glass\"; blur-radius 14 }"));
    let mut c = uwc.connect();
    let _a = c.window("Glass", 300, 200);
    let _b = c.window("Solid", 300, 200);
    let s = uwc.wait("two", |s| s["windows"].as_array().unwrap().len() == 2);
    let (glass, solid) = (win(&s, "Glass")["id"].as_u64().unwrap(), win(&s, "Solid")["id"].as_u64().unwrap());
    let radius = |uwc: &mut Uwc, id: u64| uwc.cmd(&format!("get-window {id}"))["options"]["blur-radius"].clone();
    assert_eq!(uwc.cmd("get blur-radius")["value"], 0.0, "off by default");
    assert_eq!((radius(&mut uwc, glass), radius(&mut uwc, solid)), (14.0.into(), 0.0.into()));
    uwc.ok("set blur-radius 6");
    assert_eq!(
        (radius(&mut uwc, glass), radius(&mut uwc, solid)),
        (14.0.into(), 6.0.into()),
        "a rule beats the option"
    );
    for bad in ["set blur-radius -1", "set blur-radius 1000", "set blur-radius wide"] {
        assert!(uwc.cmd(bad).get("error").is_some(), "{bad}");
    }
    // Headless has no renderer: a blurred window must not break anything there.
    uwc.ok(&format!("focus {glass}"));
    c.sync();
}

#[test]
fn output_captures_offer_dmabufs_only_when_asked_for() {
    // Argb8888 and Xrgb8888 as fourcc codes; the fake GPU also has Rgb565, which is never offered.
    let (argb, xrgb) = (0x3432_5241_u32, 0x3432_5258_u32);
    for (config, offered) in [(Some("options { capture-dmabuf true }"), true), (None, false)] {
        let uwc = Uwc::start_env("dmabuf-offer", config, &[("UWC_DEBUG_DMABUF", "1")]);
        let mut c = uwc.connect();
        let qh = c.queue.handle();
        let _w = c.window("shared", 320, 200);
        let sources: ext_tl_source_manager::ExtForeignToplevelImageCaptureSourceManagerV1 =
            c.globals.bind(&qh, 1..=1, ()).unwrap();
        let list: ext_tl_list::ExtForeignToplevelListV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
        let out_sources: ext_output_source_manager::ExtOutputImageCaptureSourceManagerV1 =
            c.globals.bind(&qh, 1..=1, ()).unwrap();
        let copy: ext_copy_manager::ExtImageCopyCaptureManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
        let output = c.bind_output();
        c.sync();
        c.sync();
        let handle = c.app.ext_tl.iter().find(|t| t.2 == "shared").expect("window announced").0.clone();

        // The output: the device and each format with its modifiers, before `done`.
        let osrc = out_sources.create_source(&output, &qh, ());
        let _osession = copy.create_session(&osrc, ext_copy_manager::Options::empty(), &qh, ());
        c.sync();
        let want: Vec<String> = if offered {
            vec![
                "size 1000x600".into(),
                "shm".into(),
                "dmabuf device 0x102030405060708".into(),
                format!("dmabuf {argb:#x} [0, ffffffffffffff]"),
                format!("dmabuf {xrgb:#x} [0]"),
                "done".into(),
            ]
        } else {
            vec!["size 1000x600".into(), "shm".into(), "done".into()]
        };
        assert_eq!(c.app.cap_events, want, "offered: {offered}");

        // A window capture stays shm either way.
        c.app.cap_events.clear();
        let src = sources.create_source(&handle, &qh, ());
        let _session = copy.create_session(&src, ext_copy_manager::Options::empty(), &qh, ());
        c.sync();
        assert_eq!(c.app.cap_events, ["size 320x200", "shm", "done"]);

        // wlr-screencopy: a linux_dmabuf per format, before buffer_done.
        let sc: sc_manager::ZwlrScreencopyManagerV1 = c.globals.bind(&qh, 1..=3, ()).unwrap();
        let wl_out: wl_output::WlOutput = c.globals.bind(&qh, 1..=4, ()).unwrap();
        let _f = sc.capture_output(0, &wl_out, &qh, ());
        c.sync();
        let formats: Vec<u32> = c.app.linux_dmabuf.iter().map(|f| f.0).collect();
        assert_eq!(formats, if offered { vec![argb, xrgb] } else { vec![] });
        assert!(c.app.linux_dmabuf.iter().all(|f| (f.1, f.2) == (1000, 600)));
        assert!(c.app.export_done);
        let _ = list;
    }
}

#[test]
fn dragging_over_a_wallpaper_pans_the_canvas() {
    use wayland_client::protocol::wl_pointer::ButtonState;
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    };
    let mut uwc = Uwc::start("wallpan", Some("options { view-ms 0 }"));
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    // A full-screen background layer, as a wallpaper is, covers all the empty canvas.
    let _wall = c.layer(
        "wall",
        zwlr_layer_shell_v1::Layer::Background,
        zwlr_layer_surface_v1::Anchor::Top
            | zwlr_layer_surface_v1::Anchor::Bottom
            | zwlr_layer_surface_v1::Anchor::Left
            | zwlr_layer_surface_v1::Anchor::Right,
        (0, 0),
        -1,
        zwlr_layer_surface_v1::KeyboardInteractivity::None,
    );
    let m: ZwlrVirtualPointerManagerV1 = c.globals.bind(&qh, 1..=2, ()).unwrap();
    let p: ZwlrVirtualPointerV1 = m.create_virtual_pointer(None, &qh, ());
    let vx = |s: &Value| num(&s["monitors"][0]["viewport"]["x"]);
    let x0 = vx(&uwc.state());
    p.motion_absolute(0, 500, 300, 1000, 600);
    p.frame();
    p.button(1, 0x110, ButtonState::Pressed);
    p.motion(2, 100.0, 0.0);
    p.frame();
    p.button(3, 0x110, ButtonState::Released);
    p.frame();
    c.sync();
    assert!(vx(&uwc.state()) < x0 - 50.0, "the view panned: {x0} -> {}", vx(&uwc.state()));
}

#[test]
fn a_client_requested_move_ends_when_the_button_is_released() {
    use wayland_client::protocol::wl_pointer::ButtonState;
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    };
    let mut uwc = Uwc::start("clientmove", Some("options { open-ms 0\n move-ms 0\n view-ms 0 }"));
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let seat = c.bind_seat();
    let w = c.window("M", 200, 150);
    let id = win(&uwc.state(), "M")["id"].as_u64().unwrap();
    uwc.cmd(&format!("move {id} 100 100"));
    let m: ZwlrVirtualPointerManagerV1 = c.globals.bind(&qh, 1..=2, ()).unwrap();
    let p: ZwlrVirtualPointerV1 = m.create_virtual_pointer(None, &qh, ());
    let s = uwc.state();
    let (vx, vy) = (num(&s["monitors"][0]["viewport"]["x"]), num(&s["monitors"][0]["viewport"]["y"]));
    p.motion_absolute(0, (100.0 - vx + 50.0) as u32, (100.0 - vy + 50.0) as u32, 1000, 600);
    p.frame();
    p.button(1, 0x110, ButtonState::Pressed);
    p.frame();
    c.sync();
    // What a CSD title bar does on a press.
    w.toplevel._move(&seat, 1);
    c.sync();
    p.motion(2, 30.0, 0.0);
    p.frame();
    c.sync();
    let x = |uwc: &mut Uwc| num(&win(&uwc.state(), "M")["x"]);
    assert_eq!(x(&mut uwc), 130.0);
    p.button(3, 0x110, ButtonState::Released);
    p.frame();
    c.sync();
    // The drag is over: further motion leaves the window where it was.
    p.motion(4, 50.0, 0.0);
    p.frame();
    c.sync();
    assert_eq!(x(&mut uwc), 130.0, "the window kept following the pointer after the release");
}

#[test]
fn dragging_over_click_through_shell_layers_pans_the_canvas() {
    use wayland_client::protocol::wl_pointer::ButtonState;
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
    };
    let mut uwc = Uwc::start("shellpan", Some("options { view-ms 0 }"));
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let all = zwlr_layer_surface_v1::Anchor::Top
        | zwlr_layer_surface_v1::Anchor::Bottom
        | zwlr_layer_surface_v1::Anchor::Left
        | zwlr_layer_surface_v1::Anchor::Right;
    let none = zwlr_layer_surface_v1::KeyboardInteractivity::None;
    let _wall = c.layer("wall", zwlr_layer_shell_v1::Layer::Background, all, (0, 0), -1, none);
    // A full-screen overlay and top layer that take no input (an empty input region), as a shell's pips and
    // OSD do, and a side panel that takes it only inside a small hitbox.
    let click_through = c.layer("pips", zwlr_layer_shell_v1::Layer::Top, all, (0, 0), -1, none);
    let empty = c.app.compositor.create_region(&qh, ());
    click_through.surface.set_input_region(Some(&empty));
    click_through.surface.commit();
    let osd = c.layer("osd", zwlr_layer_shell_v1::Layer::Overlay, all, (0, 0), -1, none);
    osd.surface.set_input_region(Some(&empty));
    osd.surface.commit();
    let m: ZwlrVirtualPointerManagerV1 = c.globals.bind(&qh, 1..=2, ()).unwrap();
    let p: ZwlrVirtualPointerV1 = m.create_virtual_pointer(None, &qh, ());
    let vx = |s: &Value| num(&s["monitors"][0]["viewport"]["x"]);
    let x0 = vx(&uwc.state());
    p.motion_absolute(0, 500, 300, 1000, 600);
    p.frame();
    c.sync();
    assert_eq!(uwc.state()["cursor"]["under"], "layer:wall", "the click-through layers do not take the click");
    p.button(1, 0x110, ButtonState::Pressed);
    p.motion(2, 100.0, 0.0);
    p.frame();
    p.button(3, 0x110, ButtonState::Released);
    p.frame();
    c.sync();
    assert!(vx(&uwc.state()) < x0 - 50.0, "the view panned: {x0} -> {}", vx(&uwc.state()));
}

#[test]
fn tiles_and_floats_come_back_in_place_whatever_order_the_apps_start_in() {
    let state = std::env::temp_dir().join(format!("uwc-test-{}-tile-order-state", std::process::id()));
    let quit = |mut uwc: Uwc| {
        uwc.ok("quit");
        let start = Instant::now();
        while uwc.child.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    {
        let mut uwc = Uwc::start_with_state("tile-order1", Some(tiling_pointer_config()), &state);
        let mut apps = Apps(vec![]);
        for t in ["A", "B", "C", "D"] {
            apps.open(&mut uwc, t);
        }
        // D floats, A (the master) and C swap: the layout is C, B, A.
        let d = win(&uwc.state(), "D")["id"].as_u64().unwrap();
        uwc.ok(&format!("float {d}"));
        uwc.ok(&format!("move {d} 1200 50"));
        // The last ones did not fit on the screen any more, so the view went after them.
        uwc.ok("home");
        uwc.ok("tile master-stack");
        apps.wait_rect(&mut uwc, "C", (505, 305, 485, 285));
        settle(&mut uwc);
        pointer_drag(&mut apps.0[0].0, 0x110, (250, 300), (750, 450));
        apps.wait_rect(&mut uwc, "C", (10, 10, 485, 580));
        apps.wait_rect(&mut uwc, "A", (505, 305, 485, 285));
        quit(uwc);
    }
    {
        // They come back in another order, with a stranger in between; C, the master, does not come back.
        let mut uwc = Uwc::start_with_state("tile-order2", Some(tiling_pointer_config()), &state);
        let mut apps = Apps(vec![]);
        for t in ["A", "D", "B"] {
            apps.open(&mut uwc, t);
        }
        // Until C is back the others fill the layout, in their order.
        apps.wait_rect(&mut uwc, "B", (10, 10, 485, 580));
        let s = apps.wait_rect(&mut uwc, "A", (505, 10, 485, 580));
        assert_eq!((win(&s, "D")["floating"].clone(), rect4(&s, "D").0), (true.into(), 1200), "D still floats, there");
        quit(uwc);
    }
    // Even another restart later C is the master again, and B is before A.
    let mut uwc = Uwc::start_with_state("tile-order3", Some(tiling_pointer_config()), &state);
    let mut apps = Apps(vec![]);
    for t in ["A", "C", "B", "D"] {
        apps.open(&mut uwc, t);
    }
    apps.wait_rect(&mut uwc, "C", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 285));
    apps.wait_rect(&mut uwc, "A", (505, 305, 485, 285));
    // Windows nobody remembers go last.
    apps.open(&mut uwc, "E");
    apps.wait_rect(&mut uwc, "E", (505, 404, 485, 186));
    drop(apps);
    drop(uwc);
    let _ = std::fs::remove_dir_all(&state);
}

// ---- monitor arrangement -------------------------------------------------------------------

/// A client that arranges outputs (what wdisplays, wlr-randr and kanshi are), and that also listens to what
/// wl_output and xdg-output say about where they are.
mod outputs {
    use super::*;
    use wayland_client::protocol::wl_output;
    use wayland_protocols::xdg::xdg_output::zv1::client::{zxdg_output_manager_v1, zxdg_output_v1};
    use wayland_protocols_wlr::output_management::v1::client::{
        zwlr_output_configuration_head_v1 as chead, zwlr_output_configuration_v1 as config,
        zwlr_output_head_v1 as head, zwlr_output_manager_v1 as manager, zwlr_output_mode_v1 as mode,
    };

    #[derive(Debug, Clone, Default)]
    pub struct Head {
        pub name: String,
        pub enabled: bool,
        pub position: (i32, i32),
        pub scale: f64,
        pub finished: bool,
        pub modes: Vec<mode::ZwlrOutputModeV1>,
        pub adaptive_sync: bool,
    }

    #[derive(Default)]
    pub struct State {
        pub heads: Vec<(Option<head::ZwlrOutputHeadV1>, Head)>,
        pub serial: u32,
        pub dones: u32,
        pub result: Option<bool>,
        /// By wl_output name: the position in wl_output.geometry and xdg_output.logical_position / _size.
        pub geometry: std::collections::HashMap<u32, (i32, i32)>,
        pub logical: std::collections::HashMap<u32, (i32, i32, i32, i32)>,
    }

    /// One output's entry in a configuration.
    #[derive(Default, Clone)]
    pub struct Want {
        pub name: &'static str,
        pub off: bool,
        pub at: Option<(i32, i32)>,
        pub scale: Option<f64>,
        pub vrr: Option<bool>,
    }

    pub struct Arranger {
        queue: EventQueue<State>,
        pub state: State,
        manager: manager::ZwlrOutputManagerV1,
    }

    impl Arranger {
        pub fn new(uwc: &Uwc) -> Arranger {
            let conn = Connection::from_socket(UnixStream::connect(uwc.dir.join(&uwc.display)).unwrap()).unwrap();
            let (globals, queue) = registry_queue_init::<State>(&conn).unwrap();
            let qh = queue.handle();
            let xdg: zxdg_output_manager_v1::ZxdgOutputManagerV1 = globals.bind(&qh, 1..=3, ()).unwrap();
            for g in globals.contents().clone_list() {
                if g.interface == "wl_output" {
                    let o: wl_output::WlOutput = globals.registry().bind(g.name, 4, &qh, g.name);
                    xdg.get_xdg_output(&o, &qh, g.name);
                }
            }
            let manager = globals.bind(&qh, 1..=4, ()).unwrap();
            let mut a = Arranger { queue, state: State::default(), manager };
            a.sync();
            a.sync();
            a
        }

        pub fn sync(&mut self) {
            self.queue.roundtrip(&mut self.state).unwrap();
        }

        /// The live head of output `name`.
        pub fn head(&self, name: &str) -> &Head {
            let mut live = self.state.heads.iter().map(|(_, h)| h).filter(|h| h.name == name && !h.finished);
            live.next().unwrap_or_else(|| panic!("no head {name}"))
        }

        /// Apply (or only test) a configuration; naming each output's first mode, as real clients do.
        pub fn configure(&mut self, test: bool, wants: &[Want]) -> bool {
            let qh = self.queue.handle();
            let c = self.manager.create_configuration(self.state.serial, &qh, ());
            for w in wants {
                let (h, info) =
                    self.state.heads.iter().find(|(_, h)| h.name == w.name && !h.finished).expect("a head to set up");
                let h = h.as_ref().unwrap();
                if w.off {
                    c.disable_head(h);
                    continue;
                }
                let ch = c.enable_head(h, &qh, ());
                ch.set_mode(&info.modes[0]);
                if let Some((x, y)) = w.at {
                    ch.set_position(x, y);
                }
                if let Some(s) = w.scale {
                    ch.set_scale(s);
                }
                if let Some(on) = w.vrr {
                    use head::AdaptiveSyncState::{Disabled, Enabled};
                    ch.set_adaptive_sync(if on { Enabled } else { Disabled });
                }
            }
            self.state.result = None;
            if test {
                c.test();
            } else {
                c.apply();
            }
            self.sync();
            self.state.result.expect("the configuration was answered")
        }
    }

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    macro_rules! on {
        ($t:ty, $d:ty, |$s:ident, $o:ident, $e:ident, $u:ident| $body:block $(, $child:item)?) => {
            impl Dispatch<$t, $d> for State {
                fn event($s: &mut Self, $o: &$t, $e: <$t as Proxy>::Event, $u: &$d, _: &Connection, _: &QueueHandle<Self>) $body
                $($child)?
            }
        };
    }

    impl Dispatch<manager::ZwlrOutputManagerV1, ()> for State {
        fn event(
            s: &mut Self,
            _: &manager::ZwlrOutputManagerV1,
            e: manager::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match e {
                manager::Event::Head { head } => s.heads.push((Some(head), Head::default())),
                manager::Event::Done { serial } => {
                    s.serial = serial;
                    s.dones += 1;
                }
                _ => {}
            }
        }
        wayland_client::event_created_child!(State, manager::ZwlrOutputManagerV1, [
            manager::EVT_HEAD_OPCODE => (head::ZwlrOutputHeadV1, ()),
        ]);
    }

    impl Dispatch<head::ZwlrOutputHeadV1, ()> for State {
        fn event(
            s: &mut Self,
            o: &head::ZwlrOutputHeadV1,
            e: head::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            let (_, h) = s.heads.iter_mut().find(|(x, _)| x.as_ref() == Some(o)).expect("an announced head");
            match e {
                head::Event::Name { name } => h.name = name,
                head::Event::Enabled { enabled } => h.enabled = enabled != 0,
                head::Event::Position { x, y } => h.position = (x, y),
                head::Event::Scale { scale } => h.scale = scale,
                head::Event::Mode { mode } => h.modes.push(mode),
                head::Event::Finished => h.finished = true,
                head::Event::AdaptiveSync { state } => {
                    h.adaptive_sync = state == wayland_client::WEnum::Value(head::AdaptiveSyncState::Enabled)
                }
                _ => {}
            }
        }
        wayland_client::event_created_child!(State, head::ZwlrOutputHeadV1, [
            head::EVT_MODE_OPCODE => (mode::ZwlrOutputModeV1, ()),
        ]);
    }

    on!(mode::ZwlrOutputModeV1, (), |_s, _o, _e, _u| {});
    on!(chead::ZwlrOutputConfigurationHeadV1, (), |_s, _o, _e, _u| {});
    on!(zxdg_output_manager_v1::ZxdgOutputManagerV1, (), |_s, _o, _e, _u| {});
    on!(config::ZwlrOutputConfigurationV1, (), |s, _o, e, _u| {
        s.result = Some(matches!(e, config::Event::Succeeded));
    });
    on!(wl_output::WlOutput, u32, |s, _o, e, u| {
        if let wl_output::Event::Geometry { x, y, .. } = e {
            s.geometry.insert(*u, (x, y));
        }
    });
    on!(zxdg_output_v1::ZxdgOutputV1, u32, |s, _o, e, u| {
        let l = s.logical.entry(*u).or_default();
        match e {
            zxdg_output_v1::Event::LogicalPosition { x, y } => (l.0, l.1) = (x, y),
            zxdg_output_v1::Event::LogicalSize { width, height } => (l.2, l.3) = (width, height),
            _ => {}
        }
    });
}
use outputs::{Arranger, Want};

#[test]
fn a_press_carried_out_of_its_window_keeps_its_place() {
    // Selecting text to beyond the window's edge: the client goes on getting where the pointer is, in its own
    // px, wherever the view is, whatever the zoom and whatever is under the pointer.
    let mut uwc = Uwc::start("press-out", Some("options { open-ms 0\n move-ms 0\n view-ms 0\n sloppy-focus false }"));
    let mut c = uwc.connect();
    let _w = c.window("A", 200, 150);
    let mut other = uwc.connect();
    let _o = other.window("B", 100, 100);
    let s = uwc.wait("both", |s| s["windows"].as_array().unwrap().len() == 2);
    let (a, b) = (win(&s, "A")["id"].as_u64().unwrap(), win(&s, "B")["id"].as_u64().unwrap());
    uwc.ok(&format!("move {a} 5000 3000"));
    uwc.ok(&format!("move {b} 5400 3000"));
    uwc.ok("panto 4900 2900");
    uwc.ok("zoom 0.5 0 0");
    let seat: wl_seat::WlSeat = c.globals.bind(&c.queue.handle(), 1..=7, ()).unwrap();
    seat.get_pointer(&c.queue.handle(), ());
    c.sync();
    let mut p = Pointer::new(&uwc);
    use wl_pointer::ButtonState::{Pressed, Released};
    let mut to = |uwc: &mut Uwc, x: f64, y: f64| {
        let at = cursor(&uwc.state());
        p.by(uwc, x - at.0, y - at.1);
    };
    // A is drawn at 50,50 100x75 and B at 250,50 50x50.
    to(&mut uwc, 100.0, 80.0);
    let mut press = Pointer::new(&uwc);
    press.p.button(1, 0x110, Pressed);
    press.p.frame();
    press.c.sync();
    c.sync();
    assert_eq!(c.app.pointer, ["enter 100,60", "press 0x110"]);
    c.app.pointer.clear();
    to(&mut uwc, 200.0, 80.0); // bare canvas
    to(&mut uwc, 260.0, 60.0); // over B
    to(&mut uwc, 0.0, 0.0);
    c.sync();
    assert_eq!(c.app.pointer, ["motion 300,60", "motion 420,20", "motion -100,-100"]);
    c.app.pointer.clear();
    press.p.button(1, 0x110, Released);
    press.p.frame();
    press.c.sync();
    c.sync();
    assert_eq!(c.app.pointer[0], "release 0x110");
}

impl Client {
    /// Log what the mouse pointer does (`app.pointer`).
    fn mouse(&mut self) {
        let qh = self.queue.handle();
        let seat: wl_seat::WlSeat = self.globals.bind(&qh, 1..=7, ()).unwrap();
        seat.get_pointer(&qh, ());
        self.sync();
    }

    /// Log what the keyboard does (`app.keys`).
    fn keyboard(&mut self) {
        let qh = self.queue.handle();
        let seat: wl_seat::WlSeat = self.globals.bind(&qh, 1..=7, ()).unwrap();
        seat.get_keyboard(&qh, ());
        self.sync();
    }

    fn key_log(&mut self) -> Vec<String> {
        self.sync();
        std::mem::take(&mut self.app.keys)
    }

    /// Log what pens do (`app.pen`): a client that knows tablets.
    fn tablets(&mut self) {
        let qh = self.queue.handle();
        let seat: wl_seat::WlSeat = self.globals.bind(&qh, 1..=7, ()).unwrap();
        let m: tablet_manager::ZwpTabletManagerV2 = self.globals.bind(&qh, 1..=1, ()).unwrap();
        m.get_tablet_seat(&seat, &qh, ());
        self.sync();
    }

    fn pen_log(&mut self) -> Vec<String> {
        self.sync();
        std::mem::take(&mut self.app.pen)
    }

    fn mouse_log(&mut self) -> Vec<String> {
        self.sync();
        std::mem::take(&mut self.app.pointer)
    }
}

/// P (which knows pens) at 100,100 and M (which does not) at 500,100, both 200x150.
fn pen_uwc(name: &str, more: &str) -> (Uwc, Client, Client) {
    let config = format!("options {{ open-ms 0\n move-ms 0\n view-ms 0\n sloppy-focus false }}\n{more}");
    let mut uwc = Uwc::start(name, Some(&config));
    let (mut p, mut m) = (uwc.connect(), uwc.connect());
    p.window("P", 200, 150);
    m.window("M", 200, 150);
    let s = uwc.wait("both", |s| s["windows"].as_array().unwrap().len() == 2);
    for (t, x) in [("P", 100), ("M", 500)] {
        uwc.ok(&format!("move {} {x} 100", win(&s, t)["id"]));
    }
    p.mouse();
    p.tablets();
    m.mouse();
    (uwc, p, m)
}

#[test]
fn a_pen_talks_to_clients_that_know_pens() {
    let (mut uwc, mut p, mut m) = pen_uwc("pen", "");
    // Coming near over P: it hears of the tablet and tool, and all of how the pen is held. The mouse is not there.
    uwc.ok("pen in at=110,120 distance=0.5 tilt=10,-20 pressure=0");
    assert_eq!(
        p.pen_log(),
        [
            "tablet",
            "tool",
            "type Pen",
            "serial 1",
            "done",
            "in",
            "motion 10,20",
            "frame",
            "motion 10,20",
            "pressure 0",
            "distance 32768",
            "tilt 10,-20",
            "frame"
        ]
    );
    uwc.ok("pen move at=111,120 pressure=0.25 rotation=90 slider=-0.5 wheel=15,1");
    assert_eq!(p.pen_log(), ["motion 11,20", "pressure 16384", "slider -32768", "rotation 90", "wheel 15,1", "frame"]);
    // Touching down focuses the window as a click does, and is not a click.
    assert_eq!(uwc.state()["keyboard_focus"]["window"], win(&uwc.state(), "M")["id"]);
    uwc.ok("pen down pressure=0.5");
    assert_eq!(p.pen_log(), ["motion 11,20", "pressure 32768", "frame", "down", "frame"]);
    assert_eq!(uwc.state()["keyboard_focus"]["window"], win(&uwc.state(), "P")["id"]);
    // A stroke out of the window stays in it: over bare canvas, over M, and with the view moving under the pen.
    uwc.ok("pen move at=400,300 pressure=0.75");
    uwc.ok("pen move at=550,150");
    uwc.ok("pan 100 0");
    assert_eq!(
        p.pen_log(),
        ["motion 300,200", "pressure 49151", "frame", "motion 450,50", "frame", "motion 550,50", "frame"]
    );
    uwc.ok("pan -100 0");
    // The pen's button is told as it is.
    uwc.ok("pen press 331");
    uwc.ok("pen release 331");
    // Lifting over M: M has the pen (as a mouse) from then on.
    assert_eq!(m.mouse_log(), [""; 0]);
    uwc.ok("pen up pressure=0");
    let log = p.pen_log().join(" ");
    assert!(log.contains("press 331 frame") && log.contains("release 331 frame"), "{log}");
    assert!(log.ends_with("up frame out frame"), "{log}");
    assert_eq!(m.mouse_log(), ["enter 50,50"]);
    assert_eq!(p.mouse_log(), [""; 0], "the mouse was never in P");

    // Over a client that only knows the mouse it is one, with the buttons a mouse has.
    uwc.ok("pen move at=510,110 pressure=0.3");
    uwc.ok("pen down");
    uwc.ok("pen up");
    uwc.ok("pen press 331");
    uwc.ok("pen release 331");
    assert_eq!(
        m.mouse_log(),
        [
            "motion 10,10",
            "motion 10,10",
            "press 0x110",
            "motion 10,10",
            "release 0x110",
            "motion 10,10",
            "press 0x111",
            "motion 10,10",
            "release 0x111"
        ]
    );
    // Back over P it is told again how the pen is held.
    uwc.ok("pen move at=150,150");
    let log = p.pen_log();
    assert_eq!(log[..3], ["in", "motion 50,50", "frame"]);
    assert!(log.contains(&"tilt 10,-20".into()) && log.contains(&"pressure 19661".into()), "{log:?}");
    assert_eq!(m.mouse_log(), ["leave"]);
    // Another tool (the pen's other end) takes over; taking it away leaves the mouse there.
    uwc.ok("pen in eraser at=150,150");
    let log = p.pen_log().join(" ");
    assert!(log.starts_with("out frame tool type Eraser serial 2 done in"), "{log}");
    uwc.ok("pen out eraser");
    assert_eq!(p.pen_log(), ["out", "frame"]);
    assert_eq!(p.mouse_log(), ["enter 50,50", "leave", "enter 50,50"]);
}

#[test]
fn a_pen_is_a_mouse_for_uwc_itself() {
    let (mut uwc, mut p, mut m) = pen_uwc("pen-uwc", "binds { MouseRight { drag-move; } }");
    let vp = |uwc: &mut Uwc| num(&uwc.state()["monitors"][0]["viewport"]["x"]);
    // Dragging bare canvas pans, also when it comes over a client that knows pens.
    uwc.ok("pen move at=400,400");
    uwc.ok("pen down");
    uwc.ok("pen move at=150,150");
    assert_eq!(vp(&mut uwc), 250.0);
    uwc.ok("pen up");
    uwc.ok("pan -250 -250");
    assert!(!p.pen_log().contains(&"down".into()));
    // A bind takes the press: the pen's button (the right one) moves the window, and the client sees none of it.
    uwc.ok("pen move at=150,150");
    uwc.ok("pen press 331");
    uwc.ok("pen move at=170,200");
    uwc.ok("pen release 331");
    assert_eq!(rect4(&uwc.state(), "P"), (120, 150, 200, 150));
    let log = p.pen_log();
    assert!(!log.iter().any(|e| e.contains("331")), "{log:?}");
    // The window closes in the middle of a stroke: the rest of it is nobody's.
    let mut q = uwc.connect();
    q.tablets();
    let w = q.window("Q", 200, 150);
    let id = win(&uwc.state(), "Q")["id"].clone();
    uwc.ok(&format!("move {id} 520 120"));
    uwc.ok("pen move at=600,200");
    uwc.ok("pen down");
    assert!(q.pen_log().contains(&"down".into()));
    m.mouse_log();
    drop(w);
    drop(q);
    uwc.wait("Q gone", |s| s["windows"].as_array().unwrap().len() == 2);
    uwc.ok("pen move at=610,200");
    uwc.ok("pen up");
    let log = m.mouse_log();
    assert!(!log.iter().any(|e| e.starts_with("press") || e.starts_with("release")), "{log:?}");
    uwc.ok("pen down");
    uwc.ok("pen up");
    let log = m.mouse_log();
    assert_eq!(log.iter().filter(|e| e.contains("0x110")).count(), 2, "the next one is M's: {log:?}");
}

#[test]
fn the_mouse_works_while_a_pen_lies_on_its_tablet() {
    use wl_pointer::ButtonState::{Pressed, Released};
    let (mut uwc, mut p, _m) = pen_uwc("pen-left", "");
    uwc.ok("pen in at=150,150");
    assert!(p.pen_log().contains(&"in".into()));
    let mut mouse = Pointer::new(&uwc);
    // A click without moving first: the client gets the mouse, and the pen is gone from it.
    mouse.p.button(0, 0x110, Pressed);
    mouse.p.button(0, 0x110, Released);
    mouse.p.frame();
    mouse.c.sync();
    assert_eq!(p.mouse_log(), ["enter 50,50", "press 0x110", "release 0x110"]);
    assert_eq!(p.pen_log(), ["out", "frame"]);
    mouse.by(&mut uwc, 5.0, 0.0);
    assert_eq!(p.mouse_log(), ["motion 55,50"]);
    // The pen moves: it is the pen's again. While it is down the mouse does not take it away.
    uwc.ok("pen move at=160,150");
    uwc.ok("pen down");
    mouse.by(&mut uwc, 5.0, 0.0);
    uwc.ok("pen up");
    assert_eq!(p.mouse_log(), ["leave"]);
    let log = p.pen_log().join(" ");
    assert!(
        log.starts_with("in motion 60,50")
            && log.ends_with("down frame motion 65,50 frame motion 65,50 frame up frame motion 65,50 frame"),
        "{log}"
    );
}

#[test]
fn a_pen_drives_menus_title_bars_and_its_own_cursor() {
    let (mut uwc, mut p, mut m) = pen_uwc("pen-menu", "");
    let mut q = uwc.connect();
    let w = q.window("Q", 300, 200);
    q.tablets();
    let id = win(&uwc.state(), "Q")["id"].clone();
    uwc.ok(&format!("move {id} 100 300"));
    let seat = q.bind_seat();
    // A client-side title bar: the client asks to be moved while the pen is down on it.
    uwc.ok("pen move at=150,350");
    uwc.ok("pen down");
    q.sync();
    w.toplevel._move(&seat, 1);
    q.sync();
    uwc.ok("pen move at=250,370");
    uwc.ok("pen up");
    assert_eq!(rect4(&uwc.state(), "Q"), (200, 320, 300, 200));
    assert_eq!(q.pen_log().iter().filter(|e| *e == "down" || *e == "up").count(), 2, "press and release both arrive");
    uwc.ok("pen move at=600,500");
    assert_eq!(rect4(&uwc.state(), "Q"), (200, 320, 300, 200), "and the drag is over");
    // Its own cursor, or none, and only while the pen is there.
    let hidden = |uwc: &mut Uwc| uwc.state()["cursor"]["hidden"] == true;
    uwc.ok("pen move at=300,400");
    q.sync();
    q.app.tools.last().unwrap().set_cursor(0, None, 0, 0);
    q.sync();
    assert!(hidden(&mut uwc));
    uwc.ok("pen move at=600,500");
    assert!(!hidden(&mut uwc));
    q.app.tools.last().unwrap().set_cursor(0, None, 0, 0);
    q.sync();
    assert!(!hidden(&mut uwc), "it has no say elsewhere");
    // A menu: the pen can use it, and touching down anywhere else only closes it.
    let _menu = q.popup(&w, &seat, true);
    p.pen_log();
    m.mouse_log();
    uwc.ok("pen move at=300,400");
    uwc.ok("pen down");
    uwc.ok("pen up");
    q.sync();
    assert!(!q.app.popup_done);
    assert!(q.pen_log().contains(&"down".into()));
    uwc.ok("pen move at=150,150");
    uwc.ok("pen down");
    uwc.ok("pen up");
    q.sync();
    assert!(q.app.popup_done);
    assert!(!p.pen_log().contains(&"down".into()));
    uwc.ok("pen move at=151,150");
    uwc.ok("pen down");
    assert!(p.pen_log().contains(&"down".into()), "the next one is P's");
}

#[test]
fn a_touch_carried_out_of_its_window_keeps_its_place() {
    let (mut uwc, mut p, _m) = pen_uwc("touch-out", "");
    let qh = p.queue.handle();
    let seat: wl_seat::WlSeat = p.globals.bind(&qh, 1..=7, ()).unwrap();
    seat.get_touch(&qh, ());
    p.sync();
    uwc.ok("panto 50 50");
    uwc.ok("zoom 0.5 0 0");
    // P is drawn at 25,25 100x75, M at 225,25.
    uwc.ok("touch down 0 35 45");
    uwc.ok("touch move 0 150 45");
    uwc.ok("touch down 1 240 30"); // on M, but the first finger's window has them all
    uwc.ok("touch move 0 10 10");
    uwc.ok("touch up 0");
    uwc.ok("touch move 1 250 30");
    uwc.ok("touch up 1");
    assert_eq!(
        p.pen_log(),
        ["touch 0 20,40", "move 0 250,40", "touch 1 430,10", "move 0 -30,-30", "lift 0", "move 1 450,10", "lift 1"]
    );
    // The next one starts afresh.
    uwc.ok("touch down 0 125 95");
    uwc.ok("touch up 0");
    uwc.ok("touch down 0 45 45");
    uwc.ok("touch up 0");
    assert_eq!(p.pen_log(), ["touch 0 40,40", "lift 0"]);
}

/// Each monitor's name, place and size.
fn places(s: &Value) -> Vec<(String, i64, i64, i64, i64)> {
    let n = |v: &Value| v.as_i64().unwrap();
    s["monitors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["name"].as_str().unwrap().into(), n(&m["x"]), n(&m["y"]), n(&m["width"]), n(&m["height"])))
        .collect()
}

fn cursor(s: &Value) -> (f64, f64) {
    (num(&s["cursor"]["x"]), num(&s["cursor"]["y"]))
}

fn focused_monitor(s: &Value) -> String {
    s["selmon"].as_str().unwrap().to_string()
}

struct Pointer {
    c: Client,
    p: wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
}

impl Pointer {
    fn new(uwc: &Uwc) -> Pointer {
        let c = uwc.connect();
        let m: wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1 =
            c.globals.bind(&c.queue.handle(), 1..=2, ()).unwrap();
        let p = m.create_virtual_pointer(None, &c.queue.handle(), ());
        Pointer { c, p }
    }

    fn to(&mut self, uwc: &mut Uwc, x: f64, y: f64) {
        let at = cursor(&uwc.state());
        assert_eq!(self.by(uwc, x - at.0, y - at.1), (x, y));
    }

    fn press(&mut self, uwc: &mut Uwc, button: u32, state: wl_pointer::ButtonState) {
        self.p.button(0, button, state);
        self.p.frame();
        self.c.sync();
        uwc.state();
    }

    /// Move by; where the cursor is then.
    fn by(&mut self, uwc: &mut Uwc, dx: f64, dy: f64) -> (f64, f64) {
        self.p.motion(0, dx, dy);
        self.p.frame();
        self.c.sync();
        cursor(&uwc.state())
    }
}

#[test]
fn a_virtual_pointer_for_one_monitor_stays_on_it() {
    let mut uwc = Uwc::start_full(
        "vp-output",
        None,
        &std::env::temp_dir().join(format!("uwc-test-{}-vp-output/state", std::process::id())),
        "1000x600,800x400",
    );
    let c = uwc.connect();
    let qh = c.queue.handle();
    let m: wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1 =
        c.globals.bind(&qh, 2..=2, ()).unwrap();
    let mut to =
        |p: wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1| {
            p.motion_absolute(0, 50, 50, 100, 100);
            p.frame();
            let _ = c.conn.roundtrip();
            cursor(&uwc.state())
        };
    // Halfway over both, and halfway on the second.
    assert_eq!(to(m.create_virtual_pointer(None, &qh, ())), (900.0, 300.0));
    let list = c.globals.contents().clone_list();
    let outputs: Vec<u32> = list.iter().filter(|g| g.interface == "wl_output").map(|g| g.name).collect();
    let second: wl_output::WlOutput = c.globals.registry().bind(outputs[1], 4, &qh, ());
    assert_eq!(to(m.create_virtual_pointer_with_output(None, Some(&second), &qh, ())), (1400.0, 200.0));
}

#[test]
fn monitors_go_where_the_config_puts_them() {
    let mut uwc = Uwc::start_full(
        "mon-config",
        Some("options { hot-zone-delay-ms 0 }\nmonitor \"HEADLESS-1\" { position 0 600 }\nmonitor \"HEADLESS-2\" { position 200 0; scale 2 }"),
        &std::env::temp_dir().join(format!("uwc-test-{}-mon-config/state", std::process::id())),
        "1000x600,1600x1200,500x400",
    );
    let s = uwc.state();
    // The third has no position: right of the rightmost, level with it.
    assert_eq!(
        places(&s),
        [
            ("HEADLESS-1".into(), 0, 600, 1000, 600),
            ("HEADLESS-2".into(), 200, 0, 800, 600),
            ("HEADLESS-3".into(), 1000, 600, 500, 400)
        ]
    );
    // Clients that stitch outputs together (grim, portals) are told the same.
    let a = Arranger::new(&uwc);
    let mut at: Vec<_> = a.state.logical.values().copied().collect();
    at.sort();
    assert_eq!(at, [(0, 600, 1000, 600), (200, 0, 800, 600), (1000, 600, 500, 400)]);
    let mut at: Vec<_> = a.state.geometry.values().copied().collect();
    at.sort();
    assert_eq!(at, [(0, 600), (200, 0), (1000, 600)]);

    // The pointer starts in the middle of the first one, crosses up into the second where there is one,
    // and stops at the edge where there is none.
    let mut p = Pointer::new(&uwc);
    assert_eq!(cursor(&uwc.state()), (500.0, 900.0));
    assert_eq!(p.by(&mut uwc, 0.0, -400.0), (500.0, 500.0));
    assert_eq!(focused_monitor(&uwc.state()), "HEADLESS-2");
    assert_eq!(p.by(&mut uwc, -400.0, 0.0), (200.0, 500.0), "the left edge of the second");
    p.by(&mut uwc, 0.0, 200.0);
    assert_eq!(p.by(&mut uwc, -150.0, 0.0), (50.0, 700.0));
    assert_eq!(p.by(&mut uwc, 0.0, -300.0), (50.0, 600.0), "nothing above the first here");
    assert_eq!(p.by(&mut uwc, 1200.0, 0.0), (1250.0, 600.0));
    assert_eq!(focused_monitor(&uwc.state()), "HEADLESS-3");
    // An absolute device never lands beside the screens.
    p.p.motion_absolute(1, 0, 0, 1000, 1000);
    p.p.frame();
    p.c.sync();
    let c = cursor(&uwc.state());
    assert_eq!(c, (200.0, 0.0), "the top-left corner of the box is on no monitor");
}

#[test]
fn a_client_can_arrange_the_monitors() {
    let mut uwc = Uwc::start_screens("arrange", "1000x600,800x600");
    let mut a = Arranger::new(&uwc);
    assert_eq!((a.head("HEADLESS-1").position, a.head("HEADLESS-2").position), ((0, 0), (1000, 0)));
    let one = Want { name: "HEADLESS-1", ..Want::default() };
    let two = Want { name: "HEADLESS-2", ..Want::default() };

    // The second above the first. The pointer stays where it was on its monitor.
    let mut p = Pointer::new(&uwc);
    p.by(&mut uwc, 100.0, 0.0);
    let heads = a.state.heads.len();
    assert!(a.configure(true, &[Want { at: Some((0, 600)), ..one.clone() }, Want { at: Some((0, 0)), ..two.clone() }]));
    assert_eq!(places(&uwc.state())[1].1, 1000, "a test changes nothing");
    assert!(a.configure(false, &[Want { at: Some((0, 600)), ..one.clone() }, Want { at: Some((0, 0)), ..two.clone() }]));
    a.sync();
    let s = uwc.state();
    assert_eq!(places(&s), [("HEADLESS-1".into(), 0, 600, 1000, 600), ("HEADLESS-2".into(), 0, 0, 800, 600)]);
    assert_eq!((focused_monitor(&s).as_str(), cursor(&s)), ("HEADLESS-1", (600.0, 900.0)));
    assert_eq!((a.head("HEADLESS-1").position, a.head("HEADLESS-2").position), ((0, 600), (0, 0)));
    assert_eq!(a.state.heads.len(), heads, "the same heads, updated");

    // Applying what is there already is no news (kanshi applies again on every `done`).
    let dones = a.state.dones;
    assert!(a.configure(false, &[Want { at: Some((0, 600)), ..one.clone() }, Want { at: Some((0, 0)), ..two.clone() }]));
    a.sync();
    assert_eq!(a.state.dones, dones);

    // Monitors that would overlap are pushed right, also when it is a scale that makes one grow.
    uwc.ok("position HEADLESS-1 0 0");
    uwc.ok("position HEADLESS-2 500 100");
    assert_eq!(places(&uwc.state())[1].1, 1000);
    uwc.ok("scale HEADLESS-1 2");
    let at = places(&uwc.state());
    assert_eq!((at[0].3, at[0].4, at[1].1, at[1].2), (500, 300, 500, 100), "half the size, so there is room");
    // Nonsense is refused.
    assert!(!a.configure(false, &[Want { at: Some((i32::MAX, 0)), ..one.clone() }]));
    assert!(uwc.cmd("position HEADLESS-9 0 0")["error"].as_str().is_some());
    assert!(uwc.cmd("mode HEADLESS-1 640 480")["error"].as_str().is_some());
}

#[test]
fn a_monitor_can_be_turned_off_and_on_again() {
    use zwlr_layer_shell_v1::Layer as L;
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity as K};
    let mut uwc = Uwc::start_screens("mon-off", "1000x600,800x600");
    let mut a = Arranger::new(&uwc);
    let (one, two) = (Want { name: "HEADLESS-1", ..Want::default() }, Want { name: "HEADLESS-2", ..Want::default() });
    let mut c = uwc.connect();
    let _w = c.window("A", 300, 200);
    uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());

    // On the second monitor: the pointer, a view that was panned, a pinned window and a bar.
    let mut p = Pointer::new(&uwc);
    p.by(&mut uwc, 800.0, 0.0);
    assert_eq!(focused_monitor(&uwc.state()), "HEADLESS-2");
    uwc.ok("set view-ms 0");
    uwc.ok("pan 250 40");
    c.layer("bar", L::Top, Anchor::Top | Anchor::Left | Anchor::Right, (0, 30), 30, K::None);
    assert_eq!(num(&uwc.state()["monitors"][1]["work_area"]["y"]), 30.0);

    // Off: its bar is closed, the pointer comes back to a screen, its head stays (disabled).
    assert!(a.configure(false, &[one.clone(), Want { off: true, ..two.clone() }]));
    a.sync();
    c.sync();
    let s = uwc.state();
    assert_eq!(places(&s), [("HEADLESS-1".into(), 0, 0, 1000, 600)]);
    assert_eq!((focused_monitor(&s).as_str(), cursor(&s)), ("HEADLESS-1", (999.0, 300.0)));
    assert_eq!(c.app.layers_closed, 1);
    assert!(!a.head("HEADLESS-2").enabled && a.head("HEADLESS-1").enabled);
    // The last one cannot be turned off.
    assert!(!a.configure(false, &[Want { off: true, ..one.clone() }, Want { off: true, ..two.clone() }]));
    assert!(!a.configure(false, &[Want { off: true, ..one.clone() }]));

    // On again: its view is as it was.
    assert!(a.configure(false, &[one.clone(), two.clone()]));
    a.sync();
    let s = uwc.state();
    assert_eq!(places(&s)[1], ("HEADLESS-2".into(), 1000, 0, 800, 600));
    let vp = &s["monitors"][1]["viewport"];
    assert_eq!((num(&vp["x"]), num(&vp["y"])), (250.0, 40.0));
    assert!(a.head("HEADLESS-2").enabled);
    // Turning off the one before the pointer's keeps the pointer's monitor right.
    p.by(&mut uwc, 100.0, 0.0);
    let s = uwc.state();
    assert_eq!((focused_monitor(&s).as_str(), cursor(&s)), ("HEADLESS-2", (1099.0, 300.0)));
    assert!(a.configure(false, &[Want { off: true, ..one.clone() }, two.clone()]));
    let s = uwc.state();
    assert_eq!((focused_monitor(&s).as_str(), cursor(&s)), ("HEADLESS-2", (99.0, 300.0)));
}

#[test]
fn losing_the_only_monitor_is_survived() {
    let on = "options { view-ms 0 }";
    let mut uwc = Uwc::start("mon-none", Some(on));
    let mut c = uwc.connect();
    let _w = c.window("A", 300, 200);
    uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let mut p = Pointer::new(&uwc);
    uwc.ok("pan 120 0");
    let config = uwc.dir.join("config.kdl");

    // All gone (a monitor that is switched off or unplugged): nothing to show, but everything goes on.
    std::fs::write(&config, format!("{on}\nmonitor \"HEADLESS-1\" {{ off }}")).unwrap();
    uwc.wait("no monitor", |s| s["monitors"].as_array().unwrap().is_empty());
    p.by(&mut uwc, 30.0, 30.0);
    p.p.button(1, 0x110, wayland_client::protocol::wl_pointer::ButtonState::Pressed);
    p.p.button(1, 0x110, wayland_client::protocol::wl_pointer::ButtonState::Released);
    p.p.frame();
    p.c.sync();
    for cmd in ["pan 10 0", "zoom 1.5", "overview", "home", "view 2", "view 1", "tile master-stack", "tile off"] {
        uwc.cmd(cmd);
    }
    let mut c2 = uwc.connect();
    let _b = c2.window("B", 200, 100);
    uwc.wait("B", |s| s["windows"].as_array().unwrap().len() == 2);

    // And back, with its view.
    std::fs::write(&config, on).unwrap();
    let s = uwc.wait("the monitor", |s| s["monitors"].as_array().unwrap().len() == 1);
    assert_eq!(num(&s["monitors"][0]["viewport"]["x"]), 120.0);
    assert_eq!(cursor(&s), (500.0, 300.0));
    assert_eq!(s["windows"].as_array().unwrap().len(), 2);
}

#[test]
fn a_bar_goes_on_the_monitor_it_asks_for() {
    let mut uwc = Uwc::start_screens("mon-bar", "1000x600,800x600");
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let outputs: Vec<u32> =
        c.globals.contents().clone_list().iter().filter(|g| g.interface == "wl_output").map(|g| g.name).collect();
    // The pointer is on the first; the bar wants the second (outputs are announced in order).
    let second: wl_output::WlOutput = c.globals.registry().bind(outputs[1], 4, &qh, ());
    let surface = c.app.compositor.create_surface(&qh, ());
    let l = c.app.layer_shell.get_layer_surface(
        &surface,
        Some(&second),
        zwlr_layer_shell_v1::Layer::Top,
        "bar".into(),
        &qh,
        (),
    );
    use zwlr_layer_surface_v1::Anchor;
    l.set_size(0, 24);
    l.set_anchor(Anchor::Top | Anchor::Left | Anchor::Right);
    l.set_exclusive_zone(24);
    surface.commit();
    c.sync();
    assert_eq!(c.app.layer_size, Some((800, 24)));
    let buf = c.buffer("bar", 800, 24);
    surface.attach(Some(&buf), 0, 0);
    surface.commit();
    c.sync();
    let s = uwc.wait("the bar", |s| num(&s["monitors"][1]["work_area"]["y"]) == 24.0);
    assert_eq!(num(&s["monitors"][0]["work_area"]["y"]), 0.0);
}

// ---- keys -------------------------------------------------------------------------------

// evdev codes
const K_ESC: u32 = 1;
const K_TAB: u32 = 15;
const K_SHIFT: u32 = 42;
const K_ALT: u32 = 56;
const K_LEFT: u32 = 105;
const K_W: u32 = 17;
const K_R: u32 = 19;
const K_A: u32 = 30;
const K_H: u32 = 35;
const K_L: u32 = 38;
const K_SLASH: u32 = 53;
const K_MUTE: u32 = 113;
const K_SUPER: u32 = 125;
const K_CAPS: u32 = 58;
const K_NUM: u32 = 69;

impl Uwc {
    fn tap(&mut self, code: u32) {
        self.ok(&format!("key down {code}"));
        self.ok(&format!("key up {code}"));
    }

    fn view_x(&mut self) -> f64 {
        self.state()["monitors"][0]["viewport"]["x"].as_f64().unwrap()
    }

    /// The tags in view, 1 to 9.
    fn viewed(&mut self) -> Vec<u64> {
        let s = self.state();
        let tags = s["monitors"][0]["tags"].as_array().unwrap();
        tags.iter().filter(|t| t["active"] == true).map(|t| t["n"].as_u64().unwrap()).collect()
    }
}

#[test]
fn a_held_key_repeats_its_bind_until_it_is_let_go() {
    let mut uwc = Uwc::start(
        "repeat",
        Some(
            "options { view-ms 0 }\ninput { keyboard { repeat-rate 100\n repeat-delay 60 } }\nbinds {
                Mod+H { pan-view \"left\"; }\n Mod+L repeat=false { pan-view \"right\"; }\n Mod+W { view-tag 2; } }",
        ),
    );
    uwc.ok(&format!("key down {K_SUPER}"));
    uwc.ok(&format!("key down {K_H}"));
    uwc.wait("a few repeats", |s| s["monitors"][0]["viewport"]["x"].as_f64().unwrap() <= -800.0);
    uwc.ok(&format!("key up {K_H}"));
    let x = uwc.view_x();
    let settle = || std::thread::sleep(Duration::from_millis(150));
    settle();
    assert_eq!(uwc.view_x(), x, "it stops with the key");
    // Letting go of the modifier ends it as well: H alone is not the bind.
    uwc.ok(&format!("key down {K_H}"));
    uwc.ok(&format!("key up {K_SUPER}"));
    let x = uwc.view_x();
    settle();
    assert_eq!(uwc.view_x(), x);
    uwc.ok(&format!("key up {K_H}"));
    // One that says not to repeat, and an action that does not by itself.
    uwc.ok(&format!("key down {K_SUPER}"));
    uwc.ok(&format!("key down {K_L}"));
    settle();
    assert_eq!(uwc.view_x(), x + 200.0);
    uwc.ok(&format!("key up {K_L}"));
    uwc.ok(&format!("key down {K_W}"));
    uwc.ok("view 1");
    settle();
    assert_eq!(uwc.viewed(), [1], "view-tag ran once");
}

#[test]
fn marked_binds_work_on_a_locked_screen() {
    let log = std::env::temp_dir().join(format!("uwc-test-{}-locked-binds.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let bind = |key: &str, prop: &str| format!("{key} {prop} {{ spawn-sh \"echo {key} >> {}\"; }}\n", log.display());
    let config = format!("binds {{ {}{} }}", bind("XF86AudioMute", "allow-when-locked=true"), bind("A", ""));
    let mut uwc = Uwc::start("locked-binds", Some(&config));
    let mut c = uwc.connect();
    let _w = c.window("A", 300, 200);
    let output = c.bind_output();
    let _lock = c.lock(&output);
    c.wait_lock("locked");
    uwc.tap(K_A);
    uwc.tap(K_MUTE);
    let start = Instant::now();
    let read = || std::fs::read_to_string(&log).unwrap_or_default();
    while read().is_empty() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(50));
    let got = read();
    let _ = std::fs::remove_file(&log);
    assert_eq!(got, "XF86AudioMute\n", "and the other bind does not");
}

#[test]
fn the_pointer_goes_into_the_window_the_keyboard_picked() {
    let mut uwc = Uwc::start_full(
        "warp",
        Some("options { view-ms 200; open-ms 0; move-ms 0; hot-zone-delay-ms 0; }"),
        &std::env::temp_dir().join(format!("uwc-test-{}-warp/state", std::process::id())),
        "1000x600,800x600",
    );
    let mut c = uwc.connect();
    let _w = c.window("A", 300, 200);
    uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let id = win(&uwc.state(), "A")["id"].clone();
    let over = |uwc: &mut Uwc, what: &str| {
        let s = uwc.wait(what, |s| s["cursor"]["under"] == format!("window:{id}"));
        let (c, w) = (cursor(&s), &win(&s, "A"));
        let m = s["monitors"].as_array().unwrap().iter().find(|m| m["name"] == s["selmon"]).unwrap().clone();
        let (z, v) = (num(&m["viewport"]["zoom"]), &m["viewport"]);
        // Its middle, on the monitor in use.
        let mid = |p: &str, l: &str| num(&m[p]) + (num(&w[p]) + num(&w[l]) / 2.0 - num(&v[p])) * z;
        let off = (c.0 - mid("x", "width")).hypot(c.1 - mid("y", "height"));
        assert!(off < 2.0, "{what}: {c:?} {w} {m}");
    };
    // The view glides there, so the window is not where it will be yet.
    uwc.ok("panto 5000 3000");
    uwc.ok(&format!("focus {id}"));
    over(&mut uwc, "out of view");
    // The second monitor has a view and a place of its own.
    let mut p = Pointer::new(&uwc);
    p.to(&mut uwc, 1400.0, 300.0);
    uwc.ok("panto -4000 700");
    uwc.ok(&format!("move {id} 9000 9000"));
    uwc.ok(&format!("focus {id}"));
    over(&mut uwc, "on the second monitor");
    assert!(cursor(&uwc.state()).0 >= 1000.0);
}

#[test]
fn alt_tab_goes_through_the_windows_as_they_were_used() {
    let config = "binds { Alt+Tab { switch-windows; }\n Mod+Tab { view-previous; }\n Alt+Shift+Q { close-window; } }";
    let mut uwc = Uwc::start("switcher", Some(config));
    let mut c = uwc.connect();
    c.keyboard();
    uwc.ok("view 3");
    let _d = c.window("D", 200, 100);
    uwc.wait("D", |s| s["windows"].as_array().unwrap().len() == 1);
    uwc.ok("view 1");
    let w: Vec<Window> = ["A", "B", "C"].iter().map(|t| c.window(t, 200, 100)).collect();
    let s = uwc.wait("four", |s| s["windows"].as_array().unwrap().len() == 4);
    let id = |t: &str| win(&s, t)["id"].as_u64().unwrap();
    // Last used first: B, A, C, and D on tag 3.
    for t in ["C", "A", "B"] {
        uwc.ok(&format!("focus {}", id(t)));
    }
    let focused = |uwc: &mut Uwc| {
        let s = uwc.state();
        let w = s["windows"].as_array().unwrap().iter().find(|w| w["focused"] == true);
        w.map(|w| w["title"].as_str().unwrap().to_string()).unwrap_or_default()
    };
    let up = |uwc: &mut Uwc| uwc.state()["switcher"].clone();
    let picked = |uwc: &mut Uwc| up(uwc)["selected"].as_u64().unwrap_or(0);
    let alt = |uwc: &mut Uwc, down: bool| uwc.ok(&format!("key {} {K_ALT}", if down { "down" } else { "up" }));

    // A tap: the one before, and back again.
    for want in ["A", "B"] {
        alt(&mut uwc, true);
        uwc.tap(K_TAB);
        assert_eq!(focused(&mut uwc), if want == "A" { "B" } else { "A" }, "nothing moves while Alt is held");
        alt(&mut uwc, false);
        assert_eq!((focused(&mut uwc).as_str(), up(&mut uwc)), (want, Value::Null));
    }

    // Through them all and round, with Shift the other way, and the arrows.
    alt(&mut uwc, true);
    uwc.tap(K_TAB);
    let order = [id("B"), id("A"), id("C"), id("D")];
    assert_eq!(up(&mut uwc)["windows"], serde_json::json!(order));
    for want in [2, 3, 0, 1] {
        uwc.tap(K_TAB);
        assert_eq!(picked(&mut uwc), order[want]);
    }
    uwc.ok(&format!("key down {K_SHIFT}"));
    uwc.tap(K_TAB);
    uwc.ok(&format!("key up {K_SHIFT}"));
    assert_eq!(picked(&mut uwc), order[0]);
    uwc.tap(K_LEFT);
    assert_eq!(picked(&mut uwc), order[3]);
    // Other keys do nothing, not even their binds; a window that goes away is taken out.
    uwc.tap(K_W);
    w[2].toplevel.destroy();
    w[2].xdg.destroy();
    w[2].surface.destroy();
    c.sync();
    uwc.wait("C gone", |s| s["windows"].as_array().unwrap().len() == 3);
    assert_eq!(up(&mut uwc)["windows"], serde_json::json!([id("B"), id("A"), id("D")]));
    assert_eq!(picked(&mut uwc), id("D"));
    // To a window on another tag.
    alt(&mut uwc, false);
    assert_eq!(focused(&mut uwc), "D");
    assert_eq!(uwc.state()["monitors"][0]["tags"][2]["active"], true);

    // Escape stays; also when Alt is let go after it.
    alt(&mut uwc, true);
    uwc.tap(K_TAB);
    uwc.tap(K_ESC);
    assert_eq!(up(&mut uwc), Value::Null);
    alt(&mut uwc, false);
    assert_eq!(focused(&mut uwc), "D");

    // Only this tag: there is nowhere to go.
    uwc.ok("set switcher-windows \"tag\"");
    alt(&mut uwc, true);
    uwc.tap(K_TAB);
    assert_eq!(up(&mut uwc), Value::Null);
    alt(&mut uwc, false);
}

#[test]
fn one_key_starts_a_program_and_brings_and_hides_its_window() {
    let log = std::env::temp_dir().join(format!("uwc-test-{}-toggle-app.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let config = format!(
        "options {{ view-ms 0; move-ms 0; open-ms 0; }}\nbinds {{ A {{ toggle-app \"no*s\" \"sh\" \"-c\" \"echo go >> {}\"; }} }}",
        log.display()
    );
    let mut uwc = Uwc::start("toggle-app", Some(&config));
    let mut c = uwc.connect();
    let _o = c.window("other", 300, 200);
    uwc.wait("other", |s| s["windows"].as_array().unwrap().len() == 1);
    // Twice while it is still starting is once.
    uwc.tap(K_A);
    uwc.tap(K_A);
    let start = Instant::now();
    let read = || std::fs::read_to_string(&log).unwrap_or_default();
    while read().is_empty() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let w = c.window("Notes", 400, 200);
    w.toplevel.set_app_id("notes".into());
    c.sync();
    uwc.wait("notes", |s| s["windows"].as_array().unwrap().iter().any(|w| w["app_id"] == "notes"));
    let notes = |uwc: &mut Uwc| win(&uwc.state(), "Notes").clone();
    let id = notes(&mut uwc)["id"].as_u64().unwrap();
    let hidden = |uwc: &mut Uwc| (notes(uwc)["minimized"] == true, notes(uwc)["focused"] == true);
    assert_eq!(hidden(&mut uwc), (false, true));
    uwc.tap(K_A);
    assert_eq!(hidden(&mut uwc), (true, false));
    // Back on another tag, with the view somewhere else: it comes there, the view stays.
    uwc.ok("view 2");
    uwc.ok("panto 7000 -3000");
    uwc.ok("zoom 0.5 0 0");
    uwc.tap(K_A);
    let n = notes(&mut uwc);
    assert_eq!((hidden(&mut uwc), &n["tags"]), ((false, true), &2.into()));
    let v = uwc.state()["monitors"][0]["viewport"].clone();
    assert_eq!((num(&v["x"]), num(&v["y"])), (7000.0, -3000.0));
    // 2000x1200 of canvas is in view.
    assert_eq!((num(&n["x"]), num(&n["y"])), (7000.0 + 1000.0 - 200.0, -3000.0 + 600.0 - 100.0));
    // In view but without the keyboard, it only gets that. (`focus` goes to the other one's tag.)
    uwc.ok(&format!("move {id} 7100 -2900"));
    let other = win(&uwc.state(), "other")["id"].as_u64().unwrap();
    uwc.ok(&format!("focus {other}"));
    assert_eq!(uwc.state()["monitors"][0]["tags"][0]["active"], true);
    uwc.ok("toggleview 2");
    uwc.ok("panto 7000 -3000");
    assert_eq!(hidden(&mut uwc), (false, false));
    uwc.tap(K_A);
    let n = notes(&mut uwc);
    assert_eq!((hidden(&mut uwc), num(&n["x"])), ((false, true), 7100.0));

    // The same over IPC for any window, and to a tag.
    uwc.ok("view 2");
    uwc.ok(&format!("summon {other}"));
    let o = win(&uwc.state(), "other").clone();
    assert_eq!((&o["focused"], &o["tags"]), (&true.into(), &2.into()));
    uwc.ok(&format!("send {other} 5"));
    let s = uwc.state();
    assert_eq!(win(&s, "other")["tags"], 16);
    assert_eq!(win(&s, "Notes")["focused"], true, "the next one has the keyboard");
    let got = read();
    let _ = std::fs::remove_file(&log);
    assert_eq!(got, "go\n");
}

#[test]
fn windows_that_lie_together_are_dragged_together() {
    let config = "options { view-ms 0; move-ms 0; open-ms 0; snap-distance 8; }\nbinds { MouseLeft { drag-move-group; }\n MouseMiddle { drag-move; }\n A { move-group \"right\"; } }";
    let mut uwc = Uwc::start("group", Some(config));
    let mut c = uwc.connect();
    let _w: Vec<Window> = ["A", "B", "C", "D"].iter().map(|t| c.window(t, 100, 100)).collect();
    let s = uwc.wait("four", |s| s["windows"].as_array().unwrap().len() == 4);
    let id = |t: &str| win(&s, t)["id"].as_u64().unwrap();
    uwc.ok("panto 0 0");
    let lay = |uwc: &mut Uwc| {
        // A, B next to it, C below B, D on its own.
        for (t, x, y) in [("A", 100, 100), ("B", 212, 100), ("C", 212, 212), ("D", 600, 400)] {
            uwc.ok(&format!("move {} {x} {y}", id(t)));
        }
    };
    let at = |uwc: &mut Uwc| {
        let s = uwc.state();
        ["A", "B", "C", "D"].map(|t| (num(&win(&s, t)["x"]) as i32, num(&win(&s, t)["y"]) as i32))
    };
    lay(&mut uwc);
    pointer_drag(&mut c, 0x110, (150, 150), (190, 250));
    assert_eq!(at(&mut uwc), [(140, 200), (252, 200), (252, 312), (600, 400)]);
    // Just the one, with the other bind.
    lay(&mut uwc);
    pointer_drag(&mut c, 0x112, (150, 150), (150, 450));
    assert_eq!(at(&mut uwc), [(100, 400), (212, 100), (212, 212), (600, 400)]);
    // With keys.
    lay(&mut uwc);
    uwc.ok(&format!("focus {}", id("C")));
    uwc.tap(K_A);
    assert_eq!(at(&mut uwc), [(150, 100), (262, 100), (262, 212), (600, 400)]);
}

#[test]
fn scrolling_runs_binds_and_zooms_with_mod() {
    use wayland_client::protocol::wl_pointer::{Axis, AxisSource};
    let config = "options { view-ms 0; zoom-scroll 1.5; }\nbinds { Mod+Shift+WheelDown { cycle-tag \"next\"; }\n Mod+Shift+WheelUp { cycle-tag \"previous\" \"used\"; } }";
    let mut uwc = Uwc::start("wheel", Some(config));
    let mut c = uwc.connect();
    let _w = c.window("A", 200, 200);
    let mut p = Pointer::new(&uwc);
    let mut scroll = |source: AxisSource, axis: Axis, values: &[f64]| {
        for v in values {
            p.p.axis_source(source);
            p.p.axis(1, axis, *v);
            p.p.frame();
        }
        p.c.sync();
    };
    let tag = |uwc: &mut Uwc| {
        let s = uwc.state();
        let tags = s["monitors"][0]["tags"].as_array().unwrap().clone();
        tags.iter().position(|t| t["active"] == true).unwrap() + 1
    };
    uwc.ok(&format!("key down {K_SUPER}"));
    uwc.ok(&format!("key down {K_SHIFT}"));
    scroll(AxisSource::Wheel, Axis::VerticalScroll, &[15.0]);
    assert_eq!(tag(&mut uwc), 2);
    scroll(AxisSource::Wheel, Axis::VerticalScroll, &[15.0, 15.0]);
    assert_eq!(tag(&mut uwc), 4);
    // Fingers: slower, and a slanted line still counts.
    scroll(AxisSource::Finger, Axis::VerticalScroll, &[20.0, 20.0]);
    assert_eq!(tag(&mut uwc), 4);
    scroll(AxisSource::Finger, Axis::VerticalScroll, &[20.0]);
    assert_eq!(tag(&mut uwc), 5);
    // Back past the tags without windows, and no further when there is no other.
    scroll(AxisSource::Wheel, Axis::VerticalScroll, &[-15.0]);
    assert_eq!(tag(&mut uwc), 1);
    scroll(AxisSource::Wheel, Axis::VerticalScroll, &[-15.0]);
    assert_eq!(tag(&mut uwc), 1);
    let zoom = |uwc: &mut Uwc| num(&uwc.state()["monitors"][0]["viewport"]["zoom"]);
    assert_eq!(zoom(&mut uwc), 1.0, "none of it zoomed");
    // Mod alone has no bind: it zooms.
    uwc.ok(&format!("key up {K_SHIFT}"));
    scroll(AxisSource::Wheel, Axis::VerticalScroll, &[-15.0]);
    assert!((zoom(&mut uwc) - 1.5).abs() < 1e-6);
    uwc.ok(&format!("key up {K_SUPER}"));
    scroll(AxisSource::Wheel, Axis::VerticalScroll, &[-15.0]);
    assert!((zoom(&mut uwc) - 1.5).abs() < 1e-6, "without Mod it is the app's");
}

#[test]
fn startup_commands_and_lid_hooks_run_with_the_environment_of_the_config() {
    let log = std::env::temp_dir().join(format!("uwc-test-{}-startup.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let l = log.display();
    let config = format!(
        "startup {{\n view-tag 3\n spawn-sh \"echo start $MY_VAR ${{SHLVL_GONE-none}} >> {l}\"\n}}
         environment {{\n MY_VAR \"some value\"\n SHLVL_GONE null\n}}
         hooks {{\n lid-close \"echo $UWC_EVENT $MY_VAR >> {l}\"\n tablet-mode-off \"echo $UWC_EVENT >> {l}\"\n}}"
    );
    let mut uwc = Uwc::start("startup", Some(&config));
    let s = uwc.state();
    assert!(s["config_error"].is_null(), "{}", s["config_error"]);
    assert_eq!(s["monitors"][0]["tags"][2]["active"], true);
    let wait_for = |want: &str| {
        let start = Instant::now();
        loop {
            let have = std::fs::read_to_string(&log).unwrap_or_default();
            if have.lines().any(|l| l == want) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "waiting for {want:?}, have:\n{have}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait_for("start some value none");
    uwc.ok("switch lid on");
    wait_for("lid-close some value");
    uwc.ok("switch lid off"); // no hook for it
    uwc.ok("switch tablet-mode off");
    wait_for("tablet-mode-off");
    let _ = std::fs::remove_file(&log);
    assert!(uwc.cmd("switch lid").to_string().contains("on|off"));
}

/// Not a test: the program that `a_program_takes_the_place_of_its_terminal` starts, so that it is a process of its
/// own with that test above it. Its window stays until stdin closes.
#[test]
#[ignore = "a helper of another test"]
fn helper_program() {
    let Some(dir) = std::env::var_os("UWC_TEST_HELPER") else { return };
    let mut c = Client::new(std::path::Path::new(&dir), &std::env::var("WAYLAND_DISPLAY").unwrap());
    let _w = c.window("Program", 300, 100);
    let _ = std::io::Read::read(&mut std::io::stdin(), &mut [0]);
}

#[test]
fn a_program_takes_the_place_of_its_terminal() {
    let config = "options { view-ms 0; move-ms 0; open-ms 0; close-ms 0; tile-gap 0 }
        rule { match title=\"Term*\"; swallow true }";
    let mut uwc = Uwc::start("swallow", Some(config));
    let mut c = uwc.connect();
    let _w: Vec<Window> = ["Other", "Term 1", "Term 2"].iter().map(|t| c.window(t, 500, 300)).collect();
    let s = uwc.wait("three", |s| s["windows"].as_array().unwrap().len() == 3);
    let id = |t: &str| win(&s, t)["id"].as_u64().unwrap();
    let (dir, display) = (uwc.dir.clone(), uwc.display.clone());
    let program = |uwc: &mut Uwc| {
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "helper_program"])
            .env("UWC_TEST_HELPER", &dir)
            .env("WAYLAND_DISPLAY", &display)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        uwc.wait("the program", |s| {
            s["windows"].as_array().unwrap().iter().any(|w| w["title"] == "Program" && w["focused"] == true)
        });
        child
    };
    let end = |uwc: &mut Uwc, mut child: Child| {
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        uwc.wait("its end", |s| s["windows"].as_array().unwrap().iter().all(|w| w["title"] != "Program"));
    };
    let at = |s: &Value, t: &str| (num(&win(s, t)["x"]), num(&win(s, t)["y"]));

    // Both terminals are of this process: the one used last is it.
    uwc.ok(&format!("move {} 3000 2000", id("Term 1")));
    uwc.ok(&format!("focus {}", id("Term 1")));
    let p = program(&mut uwc);
    let s = uwc.state();
    let its = win(&s, "Program")["id"].clone();
    assert_eq!((&win(&s, "Term 1")["minimized"], &win(&s, "Term 1")["swallowed_by"]), (&true.into(), &its));
    assert_eq!((&win(&s, "Term 2")["minimized"], &win(&s, "Other")["minimized"]), (&false.into(), &false.into()));
    assert_eq!(at(&s, "Program"), (3000.0 + 100.0, 2000.0 + 100.0), "in the middle of it");
    // It comes back where the program was last, with the keyboard.
    uwc.ok(&format!("move {its} 4100 100"));
    end(&mut uwc, p);
    let s = uwc.state();
    assert_eq!((&win(&s, "Term 1")["minimized"], &win(&s, "Term 1")["focused"]), (&false.into(), &true.into()));
    assert!(win(&s, "Term 1")["swallowed_by"].is_null());
    assert_eq!(at(&s, "Term 1"), (4000.0, 0.0));

    // In a layout it takes the slot, and gives it back.
    uwc.ok("panto 0 0");
    uwc.ok(&format!("focus {}", id("Term 2")));
    uwc.ok("tile columns");
    let before = uwc.state();
    let p = program(&mut uwc);
    assert_eq!(at(&uwc.state(), "Program"), at(&before, "Term 2"));
    assert_eq!(at(&uwc.state(), "Term 1"), at(&before, "Term 1"));
    // Bringing the terminal back early ends it: both are there then.
    uwc.ok(&format!("restore {}", id("Term 2")));
    let s = uwc.state();
    assert!(win(&s, "Term 2")["swallowed_by"].is_null() && win(&s, "Program")["minimized"] == false);
    end(&mut uwc, p);
    assert_eq!(win(&uwc.state(), "Term 2")["minimized"], false);

    // Not when its own rule says so.
    uwc.ok("rule { match title=\"Program\"; open { swallow false } }");
    let p = program(&mut uwc);
    assert_eq!(uwc.state()["windows"].as_array().unwrap().iter().filter(|w| w["minimized"] == true).count(), 0);
    end(&mut uwc, p);
}

#[test]
fn the_binds_can_be_listed() {
    let config = r#"options { mod-key "Alt" }
binds {
    Mod+T title="Terminal" { spawn "foot" "-e" "htop"; }
    Mod+MouseLeft title="Drag" { drag-move; }
    Mod+X { nonsense; }
}
mode "resize" { H { resize-window "left"; } }"#;
    let mut uwc = Uwc::start("binds", Some(config));
    let got = uwc.cmd("binds")["binds"].clone();
    let line = |mode: Value, keys: &str, action: &str, title: Value| serde_json::json!({"mode": mode, "keys": keys, "on_release": false, "action": action, "title": title});
    assert_eq!(
        got,
        serde_json::json!([
            line(Value::Null, "Alt+T", "spawn foot -e htop", "Terminal".into()),
            line(Value::Null, "Alt+MouseLeft", "drag-move", "Drag".into()),
            line("resize".into(), "H", "resize-window left", Value::Null),
        ]),
        "the ones that work"
    );
}

#[test]
fn the_pointer_gets_out_of_the_way() {
    let config = "options { cursor-hide-typing true; }\nbinds { Mod+W { view-tag 1; } }";
    let mut uwc = Uwc::start("cursor-hide", Some(config));
    let mut c = uwc.connect();
    let _w = c.window("A", 300, 200);
    uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let mut p = Pointer::new(&uwc);
    let hidden = |uwc: &mut Uwc| uwc.state()["cursor"]["hidden"] == true;
    p.by(&mut uwc, 5.0, 0.0);
    assert!(!hidden(&mut uwc));
    // uwc's own keys and modifiers are not typing.
    uwc.ok(&format!("key down {K_SUPER}"));
    uwc.tap(K_W);
    uwc.ok(&format!("key up {K_SUPER}"));
    assert!(!hidden(&mut uwc));
    uwc.tap(K_A);
    assert!(hidden(&mut uwc));
    assert_eq!(uwc.state()["cursor"].get("shape"), None);
    p.by(&mut uwc, 5.0, 0.0);
    assert!(!hidden(&mut uwc), "using the pointer brings it back");
    uwc.ok("touch down 0 100 100");
    uwc.ok("touch up 0");
    assert!(hidden(&mut uwc), "a finger is a pointer of its own");

    // After a while without use, but not while something is being dragged.
    uwc.ok("set cursor-hide-ms 200");
    p.by(&mut uwc, 5.0, 0.0);
    assert!(!hidden(&mut uwc));
    uwc.wait("the pointer to go", |s| s["cursor"]["hidden"] == true);
    p.by(&mut uwc, 5.0, 0.0);
    p.press(&mut uwc, 0x110, wl_pointer::ButtonState::Pressed);
    std::thread::sleep(Duration::from_millis(500));
    assert!(!hidden(&mut uwc));
    p.press(&mut uwc, 0x110, wl_pointer::ButtonState::Released);
    uwc.wait("the pointer to go", |s| s["cursor"]["hidden"] == true);
}

#[test]
fn a_key_mode_takes_plain_keys_until_it_is_left() {
    let config =
        "options { open-ms 0\n move-ms 0 }\nbinds { Mod+R { enter-mode \"resize\"; }\n Mod+W { view-tag 2; } }";
    let mut uwc = Uwc::start("modes", Some(config));
    let mut c = uwc.connect();
    c.keyboard();
    let mut w = c.window("A", 300, 200);
    c.key_log();
    let mode = |uwc: &mut Uwc| uwc.state()["key_mode"].clone();
    let enter = |uwc: &mut Uwc| {
        uwc.ok(&format!("key down {K_SUPER}"));
        uwc.tap(K_R);
        uwc.ok(&format!("key up {K_SUPER}"));
    };
    enter(&mut uwc);
    assert_eq!(mode(&mut uwc), "resize");
    // The modifier is the client's business, or it would think Super is still down later.
    assert_eq!(c.key_log(), ["down 125", "mods 0x40", "up 125", "mods 0x0"]);
    uwc.tap(K_L);
    uwc.tap(K_A);
    c.follow_configure("A", &mut w);
    uwc.wait("a wider window", |s| rect4(s, "A").2 == 350);
    assert_eq!(c.key_log(), [""; 0], "no key reaches the client, bound or not");
    // The usual binds go on working, and leave the mode alone.
    uwc.ok(&format!("key down {K_SUPER}"));
    uwc.tap(K_W);
    assert_eq!(uwc.viewed(), [2]);
    uwc.ok("view 1");
    uwc.ok(&format!("key up {K_SUPER}"));
    assert_eq!(mode(&mut uwc), "resize");
    c.key_log();
    uwc.tap(K_ESC);
    assert_eq!(mode(&mut uwc), Value::Null);
    uwc.tap(K_A);
    assert_eq!(c.key_log(), ["down 30", "up 30"], "Escape was the mode's, A is the client's again");
    // The same bind again leaves it too.
    enter(&mut uwc);
    enter(&mut uwc);
    assert_eq!(mode(&mut uwc), Value::Null);
}

#[test]
fn a_client_learns_of_every_key_it_saw_pressed_being_released() {
    let mut uwc = Uwc::start("key-releases", None);
    let mut c = uwc.connect();
    c.keyboard();
    let _w = c.window("A", 300, 200);
    c.key_log();
    // Super+slash opens the window labels; Super is let go while they take the keys.
    uwc.ok(&format!("key down {K_SUPER}"));
    uwc.tap(K_SLASH);
    uwc.ok(&format!("key up {K_SUPER}"));
    assert_eq!(uwc.state()["hints"], true);
    uwc.tap(K_ESC);
    assert_eq!(uwc.state()["hints"], false);
    assert_eq!(c.key_log(), ["down 125", "mods 0x40", "up 125", "mods 0x0"]);
}

// ---- resizing by a corner -----------------------------------------------------------------

#[test]
fn a_window_is_resized_from_the_corner_or_edge_that_is_dragged() {
    use wl_pointer::ButtonState::{Pressed, Released};
    let mut uwc = Uwc::start(
        "resize-corners",
        Some("options { open-ms 0\n move-ms 0\n view-ms 0 }\nbinds { MouseRight { drag-resize; } }"),
    );
    let mut c = uwc.connect();
    let mut w = c.window("A", 300, 200);
    let id = win(&uwc.state(), "A")["id"].clone();
    uwc.ok(&format!("move {id} 100 100"));
    let shape = |uwc: &mut Uwc| uwc.state()["cursor"]["shape"].clone();
    let mut mouse = Pointer::new(&uwc);
    // By the top left corner: the bottom right one (400,300) stays.
    mouse.to(&mut uwc, 120.0, 120.0);
    mouse.press(&mut uwc, 0x111, Pressed);
    assert_eq!(shape(&mut uwc), "nw-resize");
    mouse.by(&mut uwc, -50.0, -30.0);
    assert_eq!(rect4(&uwc.state(), "A"), (100, 100, 300, 200), "nothing moves before the client draws");
    c.follow_configure("A", &mut w);
    assert_eq!(rect4(&uwc.state(), "A"), (50, 70, 350, 230));
    // The client draws smaller than it was asked to (a terminal: whole cells only).
    mouse.by(&mut uwc, -20.0, -20.0);
    mouse.press(&mut uwc, 0x111, Released);
    assert_eq!(shape(&mut uwc), "default");
    c.sync();
    assert_eq!(c.app.asked.take(), Some((370, 250)));
    c.redraw("A", &mut w, 365, 245);
    assert_eq!(rect4(&uwc.state(), "A"), (35, 55, 365, 245), "drawn after the button was let go");
    // The resize is over: from now on a size the client picks itself grows to the right and down.
    c.redraw("A", &mut w, 300, 200);
    assert_eq!(rect4(&uwc.state(), "A"), (35, 55, 300, 200));

    // Zoomed and scaled, by the top right corner: 10 screen px are 10 of the window's at 2 x 0.5.
    uwc.ok(&format!("move {id} 100 100"));
    uwc.ok(&format!("window-scale {id} 0.5"));
    uwc.ok("zoom 2 0 0");
    let r = rect4(&uwc.state(), "A");
    assert_eq!(r, (175, 150, 300, 200), "150x100 on the canvas");
    mouse.to(&mut uwc, 640.0, 310.0);
    mouse.press(&mut uwc, 0x111, Pressed);
    assert_eq!(shape(&mut uwc), "ne-resize");
    mouse.by(&mut uwc, 40.0, -20.0);
    mouse.press(&mut uwc, 0x111, Released);
    c.follow_configure("A", &mut w);
    assert_eq!(rect4(&uwc.state(), "A"), (175, 140, 340, 220), "the bottom stays at 250");
}

#[test]
fn a_client_that_asks_to_be_resized_gets_the_edge_it_named() {
    use wl_pointer::ButtonState::{Pressed, Released};
    let mut uwc = Uwc::start("resize-asked", Some("options { open-ms 0\n move-ms 0\n view-ms 0 }"));
    let mut c = uwc.connect();
    let mut w = c.window("A", 300, 200);
    let seat = c.bind_seat();
    let id = win(&uwc.state(), "A")["id"].clone();
    uwc.ok(&format!("move {id} 100 100"));
    uwc.ok(&format!("pin {id}"));
    let mut mouse = Pointer::new(&uwc);
    mouse.to(&mut uwc, 102.0, 250.0);
    mouse.press(&mut uwc, 0x110, Pressed);
    c.sync();
    w.toplevel.resize(&seat, 1, xdg_toplevel::ResizeEdge::Left);
    c.sync();
    assert_eq!(uwc.state()["cursor"]["shape"], "w-resize");
    mouse.by(&mut uwc, -30.0, 40.0);
    c.follow_configure("A", &mut w);
    mouse.press(&mut uwc, 0x110, Released);
    c.sync();
    // Only the left side moved, and a pinned window keeps its other side on the screen.
    assert_eq!(rect4(&uwc.state(), "A"), (70, 100, 330, 200));
}

// ---- maximizing ---------------------------------------------------------------------------

const STILL: &str = "options { open-ms 0\n move-ms 0\n view-ms 0 }\n";

fn top_bar(c: &mut Client, height: u32) -> Layer {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    let anchor = Anchor::Top | Anchor::Left | Anchor::Right;
    c.layer("bar", zwlr_layer_shell_v1::Layer::Top, anchor, (0, height), height as i32, KeyboardInteractivity::None)
}

#[test]
fn a_maximized_window_fills_the_view_under_the_bar_and_goes_back() {
    let mut uwc = Uwc::start("maximize", Some(STILL));
    let mut c = uwc.connect();
    let mut w = c.window("A", 300, 200);
    let id = win(&uwc.state(), "A")["id"].clone();
    uwc.ok(&format!("move {id} 100 100"));
    let maximized = |uwc: &mut Uwc| win(&uwc.state(), "A")["maximized"] == true;
    // 1000x600, minus its own 2 px border on every side.
    w.toplevel.set_maximized();
    c.follow_configure("A", &mut w);
    assert_eq!(rect4(&uwc.state(), "A"), (2, 2, 996, 596));
    assert!(maximized(&mut uwc));
    // A bar comes: there is less room now.
    let mut b = uwc.connect();
    let bar = top_bar(&mut b, 40);
    c.follow_configure("A", &mut w);
    assert_eq!(rect4(&uwc.state(), "A"), (2, 42, 996, 556));
    // The view goes elsewhere: the window is on the canvas and stays there, whatever the bar does.
    uwc.ok("pan 500 0");
    drop(bar);
    drop(b);
    uwc.wait("the bar to go", |s| s["monitors"][0]["work_area"]["height"] == 600);
    c.follow_configure("A", &mut w);
    assert_eq!(rect4(&uwc.state(), "A"), (2, 42, 996, 556));
    uwc.ok("home");
    w.toplevel.unset_maximized();
    c.follow_configure("A", &mut w);
    assert_eq!(rect4(&uwc.state(), "A"), (100, 100, 300, 200), "back where it was");
    assert!(!maximized(&mut uwc));

    // Zoomed out, what the screen shows is bigger. And a gap around it.
    uwc.ok("set maximize-gap 8");
    uwc.ok("zoom 0.5 0 0");
    uwc.ok(&format!("maximize {id}"));
    c.follow_configure("A", &mut w);
    assert_eq!(rect4(&uwc.state(), "A"), (10, 10, 1980, 1180));
    // A script (or a key) that moves it makes it an ordinary window, as big as it is.
    uwc.ok(&format!("move {id} 50 60"));
    assert!(!maximized(&mut uwc));
    assert_eq!(rect4(&uwc.state(), "A"), (50, 60, 1980, 1180));
    // Pinned ones fill the screen, whatever the zoom (10,10 on it is 20,20 on the canvas now).
    uwc.ok(&format!("pin {id}"));
    uwc.ok(&format!("maximize {id}"));
    c.follow_configure("A", &mut w);
    assert_eq!(rect4(&uwc.state(), "A"), (20, 20, 980, 580));
}

#[test]
fn a_window_of_one_size_is_not_maximized_and_goes_fullscreen_in_the_middle() {
    let mut uwc = Uwc::start("fixed-size", Some(STILL));
    let mut c = uwc.connect();
    let w = c.window_asking("A", 300, 200, |t| {
        t.set_min_size(300, 200);
        t.set_max_size(300, 200);
    });
    let id = win(&uwc.state(), "A")["id"].clone();
    uwc.ok(&format!("move {id} 100 100"));
    assert_eq!(uwc.cmd(&format!("maximize {id}"))["error"], "its program allows one size only");
    w.toplevel.set_maximized();
    c.sync();
    let s = uwc.state();
    assert_eq!((win(&s, "A")["maximized"].clone(), rect4(&s, "A")), (Value::from(false), (100, 100, 300, 200)));
    // It stays as big as it is on the screen of 1000x600, with nothing around it to click on.
    uwc.ok(&format!("fullscreen {id}"));
    let mut p = Pointer::new(&uwc);
    let mut under = |x: f64, y: f64| {
        p.to(&mut uwc, x, y);
        uwc.state()["cursor"]["under"].clone()
    };
    let me = Value::from(format!("window:{id}"));
    assert_eq!([under(351.0, 201.0), under(649.0, 399.0)], [me.clone(), me]);
    assert_eq!([under(348.0, 300.0), under(652.0, 300.0), under(5.0, 5.0)], [Value::Null, Value::Null, Value::Null]);
}

#[test]
fn a_maximized_window_comes_loose_when_it_is_dragged() {
    use wl_pointer::ButtonState::{Pressed, Released};
    let mut uwc = Uwc::start("maximize-drag", Some(&format!("{STILL}binds {{ MouseRight {{ drag-move; }} }}")));
    let mut c = uwc.connect();
    let mut w = c.window("A", 300, 200);
    let id = win(&uwc.state(), "A")["id"].clone();
    uwc.ok(&format!("maximize {id}"));
    c.follow_configure("A", &mut w);
    let mut mouse = Pointer::new(&uwc);
    mouse.to(&mut uwc, 500.0, 2.0);
    mouse.press(&mut uwc, 0x111, Pressed);
    mouse.by(&mut uwc, 3.0, 3.0);
    c.follow_configure("A", &mut w);
    assert_eq!(rect4(&uwc.state(), "A"), (2, 2, 996, 596), "a shaky click does not");
    mouse.by(&mut uwc, 97.0, 97.0);
    c.follow_configure("A", &mut w);
    mouse.press(&mut uwc, 0x111, Released);
    // It was held at its top centre and still is: 600 - 150, 102 - 2 + 2.
    assert_eq!(rect4(&uwc.state(), "A"), (450, 102, 300, 200));
    assert_eq!(win(&uwc.state(), "A")["maximized"], false);
}

#[test]
fn windows_can_open_maximized() {
    let rules = "rule { match title=\"no\"; open { maximized false } }
        rule { match title=\"rule\"; open { maximized; size 400 300 } }
        rule { match maximized=true; border-width 0 }";
    let state = std::env::temp_dir().join(format!("uwc-test-{}-maximize-state", std::process::id()));
    {
        let mut uwc = Uwc::start_with_state("maximize-open", Some(&format!("{STILL}{rules}")), &state);
        let mut c = uwc.connect();
        // The client asks, as one does that was maximized when it was closed. (No border: the last rule.)
        let mut w = c.window_asking("A", 300, 200, |t| t.set_maximized());
        assert_eq!(rect4(&uwc.state(), "A"), (0, 0, 1000, 600));
        // It has no other size to go back to: it picks one, and is put in the middle.
        w.toplevel.unset_maximized();
        c.redraw("A", &mut w, 320, 240);
        assert_eq!(rect4(&uwc.state(), "A"), (340, 180, 320, 240));
        let _no = c.window_asking("no", 300, 200, |t| t.set_maximized());
        assert_eq!(rect4(&uwc.state(), "no").2, 300, "the rule refuses it");
        let mut w = c.window("rule", 100, 100);
        assert_eq!(rect4(&uwc.state(), "rule"), (0, 0, 1000, 600));
        w.toplevel.unset_maximized();
        c.follow_configure("rule", &mut w);
        assert_eq!(rect4(&uwc.state(), "rule"), (300, 150, 400, 300));
        // Over a restart it stays maximized, and still knows where it was.
        w.toplevel.set_maximized();
        c.follow_configure("rule", &mut w);
        uwc.ok("session save");
        uwc.ok("quit");
        let _ = uwc.child.wait();
    }
    let mut uwc = Uwc::start_with_state("maximize-again", Some(STILL), &state);
    let mut c = uwc.connect();
    let mut w = c.window("rule", 100, 100);
    let s = uwc.state();
    assert_eq!((rect4(&s, "rule"), &win(&s, "rule")["maximized"]), ((0, 0, 1000, 600), &Value::Bool(true)));
    w.toplevel.unset_maximized();
    c.follow_configure("rule", &mut w);
    assert_eq!(rect4(&uwc.state(), "rule"), (300, 150, 400, 300));
    drop(uwc);
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn a_maximized_tile_goes_back_to_its_slot() {
    let mut uwc = tiling_uwc("maximize-tile");
    let mut apps = Apps(Vec::new());
    apps.open(&mut uwc, "A");
    apps.open(&mut uwc, "B");
    uwc.ok("set move-ms 0");
    uwc.ok("tile master-stack");
    apps.follow();
    let slot = rect4(&uwc.state(), "B");
    let id = win(&uwc.state(), "B")["id"].clone();
    uwc.ok(&format!("maximize {id}"));
    apps.wait_rect(&mut uwc, "B", (2, 2, 996, 596));
    uwc.ok(&format!("unmaximize {id}"));
    apps.wait_rect(&mut uwc, "B", slot);
}

// ---- a config with mistakes ----------------------------------------------------------------

#[test]
fn a_session_starts_with_what_is_right_in_a_broken_config() {
    let config = "options { border-width 5; nonsense 1; corner-radius \"wide\" }
        input { keyboard { xkb-layout \"xx-no-such\" } }
        include \"missing.kdl\"
        binds { Mod+T { frobnicate; }; Mod+Y { view-tag 2; } }";
    let mut uwc = Uwc::start("broken", Some(config));
    let error = uwc.state()["config_error"].as_str().unwrap().to_string();
    for what in ["nonsense", "corner-radius", "keyboard", "missing.kdl", "frobnicate"] {
        assert!(error.contains(what), "{what} is reported: {error}");
    }
    assert_eq!(error.lines().count(), 5, "one line each: {error}");
    assert_eq!(uwc.cmd("get border-width")["value"], 5, "the good lines count");
    uwc.ok("key down 125");
    uwc.tap(21);
    uwc.ok("key up 125");
    assert_eq!(uwc.state()["monitors"][0]["tags"][1]["active"], true, "and the good binds");
    // While it runs, a config with a mistake is refused as a whole; every mistake is named.
    let r = uwc.cmd("reload");
    assert!(r["error"].as_str().unwrap().contains("nonsense") && r["error"].as_str().unwrap().contains("frobnicate"));
}

#[test]
fn a_config_that_is_not_kdl_gives_the_defaults_and_is_still_watched() {
    let mut uwc = Uwc::start("not-kdl", Some("options { border-width 5"));
    let s = uwc.state();
    assert!(s["config_error"].is_string());
    assert_eq!(uwc.cmd("get border-width")["value"], 2);
    // Saving a good one is all it takes.
    std::fs::write(uwc.dir.join("config.kdl"), "options { border-width 7 }").unwrap();
    uwc.wait("the fixed config", |s| s["config_error"].is_null());
    assert_eq!(uwc.cmd("get border-width")["value"], 7);
}

// ---- where new windows open ----------------------------------------------------------------

#[test]
fn new_windows_open_in_a_free_spot() {
    let mut uwc =
        Uwc::start("free-spot", Some(&format!("{STILL}rule {{ match title=\"quiet\"; open {{ focus false }} }}")));
    let mut c = uwc.connect();
    let view = |uwc: &mut Uwc| num(&uwc.state()["monitors"][0]["viewport"]["x"]);
    let _a = c.window("A", 300, 200);
    assert_eq!(rect4(&uwc.state(), "A"), (350, 200, 300, 200), "the first one in the middle");
    let _b = c.window("B", 300, 200);
    // Beside it, 16 px and both borders (2 px) away.
    assert_eq!(rect4(&uwc.state(), "B"), (30, 200, 300, 200));
    let _c = c.window("C", 300, 200);
    assert_eq!(rect4(&uwc.state(), "C"), (670, 200, 300, 200));
    assert_eq!(view(&mut uwc), 0.0, "all on the screen");
    // No room on the screen for this one. It does not take the keyboard, so the view stays.
    let _q = c.window("quiet", 400, 250);
    let (x, y, ..) = rect4(&uwc.state(), "quiet");
    assert!((x, y) == (300, -70) || (x, y) == (300, 420), "right above or below A: {x},{y}");
    assert_eq!(uwc.state()["monitors"][0]["viewport"]["y"], 0.0);
    // This one does: the view goes there.
    let _big = c.window("big", 900, 500);
    let s = uwc.state();
    let (x, y, w, h) = rect4(&s, "big");
    let v = &s["monitors"][0]["viewport"];
    assert_eq!((num(&v["x"]) as i64, num(&v["y"]) as i64), (x + w / 2 - 500, y + h / 2 - 300), "in the middle of it");
    // A dialog still opens over its window, and "center" is what it was.
    uwc.ok("home");
    let _d = c.window_with_parent("dialog", 100, 100, Some(&_a));
    assert_eq!(rect4(&uwc.state(), "dialog"), (450, 250, 100, 100));
    uwc.ok("set new-window-placement \"center\"");
    let _e = c.window("E", 100, 100);
    let off = 6 * 32;
    assert_eq!(rect4(&uwc.state(), "E"), (450 + off, 250 + off, 100, 100));
    assert!(uwc.cmd("set new-window-placement \"left\"")["error"].as_str().unwrap().contains("\"free\""));
}

// ---- back and forward ------------------------------------------------------------------------

#[test]
fn the_view_goes_back_and_forward() {
    let config = "options { view-history-ms 0 }
        binds { Mod+MouseBack { view-back; }; Mod+MouseForward { view-forward; }; Mod+O { overview; } }";
    let mut uwc = Uwc::start("history", Some(config));
    let at = |uwc: &mut Uwc| {
        let s = uwc.state();
        let m = &s["monitors"][0];
        let tag = m["tags"].as_array().unwrap().iter().position(|t| t["active"] == true).unwrap() + 1;
        (tag, num(&m["viewport"]["x"]), num(&m["viewport"]["zoom"]))
    };
    assert!(uwc.cmd("back")["error"].as_str().unwrap().contains("no view"));
    uwc.ok("pan 3000 0");
    uwc.ok("view 2");
    uwc.ok("zoom 0.5 0 0");
    uwc.ok("back");
    assert_eq!(at(&mut uwc), (2, 0.0, 1.0));
    uwc.ok("back");
    assert_eq!(at(&mut uwc), (1, 3000.0, 1.0), "another tag is a step like any other");
    uwc.ok("back");
    assert_eq!(at(&mut uwc), (1, 0.0, 1.0));
    assert!(uwc.cmd("back").get("error").is_some());
    uwc.ok("forward");
    assert_eq!(at(&mut uwc), (1, 3000.0, 1.0));
    // With the side buttons of a mouse.
    let mut c = uwc.connect();
    let _w = c.window("A", 100, 100);
    let mut mouse = Pointer::new(&uwc);
    mouse.to(&mut uwc, 10.0, 10.0);
    uwc.ok("key down 125");
    let mut click = |uwc: &mut Uwc, button| {
        mouse.press(uwc, button, wl_pointer::ButtonState::Pressed);
        mouse.press(uwc, button, wl_pointer::ButtonState::Released);
    };
    click(&mut uwc, 0x113);
    assert_eq!(at(&mut uwc), (1, 0.0, 1.0));
    click(&mut uwc, 0x114);
    assert_eq!(at(&mut uwc), (1, 3000.0, 1.0));
    uwc.ok("key up 125");
    // Looking at the overview is not going anywhere.
    uwc.ok("overview");
    uwc.ok("overview");
    assert_eq!(at(&mut uwc), (1, 3000.0, 1.0));
    uwc.ok("back");
    assert_eq!(at(&mut uwc), (1, 0.0, 1.0));
}

// ---- night lights and turning monitors off ---------------------------------------------------

/// A client that sets color ramps (gammastep) and turns outputs off and on (swayidle's wlopm).
mod lights {
    use super::*;
    use wayland_client::protocol::wl_output;
    use wayland_protocols_wlr::{
        gamma_control::v1::client::{zwlr_gamma_control_manager_v1 as gammas, zwlr_gamma_control_v1 as gamma},
        output_power_management::v1::client::{zwlr_output_power_manager_v1 as powers, zwlr_output_power_v1 as power},
    };

    #[derive(Default)]
    pub struct State {
        pub size: Option<u32>,
        pub failed: usize,
        pub power: Vec<bool>,
        pub power_failed: usize,
    }

    pub struct Lights {
        pub queue: EventQueue<State>,
        pub state: State,
        pub outputs: Vec<wl_output::WlOutput>,
        gammas: gammas::ZwlrGammaControlManagerV1,
        powers: powers::ZwlrOutputPowerManagerV1,
    }

    impl Lights {
        pub fn new(uwc: &Uwc) -> Lights {
            let conn = Connection::from_socket(UnixStream::connect(uwc.dir.join(&uwc.display)).unwrap()).unwrap();
            let (globals, queue) = registry_queue_init::<State>(&conn).unwrap();
            let qh = queue.handle();
            let outputs = globals.contents().clone_list().into_iter().filter(|g| g.interface == "wl_output");
            let outputs = outputs.map(|g| globals.registry().bind(g.name, 4, &qh, ())).collect();
            let (gammas, powers) = (globals.bind(&qh, 1..=1, ()).unwrap(), globals.bind(&qh, 1..=1, ()).unwrap());
            Lights { queue, state: State::default(), outputs, gammas, powers }
        }

        pub fn sync(&mut self) {
            self.queue.roundtrip(&mut self.state).unwrap();
        }

        pub fn gamma(&mut self, output: usize) -> gamma::ZwlrGammaControlV1 {
            let g = self.gammas.get_gamma_control(&self.outputs[output], &self.queue.handle(), ());
            self.sync();
            g
        }

        pub fn power(&mut self, output: usize) -> power::ZwlrOutputPowerV1 {
            let p = self.powers.get_output_power(&self.outputs[output], &self.queue.handle(), ());
            self.sync();
            p
        }
    }

    /// Ramps of 256 entries that end at these parts of full red, green and blue.
    pub fn ramps(white: [f64; 3]) -> Vec<u8> {
        let one = |w: f64| (0..256).map(move |i| (i as f64 / 255.0 * w * 65535.0) as u16);
        white.into_iter().flat_map(one).flat_map(u16::to_ne_bytes).collect()
    }

    pub fn file(uwc: &Uwc, bytes: &[u8]) -> std::fs::File {
        let path = uwc.dir.join("ramps");
        std::fs::write(&path, bytes).unwrap();
        std::fs::File::open(path).unwrap()
    }

    pub use power::Mode;

    macro_rules! on {
        ($t:ty, |$s:ident, $e:ident| $body:expr) => {
            impl Dispatch<$t, ()> for State {
                fn event(
                    $s: &mut Self,
                    _: &$t,
                    $e: <$t as Proxy>::Event,
                    _: &(),
                    _: &Connection,
                    _: &QueueHandle<Self>,
                ) {
                    $body
                }
            }
        };
    }
    on!(wl_output::WlOutput, |_s, _e| {});
    on!(gammas::ZwlrGammaControlManagerV1, |_s, _e| {});
    on!(powers::ZwlrOutputPowerManagerV1, |_s, _e| {});
    on!(gamma::ZwlrGammaControlV1, |s, e| match e {
        gamma::Event::GammaSize { size } => s.size = Some(size),
        gamma::Event::Failed => s.failed += 1,
        _ => {}
    });
    on!(power::ZwlrOutputPowerV1, |s, e| match e {
        power::Event::Mode { mode } => s.power.push(mode == wayland_client::WEnum::Value(Mode::On)),
        power::Event::Failed => s.power_failed += 1,
        _ => {}
    });
    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
}
use lights::Lights;

#[test]
fn a_night_light_sets_the_color_ramps_of_a_monitor() {
    let mut uwc = Uwc::start_screens("gamma", "1000x600,800x600");
    let white = |uwc: &mut Uwc| -> Vec<Option<Vec<i64>>> {
        let s = uwc.state();
        let percent = |v: &Value| v.as_array().unwrap().iter().map(|x| (num(x) * 100.0).round() as i64).collect();
        let of = |m: &Value| m["white_point"].is_array().then(|| percent(&m["white_point"]));
        s["monitors"].as_array().unwrap().iter().map(of).collect()
    };
    let mut l = Lights::new(&uwc);
    let one = l.gamma(0);
    assert_eq!((l.state.size, l.state.failed), (Some(256), 0));
    assert_eq!(white(&mut uwc), [None, None], "nothing set yet");
    one.set_gamma(lights::file(&uwc, &lights::ramps([1.0, 0.8, 0.6])).as_fd());
    l.sync();
    assert_eq!(white(&mut uwc), [Some(vec![100, 80, 60]), None]);
    // One at a time.
    let mut other = Lights::new(&uwc);
    let second = other.gamma(0);
    assert_eq!((other.state.size, other.state.failed), (None, 1));
    second.set_gamma(lights::file(&uwc, &lights::ramps([0.1, 0.1, 0.1])).as_fd());
    other.sync();
    assert_eq!(white(&mut uwc), [Some(vec![100, 80, 60]), None], "the one that failed changes nothing");
    // It stays when the monitor is set up differently, and is over when the client goes.
    uwc.ok("scale HEADLESS-1 2");
    assert_eq!(white(&mut uwc)[0], Some(vec![100, 80, 60]));
    one.destroy();
    l.sync();
    assert_eq!(white(&mut uwc), [None, None]);
    let again = other.gamma(1);
    again.set_gamma(lights::file(&uwc, &lights::ramps([1.0, 0.5, 0.2])).as_fd());
    other.sync();
    assert_eq!(white(&mut uwc), [None, Some(vec![100, 50, 20])]);
    drop(other);
    uwc.wait("normal colors when the client died", |s| s["monitors"][1]["white_point"].is_null());
    // What is not three ramps is an error, a pipe too (reading one could take forever).
    let bad = l.gamma(0);
    bad.set_gamma(lights::file(&uwc, &[0; 100]).as_fd());
    assert!(l.queue.roundtrip(&mut l.state).is_err());
    let mut l = Lights::new(&uwc);
    let (pipe, _keep) = std::io::pipe().unwrap();
    l.gamma(0).set_gamma(pipe.as_fd());
    assert!(l.queue.roundtrip(&mut l.state).is_err());
    uwc.state();
}

#[test]
fn clients_can_turn_a_monitor_off_and_on() {
    let mut uwc = Uwc::start_screens("power", "1000x600,800x600");
    let powered = |uwc: &mut Uwc| {
        let s = uwc.state();
        (s["monitors"][0]["powered"].as_bool().unwrap(), s["monitors"][1]["powered"].as_bool().unwrap())
    };
    let mut l = Lights::new(&uwc);
    let second = l.power(1);
    assert_eq!(l.state.power, [true], "it is told how things are");
    second.set_mode(lights::Mode::Off);
    l.sync();
    assert_eq!((powered(&mut uwc), l.state.power.clone()), ((true, false), vec![true, false]));
    // Another client, and IPC, change it: everyone who asked hears of it, once.
    let mut other = Lights::new(&uwc);
    let same = other.power(1);
    assert_eq!(other.state.power, [false]);
    same.set_mode(lights::Mode::On);
    other.sync();
    uwc.ok("dpms off");
    uwc.ok("dpms off");
    l.sync();
    other.sync();
    assert_eq!(l.state.power, [true, false, true, false]);
    assert_eq!(other.state.power, [false, true, false]);
    assert_eq!(powered(&mut uwc), (false, false));
    // Input wakes them, but not letting go of a key.
    uwc.ok("key up 30");
    assert_eq!(powered(&mut uwc), (false, false));
    uwc.tap(30);
    assert_eq!(powered(&mut uwc), (true, true));
    // One that is off next to one that is on is meant to be.
    uwc.ok("dpms off HEADLESS-2");
    uwc.tap(30);
    assert_eq!(powered(&mut uwc), (true, false));
    // By a key, on the lock screen too; the key's own release does not wake them.
    uwc.ok("key down 125");
    uwc.ok("key down 42");
    uwc.tap(25);
    assert_eq!(powered(&mut uwc), (false, false));
    uwc.ok("key up 42");
    uwc.ok("key up 125");
    assert_eq!(powered(&mut uwc), (false, false));
    uwc.ok("set wake-on-input false");
    uwc.tap(30);
    assert_eq!(powered(&mut uwc), (false, false));
    uwc.ok("dpms on");
    // The output goes away.
    let mut a = Arranger::new(&uwc);
    assert!(a.configure(
        false,
        &[Want { name: "HEADLESS-1", ..Want::default() }, Want { name: "HEADLESS-2", off: true, ..Want::default() }]
    ));
    l.sync();
    assert_eq!(l.state.power_failed, 1);
    let _third = l.power(1);
    assert_eq!(l.state.power_failed, 2, "an output that is not there any more");
}

#[test]
fn a_monitor_has_a_variable_refresh_rate_when_asked() {
    let mut uwc = Uwc::start_full(
        "vrr",
        Some("monitor \"HEADLESS-1\" { vrr \"fullscreen\" }"),
        &std::env::temp_dir().join(format!("uwc-test-{}-vrr/state", std::process::id())),
        "1000x600,800x600",
    );
    let vrr = |uwc: &mut Uwc| -> Vec<(String, bool)> {
        let s = uwc.state();
        let of = |m: &Value| (m["vrr"].as_str().unwrap().to_string(), m["vrr_active"].as_bool().unwrap());
        s["monitors"].as_array().unwrap().iter().map(of).collect()
    };
    let (fullscreen, on, off) = ("fullscreen".to_string(), "on".to_string(), "off".to_string());
    let mut c = uwc.connect();
    let _w = c.window("game", 300, 200);
    let id = win(&uwc.wait("game", |s| s["windows"][0]["title"] == "game"), "game")["id"].clone();
    assert_eq!(vrr(&mut uwc), [(fullscreen.clone(), false), (off.clone(), false)]);
    uwc.ok(&format!("fullscreen {id}"));
    uwc.wait("on with a fullscreen window", |s| s["monitors"][0]["vrr_active"] == true);
    uwc.ok("view 2");
    uwc.wait("off when it is not in view", |s| s["monitors"][0]["vrr_active"] == false);
    uwc.ok("vrr HEADLESS-2 on");
    uwc.wait("always on", |s| s["monitors"][1]["vrr_active"] == true);
    // Monitor settings programs see "on" and can change it; "fullscreen" is not theirs to lose.
    let mut a = Arranger::new(&uwc);
    assert_eq!((a.head("HEADLESS-1").adaptive_sync, a.head("HEADLESS-2").adaptive_sync), (false, true));
    let want = |name, vrr| Want { name, vrr: Some(vrr), ..Want::default() };
    assert!(a.configure(false, &[want("HEADLESS-1", false), want("HEADLESS-2", false)]));
    uwc.wait("off again", |s| s["monitors"][1]["vrr_active"] == false);
    assert_eq!(vrr(&mut uwc), [(fullscreen, false), (off, false)]);
    a.sync();
    assert!(!a.head("HEADLESS-2").adaptive_sync);
    assert!(a.configure(false, &[want("HEADLESS-1", true)]));
    uwc.wait("on", |s| s["monitors"][0]["vrr_active"] == true);
    assert_eq!(vrr(&mut uwc)[0].0, on);
}

#[test]
fn hacking_md_knows_every_module() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(root.join("docs/HACKING.md")).unwrap();
    let missing: Vec<String> = std::fs::read_dir(root.join("src"))
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .filter(|f| f.ends_with(".rs") && !text.contains(&format!("src/{f} ")))
        .collect();
    assert_eq!(missing, [""; 0], "a line in the layout of docs/HACKING.md, please");
}
