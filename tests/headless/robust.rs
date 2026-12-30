//! Nothing a client or a script does may bring uwc down.

use super::*;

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
            .filter_map(Result::ok)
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
    let seatd = dir.join("seatd.sock");
    let _listening = std::os::unix::net::UnixListener::bind(&seatd).unwrap();
    // No runtime dir and a config that does not parse: both are failures with a way out.
    let out = Command::new(env!("CARGO_BIN_EXE_uwc"))
        .args(["doctor", "-c", bad.to_str().unwrap()])
        .env_remove("XDG_RUNTIME_DIR")
        .env_remove("XDG_SESSION_ID")
        .env("SEATD_SOCK", &seatd)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success(), "{text}");
    assert!(text.contains("FAIL  XDG_RUNTIME_DIR is not set"), "{text}");
    assert!(text.contains("FAIL  config:"), "{text}");
    assert!(text.contains("ok    seat access: seatd ("), "{text}");
    assert!(text.contains("-> "), "every problem says what to do: {text}");
    assert!(text.trim_end().ends_with("warnings") || text.contains(" failed, "), "{text}");
    // It changes nothing and does not need a compositor.
    let _ = std::fs::remove_dir_all(&dir);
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
        .filter_map(Result::ok)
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
    let numbers = ["0", "-1", "300", "-40.5", "1e6", "-1e308", "1e308", "0.001"];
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

/// The far ends of what can be said over the capture, output and pointer protocols.
#[test]
fn extreme_captures_outputs_and_pointers_are_answered() {
    let mut uwc = Uwc::start("extreme-more", None);
    let far = [i32::MIN, -1, 0, 1, i32::MAX];
    let mut c = uwc.connect();
    let _w = c.window("W", 300, 200);
    let qh = c.queue.handle();
    let out = c.bind_output();
    let m: sc_manager::ZwlrScreencopyManagerV1 = c.globals.bind(&qh, 1..=3, ()).unwrap();
    for x in far {
        for w in far {
            let _f = m.capture_output_region(0, &out, x, x, w, w, &qh, ());
            c.sync();
        }
    }
    // A buffer that is not as large as the picture ends that client only, with an error that says so.
    let mut other = uwc.connect();
    let (qh2, out2) = (other.queue.handle(), other.bind_output());
    let m2: sc_manager::ZwlrScreencopyManagerV1 = other.globals.bind(&qh2, 1..=3, ()).unwrap();
    let f = m2.capture_output(0, &out2, &qh2, ());
    let _ = other.queue.roundtrip(&mut other.app);
    f.copy(&other.buffer("small", 10, 10));
    assert!(other.queue.roundtrip(&mut other.app).is_err());

    let mut a = Arranger::new(&uwc);
    for x in far {
        a.configure(
            false,
            &[Want { name: "HEADLESS-1", at: Some((x, x)), scale: Some(x as f64 / 256.0), ..Want::default() }],
        );
    }
    let p = c.virtual_pointer();
    for x in far {
        p.motion(0, x as f64 / 256.0, x as f64 / 256.0);
        p.motion_absolute(0, x as u32, x as u32, x as u32, 1);
        p.axis_source(wl_pointer::AxisSource::Wheel);
        p.axis_discrete(0, wl_pointer::Axis::VerticalScroll, x as f64 / 256.0, x);
        p.frame();
        p.button(0, x as u32, wl_pointer::ButtonState::Pressed);
        p.button(0, x as u32, wl_pointer::ButtonState::Released);
        p.frame();
        c.sync();
    }
    assert_eq!(uwc.state()["windows"].as_array().unwrap().len(), 1);
}

/// What is no Wayland at all, or nearly: the one who says it is disconnected, nobody else.
#[test]
fn garbage_on_the_wayland_socket_harms_nobody_else() {
    use std::io::Write;
    let mut uwc = Uwc::start("garbage", None);
    let mut c = uwc.connect();
    let _w = c.window("W", 300, 200);
    let mut seed = 99u64;
    let mut random = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 32) as u32
    };
    for round in 0..300 {
        let mut s = UnixStream::connect(uwc.dir.join(&uwc.display)).unwrap();
        let mut words = Vec::new();
        for _ in 0..1 + random() % 12 {
            if round % 3 == 0 {
                words.push(random());
                continue;
            }
            // With a head that is right: an object (mostly the display and what it made), a request, a length.
            let n = random() % 6;
            words.push(1 + random() % 4);
            words.push(((8 + 4 * n) << 16) | (random() % 4));
            words.extend((0..n).map(|_| if random() % 2 == 0 { 2 + random() % 4 } else { random() }));
        }
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_ne_bytes()).collect();
        let _ = s.write_all(&bytes);
    }
    c.sync();
    assert_eq!(uwc.state()["windows"].as_array().unwrap().len(), 1);
}

#[test]
fn quit_ends_the_compositor() {
    let mut uwc = Uwc::start("quit", None);
    uwc.quit();
}

/// Not only 1024 files, which many windows can need; but the programs that it starts get what a session has.
#[test]
fn there_is_room_for_the_files_of_many_windows() {
    let script = "sleep 0.1; ulimit -Sn > $XDG_RUNTIME_DIR/new; mv $XDG_RUNTIME_DIR/new $XDG_RUNTIME_DIR/files";
    let uwc = Uwc::start_env("files", None, &[("-s", script)]);
    let limits = std::fs::read_to_string(format!("/proc/{}/limits", uwc.child.id())).unwrap();
    let files: Vec<&str> =
        limits.lines().find(|l| l.starts_with("Max open files")).unwrap().split_whitespace().collect();
    assert_eq!(files[3], files[4], "as many as there can be");
    let start = Instant::now();
    while !uwc.dir.join("files").exists() {
        assert!(start.elapsed() < Duration::from_secs(5), "the script did not run");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(std::fs::read_to_string(uwc.dir.join("files")).unwrap().trim(), "1024");
}

#[test]
fn a_startup_script_ends_with_the_session() {
    // One that keeps something going, and something that wants to outlive the session.
    let script = "setsid sleep 60 & echo $! > $XDG_RUNTIME_DIR/away; (while :; do sleep 0.05; done) & echo $! > $XDG_RUNTIME_DIR/loop";
    let mut uwc = Uwc::start_env("startup-end", None, &[("-s", script)]);
    let pid = |name: &str| {
        let text = std::fs::read_to_string(uwc.dir.join(name)).unwrap_or_default();
        text.trim().parse::<u32>().ok().filter(|_| text.ends_with('\n'))
    };
    let start = Instant::now();
    let (away, looping) = loop {
        if let (Some(a), Some(l)) = (pid("away"), pid("loop")) {
            break (a, l);
        }
        assert!(start.elapsed() < Duration::from_secs(5), "the script did not run");
        std::thread::sleep(Duration::from_millis(20));
    };
    // (A process that ended may stay as a zombie, where nobody looks after orphans.)
    let runs = |pid: u32| {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        stat.rsplit_once(')').is_some_and(|(_, rest)| !rest.trim_start().starts_with('Z'))
    };
    assert!(runs(looping) && runs(away));
    uwc.quit();
    let start = Instant::now();
    while runs(looping) {
        assert!(start.elapsed() < Duration::from_secs(5), "it still runs");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(runs(away), "what went its own way stays");
    Command::new("kill").arg(away.to_string()).status().unwrap();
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
