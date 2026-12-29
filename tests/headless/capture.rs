//! Screenshots and screen sharing.

use super::*;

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
