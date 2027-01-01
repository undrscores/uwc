//! `uwc msg`: the state, the commands, the subscribers.

use super::*;

#[test]
fn state_shape_and_defaults() {
    let mut uwc = Uwc::start("shape", None);
    let s = uwc.state();
    assert_eq!(s["event"], "state");
    assert_eq!(s["config_error"], Value::Null);
    assert!(s["protocol"].as_u64().unwrap() >= 1);
    let m = &s["monitors"][0];
    assert_eq!(m["tags"].as_array().unwrap().len(), 9);
    assert_eq!((num(&m["width"]), num(&m["height"])), (1000.0, 600.0));
    assert_eq!(m["viewport"]["zoom"], 1.0);
    assert_eq!(m["tags"][0]["active"], true);
    assert!(s["windows"].as_array().unwrap().is_empty());
    assert_eq!(s["backend"], "headless");
    let version = Command::new(env!("CARGO_BIN_EXE_uwc")).arg("--version").output().unwrap().stdout;
    assert_eq!(format!("uwc {}\n", s["version"].as_str().unwrap()), String::from_utf8(version).unwrap());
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
fn minimap_reports_tag_bounds_and_windows() {
    let mut uwc = Uwc::start("minimap", None);
    let mut c = uwc.connect();
    let _a = c.window("alpha", 400, 300);
    let _b = c.window("beta", 200, 100);
    let s = uwc.wait("two windows", |s| s["windows"].as_array().map(Vec::len) == Some(2));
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
    // What draws, and changes nothing else, is not news: a film is on for hours.
    let mut c = uwc.connect();
    let mut w = c.window("film", 300, 200);
    assert!(told().0 >= 1);
    for i in 0..20 {
        c.redraw(&format!("film-{i}"), &mut w, 300, 200);
        c.sync();
        std::thread::sleep(Duration::from_millis(16));
    }
    assert_eq!(told().0, 0);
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

    // wait says nothing and is there until uwc is not.
    let mut wait = Command::new(env!("CARGO_BIN_EXE_uwc"));
    let mut wait = wait.args(["msg", "wait"]).env("UWC_SOCKET", &sock).stdout(Stdio::piped()).spawn().unwrap();
    uwc.ok("pan 7 0");
    std::thread::sleep(Duration::from_millis(100));
    assert!(wait.try_wait().unwrap().is_none(), "uwc is still there");
    uwc.quit();
    let out = wait.wait_with_output().unwrap();
    assert!(out.status.success() && out.stdout.is_empty(), "{out:?}");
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
fn a_button_and_the_wheel_can_be_picked() {
    use wayland_client::protocol::wl_pointer::{Axis, AxisSource};
    use wl_pointer::ButtonState::{Pressed, Released};
    let config = "options { open-ms 0; move-ms 0; view-ms 0 }\nbinds { Mod+MouseLeft { drag-move; }\n Mod+WheelDown { view 3; } }";
    let mut uwc = Uwc::start("pick-button", Some(config));
    let mut c = uwc.connect();
    let _a = c.window("A", 300, 200);
    let _b = c.window("B", 300, 200);
    let (a, b) = (win(&uwc.state(), "A")["id"].clone(), win(&uwc.state(), "B")["id"].clone());
    uwc.ok(&format!("move {a} 100 100"));
    uwc.ok(&format!("move {b} 600 100"));
    uwc.ok("home");
    let mut p = Pointer::new(&uwc);
    let path = uwc.dir.join(format!("uwc-{}.sock", uwc.display));
    let mut ask = UnixStream::connect(path).unwrap();
    ask.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut answers = BufReader::new(ask.try_clone().unwrap());
    let mut say = |line: String| ask.write_all((line + "\n").as_bytes()).unwrap();
    let mut answer = || -> Value {
        let mut l = String::new();
        answers.read_line(&mut l).unwrap();
        serde_json::from_str(&l).unwrap()
    };
    let at = |uwc: &mut Uwc, t: &str| win(&uwc.state(), t)["x"].as_f64().unwrap();
    let mut drag = |uwc: &mut Uwc, x: f64, held: bool| {
        p.to(uwc, x, 150.0);
        if held {
            uwc.ok("key down 125");
        }
        p.press(uwc, 0x110, Pressed);
        p.to(uwc, x + 50.0, 150.0);
        p.press(uwc, 0x110, Released);
        if held {
            uwc.ok("key up 125");
        }
    };
    say(format!("pick-button {a}"));
    std::thread::sleep(Duration::from_millis(50));
    // Over another window, and without a modifier, it does what it always does.
    drag(&mut uwc, 650.0, true);
    assert_eq!(at(&mut uwc, "B"), 650.0);
    drag(&mut uwc, 150.0, false);
    drag(&mut uwc, 150.0, true);
    let got = answer();
    assert_eq!((got["event"].clone(), got["button"].clone()), ("picked-button".into(), "Super+MouseLeft".into()));
    assert_eq!(at(&mut uwc, "A"), 100.0, "it was not done");
    drag(&mut uwc, 150.0, true);
    assert_eq!(at(&mut uwc, "A"), 150.0, "once");
    say(format!("pick-button {a}"));
    say("pick-button off".into());
    assert_eq!(answer()["ok"], true);
    drag(&mut uwc, 200.0, true);
    assert_eq!(at(&mut uwc, "A"), 200.0);
    say("pick-button 999".into());
    assert_eq!(answer()["error"], "no window 999");
    // The wheel, and what it still turns after that.
    say(format!("pick-button {a}"));
    std::thread::sleep(Duration::from_millis(50));
    let mut p = Pointer::new(&uwc);
    p.to(&mut uwc, 300.0, 150.0);
    uwc.ok("key down 125");
    for _ in 0..3 {
        p.p.axis_source(AxisSource::Wheel);
        p.p.axis(1, Axis::VerticalScroll, 15.0);
        p.p.frame();
    }
    p.c.sync();
    uwc.ok("key up 125");
    assert_eq!(answer()["button"], "Super+WheelDown");
    assert_eq!(uwc.state()["monitors"][0]["tags"][0]["active"], true, "nor was the rest");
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
fn a_command_about_a_window_that_is_not_there_says_so() {
    let mut uwc = Uwc::start("nowindow", None);
    for cmd in [
        "get-window ID",
        "focus ID",
        "summon ID",
        "send ID 2",
        "close ID",
        "move ID 1 1",
        "resize ID 100 100",
        "float ID",
        "unfloat ID",
        "pin ID",
        "unpin ID",
        "above ID",
        "unabove ID",
        "minimize ID",
        "restore ID",
        "fullscreen ID",
        "unfullscreen ID",
        "windowed-fullscreen ID",
        "urgent ID",
        "not-urgent ID",
        "maximize ID",
        "unmaximize ID",
        "window-scale ID 2",
    ] {
        assert_eq!(uwc.cmd(&cmd.replace("ID", "999"))["error"], "no window 999", "{cmd}");
    }
}

#[test]
fn describe_tells_about_every_option() {
    let config = "options { corner-radius 3; focus-gradient \"#ff0000\" \"#00ff00\" angle=45; }";
    let mut uwc = Uwc::start("describe", Some(config));
    let d = uwc.cmd("describe");
    assert_eq!(d["event"], "described");
    let options = d["options"].as_array().unwrap();
    let find = |name: &str| options.iter().find(|o| o["name"] == name).unwrap();
    let corner = find("corner-radius");
    assert_eq!((corner["kind"].as_str(), corner["value"].as_f64()), (Some("number"), Some(3.0)));
    assert!(corner["range"][1].as_f64().unwrap() > 0.0 && !corner["about"].as_str().unwrap().is_empty());
    assert_eq!(find("focus-gradient")["value"]["angle"], 45.0);
    assert_eq!(find("background-grid")["words"][0], "none");
    // As many as `get` has.
    assert_eq!(options.len(), uwc.cmd("get")["options"].as_object().unwrap().len());
    assert!(std::path::Path::new(d["config"].as_str().unwrap()).exists());
}

#[test]
fn a_program_that_is_busy_gets_its_answers_later() {
    let mut uwc = Uwc::start("busy", None);
    let connect = || {
        let s = UnixStream::connect(uwc.dir.join(format!("uwc-{}.sock", uwc.display))).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s
    };
    let (mut busy, mut never) = (connect(), connect());
    for i in 0..30 {
        writeln!(busy, "describe").unwrap();
        writeln!(busy, "get gap-{i}").unwrap();
    }
    assert_eq!(uwc.state()["event"], "state", "others do not wait for it");
    let mut lines = BufReader::new(busy).lines().map(|l| serde_json::from_str::<Value>(&l.unwrap()).unwrap());
    for i in 0..30 {
        assert_eq!(lines.next().unwrap()["event"], "described");
        assert!(lines.next().unwrap()["error"].as_str().unwrap().contains(&format!("gap-{i}")), "in their order");
    }
    // One that never reads is let go, and not remembered for ever.
    let start = Instant::now();
    while writeln!(never, "describe").is_ok() {
        assert!(start.elapsed() < Duration::from_secs(60), "it is still there");
    }
    assert_eq!(uwc.state()["event"], "state");
}
