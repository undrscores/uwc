//! Protocols for bars, taskbars and launchers, and what a sandbox sees.

use super::*;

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
    let seat: wl_seat::WlSeat = c.globals.bind(&qh, 1..=7, ()).unwrap();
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
        "hyprland_global_shortcuts_manager_v1",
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
