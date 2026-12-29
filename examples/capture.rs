//! A capture client for checking uwc's capture protocols by hand or from tests/nested.py.
//!
//!     cargo run --example capture -- --title "Firefox" out.ppm   # a window, by wlr-foreign-toplevel title
//!     cargo run --example capture -- --id 3 out.ppm              # a window, by uwc window id
//!     cargo run --example capture -- --title X out.ppm --again   # then a second copy that waits for
//!                                                                # the window to change (like a live preview)
//!
//!     cargo run --example capture -- --output out.ppm            # the whole output (wlr-screencopy)
//!     cargo run --example capture -- --region 10 20 300 200 out.ppm
//!
//!     cargo run --example capture -- --ext-output out.ppm        # the same through ext-image-copy-capture
//!     cargo run --example capture -- --ext-title TITLE out.ppm   # a window, through ext-foreign-toplevel-list
//!
//! `CAPTURE_ON=DP-1` chooses the monitor. With `--dmabuf` the picture is written into memory of the video card (exit status 3 if that is not offered).
//! Windows go through hyprland-toplevel-export-v1 (what Quickshell's window previews use). The
//! picture is written as a binary PPM. Exit status 2 when the compositor answers `failed`.

use std::{io::Write, os::fd::AsFd};

use wayland_client::{
    globals::{registry_queue_init, GlobalList, GlobalListContents},
    protocol::{
        wl_buffer::WlBuffer,
        wl_output::{self, WlOutput},
        wl_registry, wl_shm, wl_shm_pool,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::ext::{
    foreign_toplevel_list::v1::client::{
        ext_foreign_toplevel_handle_v1 as ext_handle, ext_foreign_toplevel_list_v1 as ext_list,
    },
    image_capture_source::v1::client::{
        ext_foreign_toplevel_image_capture_source_manager_v1 as ext_tl_sources,
        ext_image_capture_source_v1 as ext_source, ext_output_image_capture_source_manager_v1 as ext_out_sources,
    },
    image_copy_capture::v1::client::{
        ext_image_copy_capture_frame_v1 as ext_frame, ext_image_copy_capture_manager_v1 as ext_copy,
        ext_image_copy_capture_session_v1 as ext_session,
    },
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1 as dmabuf_params, zwp_linux_dmabuf_feedback_v1 as dmabuf_feedback,
    zwp_linux_dmabuf_v1 as dmabuf,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1 as tl_handle, zwlr_foreign_toplevel_manager_v1 as tl_manager,
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1 as sc_frame, zwlr_screencopy_manager_v1 as sc_manager,
};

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
use hyprland::{hyprland_toplevel_export_frame_v1 as frame_v1, hyprland_toplevel_export_manager_v1 as export_v1};

#[derive(Default)]
struct App {
    handles: Vec<(tl_handle::ZwlrForeignToplevelHandleV1, String)>,
    /// format, width, height, stride from the frame's `buffer` event.
    buffer: Option<(u32, u32, u32, u32)>,
    constraints_done: bool,
    ready: bool,
    failed: bool,
    /// ext-image-copy-capture: whether the session's constraints are complete.
    ext_done: bool,
    ext_handles: Vec<(ext_handle::ExtForeignToplevelHandleV1, String)>,
    outputs: Vec<(WlOutput, String)>,
    shm: Option<wl_shm::WlShm>,
    dmabuf: Option<dmabuf::ZwpLinuxDmabufV1>,
    /// With `--dmabuf`: what the compositor offers besides shared memory, a device and formats with their modifiers.
    gpu_wanted: bool,
    gpu_device: Option<u64>,
    gpu_formats: Vec<(u32, Vec<u64>)>,
}

impl App {
    /// With what every picture needs.
    fn new(globals: &GlobalList, queue: &mut EventQueue<App>, gpu_wanted: bool) -> App {
        let qh = queue.handle();
        let mut app = App { gpu_wanted, shm: globals.bind(&qh, 1..=1, ()).ok(), ..App::default() };
        if gpu_wanted {
            let d: dmabuf::ZwpLinuxDmabufV1 = globals.bind(&qh, 4..=4, ()).expect("linux-dmabuf");
            d.get_default_feedback(&qh, ());
            app.dmabuf = Some(d);
            queue.roundtrip(&mut app).unwrap();
        }
        app
    }

    /// The monitor named in `CAPTURE_ON`, or else any.
    fn output(&mut self, globals: &GlobalList, queue: &mut EventQueue<App>) -> WlOutput {
        let qh = queue.handle();
        for g in globals.contents().clone_list().iter().filter(|g| g.interface == WlOutput::interface().name) {
            self.outputs.push((globals.registry().bind(g.name, 4, &qh, ()), String::new()));
        }
        queue.roundtrip(self).unwrap();
        let on = std::env::var("CAPTURE_ON").ok();
        self.outputs.iter().find(|(_, n)| on.as_ref().is_none_or(|on| n == on)).expect("the monitor").0.clone()
    }

    /// The buffer for the picture that was announced (`buffer` event).
    fn target(&self, qh: &QueueHandle<App>) -> (Target, WlBuffer) {
        let (format, w, h, stride) = self.buffer.expect("a buffer event");
        match self.gpu_wanted {
            true => Target::gpu(self, qh, (w, h)),
            false => Target::shm(self, qh, format, (w, h), stride),
        }
    }

    /// A format for a buffer on the video card. (Without modifiers: any that has no special ones will do.)
    fn offered(&mut self, format: u32, modifiers: Option<&[u8]>) {
        let modifiers = modifiers.map(|m| m.as_chunks().0.iter().map(|b| u64::from_ne_bytes(*b)).collect());
        self.gpu_formats.push((format, modifiers.unwrap_or(vec![0])));
    }

    fn size(&self) -> (u32, u32) {
        self.buffer.map(|(_, w, h, _)| (w, h)).unwrap()
    }

    /// Until the compositor has said this much; it may also say that the capture failed, and that ends the program.
    fn wait(&mut self, queue: &mut EventQueue<App>, done: impl Fn(&App) -> bool) {
        while !done(self) && !self.failed {
            queue.blocking_dispatch(self).unwrap();
        }
        if self.failed {
            eprintln!("capture: failed");
            std::process::exit(2);
        }
    }
}

/// Write `len` bytes of ARGB8888 (B, G, R, A in memory) from `f` as a binary PPM.
fn write_ppm(f: &mut (impl std::io::Read + std::io::Seek), w: u32, h: u32, stride: u32, path: &str) {
    let mut px = vec![0u8; (stride * h) as usize];
    f.seek(std::io::SeekFrom::Start(0)).unwrap();
    f.read_exact(&mut px).unwrap();
    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
    for y in 0..h as usize {
        for x in 0..w as usize {
            let i = y * stride as usize + x * 4;
            out.extend_from_slice(&[px[i + 2], px[i + 1], px[i]]);
        }
    }
    std::fs::write(path, out).unwrap();
}

/// The buffer a picture goes into: shared memory, or with `--dmabuf` the memory of the video card.
enum Target {
    Shm { file: std::fs::File, stride: u32 },
    Gpu(gbm::BufferObject<()>),
}

impl Target {
    /// One of `format` (an shm one) and `size` in shared memory.
    fn shm(app: &App, qh: &QueueHandle<App>, format: u32, (w, h): (u32, u32), stride: u32) -> (Target, WlBuffer) {
        let format = wl_shm::Format::try_from(format).unwrap();
        let file = shm_file((stride * h) as usize);
        let pool = app.shm.as_ref().unwrap().create_pool(file.as_fd(), (stride * h) as i32, qh, ());
        let buffer = pool.create_buffer(0, w as i32, h as i32, stride as i32, format, qh, ());
        (Target::Shm { file, stride }, buffer)
    }

    /// One the compositor offered, on the device it named.
    fn gpu(app: &App, qh: &QueueHandle<App>, (w, h): (u32, u32)) -> (Target, WlBuffer) {
        use std::os::unix::fs::MetadataExt;
        let offered = |f: gbm::Format| Some((f, &app.gpu_formats.iter().find(|(code, _)| *code == f as u32)?.1));
        let Some((format, modifiers)) = offered(gbm::Format::Xrgb8888).or(offered(gbm::Format::Argb8888)) else {
            eprintln!("capture: no dmabuf offered");
            std::process::exit(3);
        };
        let device = app.gpu_device.expect("a device");
        let node = std::fs::read_dir("/dev/dri").unwrap().flatten().map(|e| e.path());
        let node = node.into_iter().find(|p| p.metadata().is_ok_and(|m| m.rdev() == device)).expect("the device");
        let gbm = gbm::Device::new(std::fs::File::options().read(true).write(true).open(&node).unwrap()).unwrap();
        let usage = gbm::BufferObjectFlags::RENDERING;
        let bo = gbm
            .create_buffer_object_with_modifiers2::<()>(w, h, format, modifiers.iter().map(|m| (*m).into()), usage)
            .or_else(|_| gbm.create_buffer_object(w, h, format, usage | gbm::BufferObjectFlags::LINEAR))
            .expect("a buffer on the video card");
        let params = app.dmabuf.as_ref().unwrap().create_params(qh, ());
        let modifier: u64 = bo.modifier().into();
        for plane in 0..bo.plane_count() as i32 {
            let fd = bo.fd_for_plane(plane).unwrap();
            let (offset, stride) = (bo.offset(plane), bo.stride_for_plane(plane));
            params.add(fd.as_fd(), plane as u32, offset, stride, (modifier >> 32) as u32, modifier as u32);
        }
        let flags = dmabuf_params::Flags::empty();
        let buffer = params.create_immed(w as i32, h as i32, format as u32, flags, qh, ());
        eprintln!("capture: {} modifier {modifier:#x}", node.display());
        (Target::Gpu(bo), buffer)
    }

    /// Write the picture as a PPM.
    fn save(&mut self, (w, h): (u32, u32), path: &str) {
        match self {
            Target::Shm { file, stride } => write_ppm(file, w, h, *stride, path),
            Target::Gpu(bo) => {
                let stride = bo.map(0, 0, w, h, |m| (m.stride(), m.buffer().to_vec())).unwrap();
                write_ppm(&mut std::io::Cursor::new(stride.1), w, h, stride.0, path);
            }
        }
        println!("{w}x{h}");
    }
}

fn shm_file(len: usize) -> std::fs::File {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let p = dir.join(format!("uwc-capture-{}", std::process::id()));
    let mut f = std::fs::File::options().read(true).write(true).create(true).truncate(true).open(&p).unwrap();
    let _ = std::fs::remove_file(&p);
    f.write_all(&vec![0u8; len]).unwrap();
    f
}

/// The output (or a region of it) through wlr-screencopy.
fn output(gpu: bool, region: Option<(i32, i32, i32, i32)>, path: &str) {
    let conn = Connection::connect_to_env().expect("WAYLAND_DISPLAY");
    let (globals, mut queue) = registry_queue_init::<App>(&conn).unwrap();
    let qh = queue.handle();
    let mut app = App::new(&globals, &mut queue, gpu);
    let out = app.output(&globals, &mut queue);
    let sc: sc_manager::ZwlrScreencopyManagerV1 = globals.bind(&qh, 1..=3, ()).unwrap();
    let frame = match region {
        Some((x, y, w, h)) => sc.capture_output_region(0, &out, x, y, w, h, &qh, ()),
        None => sc.capture_output(0, &out, &qh, ()),
    };
    app.wait(&mut queue, |a| a.constraints_done);
    let (mut target, buffer) = app.target(&qh);
    frame.copy(&buffer);
    app.wait(&mut queue, |a| a.ready);
    target.save(app.size(), path);
}

/// The output or a window through ext-image-copy-capture-v1 (`title` None = the output).
fn ext(gpu: bool, title: Option<&str>, path: &str) {
    let conn = Connection::connect_to_env().expect("WAYLAND_DISPLAY");
    let (globals, mut queue) = registry_queue_init::<App>(&conn).unwrap();
    let qh = queue.handle();
    let mut app = App::new(&globals, &mut queue, gpu);
    let copy: ext_copy::ExtImageCopyCaptureManagerV1 = globals.bind(&qh, 1..=1, ()).unwrap();
    let source = match title {
        None => {
            let out = app.output(&globals, &mut queue);
            let m: ext_out_sources::ExtOutputImageCaptureSourceManagerV1 = globals.bind(&qh, 1..=1, ()).unwrap();
            m.create_source(&out, &qh, ())
        }
        Some(t) => {
            let _list: ext_list::ExtForeignToplevelListV1 = globals.bind(&qh, 1..=1, ()).unwrap();
            let m: ext_tl_sources::ExtForeignToplevelImageCaptureSourceManagerV1 =
                globals.bind(&qh, 1..=1, ()).unwrap();
            queue.roundtrip(&mut app).unwrap();
            queue.roundtrip(&mut app).unwrap();
            let h = app.ext_handles.iter().find(|(_, x)| x == t).map(|(h, _)| h.clone()).expect("no such window");
            m.create_source(&h, &qh, ())
        }
    };
    let session = copy.create_session(&source, ext_copy::Options::empty(), &qh, ());
    while !app.ext_done {
        queue.blocking_dispatch(&mut app).unwrap();
    }
    let (w, h) = app.size();
    let (mut target, buffer) = app.target(&qh);
    let frame = session.create_frame(&qh, ());
    frame.attach_buffer(&buffer);
    frame.damage_buffer(0, 0, w as i32, h as i32);
    frame.capture();
    app.wait(&mut queue, |a| a.ready);
    target.save(app.size(), path);
}

fn main() {
    let mut a: Vec<String> = std::env::args().collect();
    let gpu = a.iter().position(|x| x == "--dmabuf").map(|i| a.remove(i)).is_some();
    match a.get(1).map(String::as_str) {
        Some("--ext-output") if a.len() == 3 => return ext(gpu, None, &a[2]),
        Some("--ext-title") if a.len() == 4 => return ext(gpu, Some(&a[2]), &a[3]),
        Some("--output") if a.len() == 3 => return output(gpu, None, &a[2]),
        Some("--region") if a.len() == 7 => {
            let n = |i: usize| a[i].parse::<i32>().expect("numbers");
            return output(gpu, Some((n(2), n(3), n(4), n(5))), &a[6]);
        }
        _ => {}
    }
    let again = a.get(4).map(String::as_str) == Some("--again");
    if !(a.len() == 4 || (a.len() == 5 && again)) || !matches!(a[1].as_str(), "--title" | "--id") {
        eprintln!("usage: capture [--dmabuf] --title TITLE OUT.ppm [--again] | --id ID OUT.ppm [--again]");
        std::process::exit(1);
    }
    let conn = Connection::connect_to_env().expect("WAYLAND_DISPLAY");
    let (globals, mut queue) = registry_queue_init::<App>(&conn).unwrap();
    let qh = queue.handle();
    let mut app = App::new(&globals, &mut queue, gpu);
    let export: export_v1::HyprlandToplevelExportManagerV1 = globals.bind(&qh, 1..=2, ()).unwrap();
    let handle = if a[1] == "--title" {
        let _m: tl_manager::ZwlrForeignToplevelManagerV1 = globals.bind(&qh, 1..=3, ()).unwrap();
        queue.roundtrip(&mut app).unwrap();
        queue.roundtrip(&mut app).unwrap();
        Some(app.handles.iter().find(|(_, t)| *t == a[2]).map(|(h, _)| h.clone()).expect("no window with that title"))
    } else {
        None
    };
    let new_frame = |app: &mut App| {
        app.ready = false;
        app.constraints_done = false;
        match &handle {
            Some(h) => export.capture_toplevel_with_wlr_toplevel_handle(0, h, &qh, ()),
            None => export.capture_toplevel(0, a[2].parse().expect("an id"), &qh, ()),
        }
    };
    let frame = new_frame(&mut app);
    app.wait(&mut queue, |a| a.constraints_done);
    let (mut target, buffer) = app.target(&qh);
    frame.copy(&buffer, 1);
    app.wait(&mut queue, |a| a.ready);
    if again {
        // Without ignore_damage: answered only once the window has new content.
        let t = std::time::Instant::now();
        let frame2 = new_frame(&mut app);
        app.wait(&mut queue, |a| a.constraints_done);
        frame2.copy(&buffer, 0);
        app.wait(&mut queue, |a| a.ready);
        println!("again after {} ms", t.elapsed().as_millis());
    }
    target.save(app.size(), &a[3]);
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
            app.handles.push((toplevel, String::new()));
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
        if let tl_handle::Event::Title { title } = e {
            if let Some(x) = app.handles.iter_mut().find(|(x, _)| x.id() == h.id()) {
                x.1 = title;
            }
        }
    }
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
                app.buffer = Some((format.into(), width, height, stride));
            }
            sc_frame::Event::LinuxDmabuf { format, .. } => app.offered(format, None),
            sc_frame::Event::BufferDone => app.constraints_done = true,
            sc_frame::Event::Ready { .. } => app.ready = true,
            sc_frame::Event::Failed => app.failed = true,
            _ => {}
        }
    }
}
impl Dispatch<frame_v1::HyprlandToplevelExportFrameV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &frame_v1::HyprlandToplevelExportFrameV1,
        e: frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            frame_v1::Event::Buffer { format, width, height, stride } => {
                app.buffer = Some((format.into(), width, height, stride));
            }
            frame_v1::Event::LinuxDmabuf { format, .. } => app.offered(format, None),
            frame_v1::Event::BufferDone => app.constraints_done = true,
            frame_v1::Event::Ready { .. } => app.ready = true,
            frame_v1::Event::Failed => app.failed = true,
            _ => {}
        }
    }
}
macro_rules! noop {
    ($($t:ty),*) => {$(
        impl Dispatch<$t, ()> for App {
            fn event(_: &mut Self, _: &$t, _: <$t as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}
impl Dispatch<ext_list::ExtForeignToplevelListV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ext_list::ExtForeignToplevelListV1,
        e: ext_list::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_list::Event::Toplevel { toplevel } = e {
            app.ext_handles.push((toplevel, String::new()));
        }
    }
    wayland_client::event_created_child!(App, ext_list::ExtForeignToplevelListV1, [
        ext_list::EVT_TOPLEVEL_OPCODE => (ext_handle::ExtForeignToplevelHandleV1, ()),
    ]);
}
impl Dispatch<ext_handle::ExtForeignToplevelHandleV1, ()> for App {
    fn event(
        app: &mut Self,
        h: &ext_handle::ExtForeignToplevelHandleV1,
        e: ext_handle::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_handle::Event::Title { title } = e {
            if let Some(x) = app.ext_handles.iter_mut().find(|(x, _)| x == h) {
                x.1 = title;
            }
        }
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
            ext_session::Event::BufferSize { width, height } => {
                app.buffer = Some((wl_shm::Format::Argb8888.into(), width, height, width * 4));
            }
            ext_session::Event::DmabufDevice { device } => {
                app.gpu_device = Some(u64::from_ne_bytes(device.try_into().unwrap()));
            }
            ext_session::Event::DmabufFormat { format, modifiers } => app.offered(format, Some(&modifiers)),
            ext_session::Event::Done => app.ext_done = true,
            ext_session::Event::Stopped => app.failed = true,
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
            ext_frame::Event::Ready => app.ready = true,
            ext_frame::Event::Failed { .. } => app.failed = true,
            _ => {}
        }
    }
}
noop!(
    ext_copy::ExtImageCopyCaptureManagerV1,
    ext_source::ExtImageCaptureSourceV1,
    ext_out_sources::ExtOutputImageCaptureSourceManagerV1,
    ext_tl_sources::ExtForeignToplevelImageCaptureSourceManagerV1
);
impl Dispatch<dmabuf_feedback::ZwpLinuxDmabufFeedbackV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &dmabuf_feedback::ZwpLinuxDmabufFeedbackV1,
        e: dmabuf_feedback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let dmabuf_feedback::Event::MainDevice { device } = e {
            app.gpu_device = Some(u64::from_ne_bytes(device.try_into().unwrap()));
        }
    }
}
impl Dispatch<WlOutput, ()> for App {
    fn event(app: &mut Self, o: &WlOutput, e: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_output::Event::Name { name } = e {
            if let Some(x) = app.outputs.iter_mut().find(|(x, _)| x == o) {
                x.1 = name;
            }
        }
    }
}
noop!(dmabuf::ZwpLinuxDmabufV1, dmabuf_params::ZwpLinuxBufferParamsV1);
noop!(wl_shm::WlShm, wl_shm_pool::WlShmPool, WlBuffer, export_v1::HyprlandToplevelExportManagerV1);
noop!(sc_manager::ZwlrScreencopyManagerV1);
