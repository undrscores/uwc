//! Key binds, modes, layouts, the switcher.

use super::*;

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
fn a_bar_is_told_that_mod_is_held() {
    let mut uwc = Uwc::start("mod-held", None);
    assert_eq!(uwc.state()["mod_held"], false);
    let mut sub = UnixStream::connect(uwc.dir.join(format!("uwc-{}.sock", uwc.display))).unwrap();
    sub.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    writeln!(sub, "subscribe").unwrap();
    let mut lines = BufReader::new(sub).lines();
    // They hear of it without anything else that changes.
    let mut until = |held: bool| {
        while serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).unwrap()["mod_held"] != held {}
    };
    uwc.ok(&format!("key down {K_SHIFT}"));
    uwc.ok(&format!("key down {K_SUPER}"));
    until(true);
    uwc.ok(&format!("key up {K_SUPER}"));
    until(false);
    uwc.ok(&format!("key up {K_SHIFT}"));
}

#[test]
fn a_tap_of_a_modifier_and_keys_that_act_when_let_go() {
    let cfg = r"binds {
        Mod { view-tag 3; }
        Mod+W { view-tag 4; }
        A { view-tag 5; }
        A on-release=true { view-tag 6; }
        Mod+L on-release=true { view-tag 7; }
    }";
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
    uwc.ok("set focus-in-view false");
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
fn the_binds_can_be_listed() {
    let config = r#"options { mod-key "Alt" }
binds {
    Mod+T title="Terminal" { spawn "foot" "-e" "htop"; }
    Mod+MouseLeft title="Drag" { drag-move; }
    Mod+X { nonsense; }
}
mode "resize" { H { resize-window "left"; } }"#;
    let mut uwc = Uwc::start("binds", Some(config));
    let got = uwc.cmd("binds");
    assert_eq!(got["mod_key"], "Alt");
    let default = |b: &&Value| b["keys"] == "Alt+T" && b["mode"].is_null();
    let under: Vec<_> = got["under"].as_array().unwrap().iter().filter(default).collect();
    assert_eq!(under.len(), 1, "what comes back without the file's own");
    assert_eq!(under[0]["config"], "Mod+T title=\"Terminal\" { spawn-terminal; }");
    let modes = got["under"].as_array().unwrap().iter().filter(|b| b["mode"] == "resize");
    assert!(modes.count() > 8, "the mode as it comes");
    let written: Vec<_> = got["binds"].as_array().unwrap().iter().map(|b| b["config"].as_str().unwrap()).collect();
    assert_eq!(written[0], "Mod+T title=\"Terminal\" { spawn \"foot\" \"-e\" \"htop\"; }");
    assert_eq!((&got["binds"][0]["group"], &got["binds"][0]["what"]), (&"Programs".into(), &"Terminal".into()));
    let mut got = got["binds"].clone();
    for b in got.as_array_mut().unwrap() {
        b.as_object_mut().unwrap().retain(|k, _| !["shown", "what", "group", "config"].contains(&k.as_str()));
    }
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
    let lines = uwc.cmd("binds")["lines"].clone();
    let line = |l: &Value| ["keys", "what", "group"].map(|k| l[k].as_str().unwrap().to_string());
    let lines: Vec<_> = lines.as_array().unwrap().iter().map(line).collect();
    assert_eq!(
        lines,
        [
            ["Alt+T", "Terminal", "Programs"],
            ["Alt+left button", "Drag", "Windows"],
            ["H", "resize window left", "Windows"]
        ]
    );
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

/// Some keysyms are only there with modifiers: XF86Switch_VT_3 is F3 with Ctrl+Alt, `exclam` is 1 with Shift, KP_1 is
/// a keypad key with Num Lock on.
#[test]
fn binds_go_by_what_a_key_is_with_its_modifiers_too() {
    let binds = "binds {\n Ctrl+Alt+XF86Switch_VT_3 { view-tag 3; }\n Mod+Shift+exclam { view-tag 4; }\n KP_1 { view-tag 5; }\n Mod+Shift+2 { view-tag 6; }\n Mod+Shift+at { view-tag 7; }\n}";
    let mut uwc = Uwc::start("shifted", Some(binds));
    assert!(uwc.state()["config_error"].is_null(), "{}", uwc.state()["config_error"]);
    let mut press = |held: &[u32], code: u32| {
        held.iter().for_each(|k| uwc.ok(&format!("key down {k}")));
        uwc.tap(code);
        held.iter().rev().for_each(|k| uwc.ok(&format!("key up {k}")));
        let s = uwc.state();
        s["monitors"][0]["tags"].as_array().unwrap().iter().position(|t| t["active"] == true).unwrap() + 1
    };
    let (ctrl, alt, shift, logo) = (29, 56, 42, 125);
    let (f3, one, two, kp_1, num_lock) = (61, 2, 3, 79, 69);
    assert_eq!(press(&[ctrl, alt], f3), 3);
    assert_eq!(press(&[logo, shift], one), 4);
    assert_eq!(press(&[], kp_1), 4, "without Num Lock it is End");
    assert_eq!(press(&[num_lock], kp_1), 5);
    assert_eq!(press(&[logo, shift], two), 6, "what is on the key goes first");
}

#[test]
fn a_program_in_the_background_does_what_it_offers() {
    let mut uwc = Uwc::start(
        "shortcuts",
        Some(
            "binds {\n Super+A { global-shortcut \"*discord*\" \"talk\" }\n \
             F9 allow-when-locked=true { global-shortcut \"obs\" \"record\" }\n \
             Super+MouseBack { global-shortcut \"obs\" \"record\" }\n}\noptions { open-ms 0 }",
        ),
    );
    assert!(uwc.state()["config_error"].is_null(), "{}", uwc.state()["config_error"]);
    let mut game = uwc.connect();
    game.keyboard();
    let _w = game.window("Game", 200, 150);
    let mut c = uwc.connect();
    let talk = c.offer("com.discord.App", "talk", "Push to talk", "CTRL+space");
    let _record = c.offer("obs", "record", "Start recording", "");
    let _idle = c.offer("obs", "stop", "Stop recording", "");
    let list = uwc.cmd("shortcuts");
    assert_eq!(
        list["shortcuts"][0],
        serde_json::json!({"app_id": "com.discord.App", "id": "talk", "description": "Push to talk",
            "trigger": "CTRL+space", "bound": true})
    );
    let bound = |v: &Value| v["shortcuts"].as_array().unwrap().iter().map(|s| s["bound"] == true).collect::<Vec<_>>();
    assert_eq!(bound(&list), [true, true, false]);
    game.key_log();
    // For as long as the key is down, whatever becomes of the modifier, and the game never hears of the key.
    uwc.ok(&format!("key down {K_SUPER}"));
    uwc.ok(&format!("key down {K_A}"));
    assert_eq!(c.shortcut_log(), ["+talk"]);
    uwc.ok(&format!("key up {K_SUPER}"));
    assert!(c.shortcut_log().is_empty(), "the key is still down");
    uwc.ok(&format!("key up {K_A}"));
    assert_eq!(c.shortcut_log(), ["-talk"]);
    let log = game.key_log();
    assert!(!log.iter().any(|l| l.ends_with(&format!(" {K_A}")) || l == "leave"), "{log:?}");
    // From a script, and on a locked screen when the bind says so.
    uwc.ok("action global-shortcut obs stop");
    assert_eq!(c.shortcut_log(), ["+stop", "-stop"]);
    let mut locker = uwc.connect();
    let output = locker.bind_output();
    let _lock = locker.lock(&output);
    locker.wait_lock("locked");
    uwc.tap(67);
    assert_eq!(c.shortcut_log(), ["+record", "-record"]);
    uwc.ok(&format!("key down {K_SUPER}"));
    uwc.tap(K_A);
    uwc.ok(&format!("key up {K_SUPER}"));
    assert!(c.shortcut_log().is_empty(), "nothing else works on a locked screen");
    talk.destroy();
    c.sync();
    assert_eq!(uwc.cmd("shortcuts")["shortcuts"].as_array().unwrap().len(), 2);
}

#[test]
fn a_shortcut_that_goes_away_while_it_is_held_does_no_harm() {
    let mut uwc = Uwc::start(
        "shortcut-gone",
        Some("binds { Super+A { global-shortcut \"*\" \"talk\" } }\noptions { open-ms 0 }"),
    );
    let mut c = uwc.connect();
    let talk = c.offer("a", "talk", "", "");
    let mut other = uwc.connect();
    let _same = other.offer("a", "talk", "", "");
    uwc.ok(&format!("key down {K_SUPER}"));
    uwc.ok(&format!("key down {K_A}"));
    assert_eq!((c.shortcut_log(), other.shortcut_log()), (vec!["+talk".to_string()], vec!["+talk".to_string()]));
    talk.destroy();
    c.sync();
    drop(c);
    uwc.ok(&format!("key up {K_A}"));
    assert_eq!(other.shortcut_log(), ["-talk"]);
}

#[test]
fn a_key_can_go_to_a_window_that_does_not_have_the_keyboard() {
    let mut uwc = Uwc::start(
        "send-key",
        Some("binds { Super+A { send-key \"Ctrl+M\" \"call*\" } }\noptions { open-ms 0; sloppy-focus false }"),
    );
    assert!(uwc.state()["config_error"].is_null(), "{}", uwc.state()["config_error"]);
    const K_M: u32 = 50;
    const K_CTRL: u32 = 29;
    let mut call = uwc.connect();
    call.keyboard();
    let w = call.window("Call", 200, 150);
    w.toplevel.set_app_id("caller".into());
    call.sync();
    let mut game = uwc.connect();
    game.keyboard();
    let _g = game.window("Game", 200, 150);
    game.sync();
    call.key_log();
    game.key_log();
    let id = |s: &Value, t| win(s, t)["id"].as_u64().unwrap();
    let s = uwc.state();
    let (caller, player) = (id(&s, "Call"), id(&s, "Game"));
    uwc.ok(&format!("focus {player}"));
    call.key_log();
    uwc.ok(&format!("key down {K_SUPER}"));
    uwc.ok(&format!("key down {K_A}"));
    let sent = ["enter", &format!("down {K_CTRL}"), "mods 0x4", &format!("down {K_M}")];
    assert_eq!(call.key_log(), sent);
    uwc.ok(&format!("key up {K_A}"));
    let ended = [&format!("up {K_M}"), &format!("up {K_CTRL}"), "mods 0x0", "leave"];
    assert_eq!(call.key_log(), ended);
    uwc.ok(&format!("key up {K_SUPER}"));
    let log = game.key_log();
    assert!(!log.iter().any(|l| l == "leave" || l.starts_with("down") && l.ends_with(&format!(" {K_A}"))), "{log:?}");
    assert_eq!(win(&uwc.state(), "Game")["focused"], true, "the focus stays where it is");
    // Focused while the key is down: it hears that the loan ends before it gets the keyboard for itself.
    uwc.ok(&format!("key down {K_SUPER}"));
    uwc.ok(&format!("key down {K_A}"));
    uwc.ok(&format!("focus {caller}"));
    let log = call.key_log();
    let words: Vec<&str> = log.iter().map(|l| l.split(' ').next().unwrap()).collect();
    assert_eq!(words, ["enter", "down", "mods", "down", "up", "up", "mods", "leave", "enter", "mods"], "{log:?}");
    uwc.ok(&format!("key up {K_A}"));
    // It has the keyboard now, and Super is down.
    uwc.ok(&format!("key down {K_A}"));
    uwc.ok(&format!("key up {K_A}"));
    let log = call.key_log();
    let want = [
        format!("down {K_CTRL}"),
        "mods 0x4".into(),
        format!("down {K_M}"),
        format!("up {K_M}"),
        format!("up {K_CTRL}"),
        "mods 0x40".into(),
    ];
    assert_eq!(log, want);
    // Typing into a window is not for scripts.
    let refused = uwc.cmd("action send-key M caller")["error"].as_str().unwrap_or_default().to_string();
    assert!(refused.contains("config file only"), "{refused}");
    for wrong in ["\"Mod+M\" \"caller\"", "\"M\"", "\"NoSuchKey\" \"caller\""] {
        std::fs::write(uwc.dir.join("config.kdl"), format!("binds {{ Super+A {{ send-key {wrong} }} }}")).unwrap();
        uwc.cmd("reload");
        assert!(!uwc.state()["config_error"].is_null(), "{wrong}");
    }
}
