//! Several monitors: where they are, off and on, night lights, refresh rates.

use super::*;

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

/// All views begin at the same part of the canvas, so a window shows on every monitor until one is panned.
#[test]
fn what_you_do_with_a_window_that_shows_twice_happens_where_you_are() {
    let mut uwc = Uwc::start_screens("mon-both", "1000x600,1000x600");
    for ms in ["view-ms", "move-ms", "open-ms"] {
        uwc.ok(&format!("set {ms} 0"));
    }
    let mut p = Pointer::new(&uwc);
    let mut c = uwc.connect();
    let (_a, _b) = (c.window("A", 300, 200), c.window("B", 300, 200));
    let qh = c.queue.handle();
    let scales: wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let _scale = scales.get_fractional_scale(&_a.surface, &qh, ());
    p.by(&mut uwc, 1400.0, 290.0);
    let s = uwc.state();
    let id = win(&s, "A")["id"].clone();
    assert_eq!((focused_monitor(&s).as_str(), win(&s, "A")["monitor"].as_str()), ("HEADLESS-2", Some("HEADLESS-2")));

    // The keyboard goes to another window: the pointer too, but not to the other monitor.
    for title in ["A", "B"] {
        uwc.ok(&format!("focus {}", win(&s, title)["id"]));
        let s = uwc.state();
        assert_eq!((focused_monitor(&s).as_str(), cursor(&s).0 >= 1000.0), ("HEADLESS-2", true));
    }
    // Its own scale: around its middle, as this monitor shows it.
    uwc.ok("pan 50 0");
    let middle = |s: &Value| {
        let ((x, y, w, h), scale) = (rect4(s, "A"), num(&win(s, "A")["scale"]));
        (x + (w as f64 * scale) as i64 / 2, y + (h as f64 * scale) as i64 / 2)
    };
    let before = middle(&uwc.state());
    uwc.ok(&format!("window-scale {id} 0.5"));
    let after = middle(&uwc.state());
    assert!((before.0 - after.0).abs() <= 1 && (before.1 - after.1).abs() <= 1, "{before:?} {after:?}");
    uwc.ok(&format!("fullscreen {id}"));
    assert_eq!(win(&uwc.state(), "A")["monitor"], "HEADLESS-2");
    uwc.ok(&format!("unfullscreen {id}"));

    // It is drawn as sharp as the sharpest of them needs, whichever is in use.
    uwc.ok(&format!("window-scale {id} 1"));
    uwc.ok("scale HEADLESS-2 1.25");
    c.sync();
    assert_eq!(c.app.frac, Some(150));
    p.by(&mut uwc, -900.0, 0.0);
    assert_eq!(focused_monitor(&uwc.state()), "HEADLESS-1");
    c.sync();
    assert_eq!(c.app.frac, Some(150));
}

fn focused_monitor(s: &Value) -> String {
    s["selmon"].as_str().unwrap().to_string()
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
    assert!(a.configure(true, &[Want { at: Some((0, 600)), ..one }, Want { at: Some((0, 0)), ..two }]));
    assert_eq!(places(&uwc.state())[1].1, 1000, "a test changes nothing");
    assert!(a.configure(false, &[Want { at: Some((0, 600)), ..one }, Want { at: Some((0, 0)), ..two }]));
    a.sync();
    let s = uwc.state();
    assert_eq!(places(&s), [("HEADLESS-1".into(), 0, 600, 1000, 600), ("HEADLESS-2".into(), 0, 0, 800, 600)]);
    assert_eq!((focused_monitor(&s).as_str(), cursor(&s)), ("HEADLESS-1", (600.0, 900.0)));
    assert_eq!((a.head("HEADLESS-1").position, a.head("HEADLESS-2").position), ((0, 600), (0, 0)));
    assert_eq!(a.state.heads.len(), heads, "the same heads, updated");

    // Applying what is there already is no news (kanshi applies again on every `done`).
    let dones = a.state.dones;
    assert!(a.configure(false, &[Want { at: Some((0, 600)), ..one }, Want { at: Some((0, 0)), ..two }]));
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
    assert!(!a.configure(false, &[Want { at: Some((i32::MAX, 0)), ..one }]));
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
    assert!(a.configure(false, &[one.clone(), Want { off: true, ..two }]));
    a.sync();
    c.sync();
    let s = uwc.state();
    assert_eq!(places(&s), [("HEADLESS-1".into(), 0, 0, 1000, 600)]);
    assert_eq!((focused_monitor(&s).as_str(), cursor(&s)), ("HEADLESS-1", (999.0, 300.0)));
    assert_eq!(c.app.layers_closed, 1);
    assert!(!a.head("HEADLESS-2").enabled && a.head("HEADLESS-1").enabled);
    // The last one cannot be turned off.
    assert!(!a.configure(false, &[Want { off: true, ..one }, Want { off: true, ..two }]));
    assert!(!a.configure(false, &[Want { off: true, ..one }]));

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
    assert!(a.configure(false, &[Want { off: true, ..one }, two]));
    let s = uwc.state();
    assert_eq!((focused_monitor(&s).as_str(), cursor(&s)), ("HEADLESS-2", (99.0, 300.0)));
}

/// The one that has its monitor's number then is a smaller one.
#[test]
fn a_maximized_window_does_not_mind_which_other_monitors_there_are() {
    let mut uwc = Uwc::start_screens("mon-maximized", "1000x600,900x600,700x500");
    uwc.ok("set move-ms 0");
    let mut a = Arranger::new(&uwc);
    let mut p = Pointer::new(&uwc);
    p.by(&mut uwc, 800.0, 0.0);
    let mut c = uwc.connect();
    let mut w = c.window("A", 300, 200);
    w.toplevel.set_maximized();
    c.follow_configure("A", &mut w);
    let s = uwc.state();
    assert_eq!((focused_monitor(&s).as_str(), rect4(&s, "A")), ("HEADLESS-2", (2, 2, 896, 596)));
    let want = |name, off| Want { name, off, ..Want::default() };
    for off in [true, false] {
        assert!(a.configure(false, &[want("HEADLESS-1", off), want("HEADLESS-2", false), want("HEADLESS-3", false)]));
        c.follow_configure("A", &mut w);
        assert_eq!(rect4(&uwc.state(), "A"), (2, 2, 896, 596));
    }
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
    p.p.button(1, 0x110, wl_pointer::ButtonState::Pressed);
    p.p.button(1, 0x110, wl_pointer::ButtonState::Released);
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
fn a_monitor_shows_what_another_one_shows() {
    let mut uwc = Uwc::start_full(
        "mirror",
        Some("monitor \"HEADLESS-2\" { mirror \"HEADLESS-1\" }"),
        &std::env::temp_dir().join(format!("uwc-test-{}-mirror/state", std::process::id())),
        "1000x600,800x600,640x480",
    );
    // The monitors, each with those that show the same.
    let who = |uwc: &mut Uwc| -> Vec<(String, Vec<String>)> {
        let word = |v: &Value| v.as_str().unwrap().to_string();
        let of = |m: &Value| (word(&m["name"]), m["mirrors"].as_array().unwrap().iter().map(word).collect());
        uwc.state()["monitors"].as_array().unwrap().iter().map(of).collect()
    };
    let is = |all: &[(&str, &[&str])]| -> Vec<(String, Vec<String>)> {
        all.iter()
            .map(|(m, its)| (format!("HEADLESS-{m}"), its.iter().map(|o| format!("HEADLESS-{o}")).collect()))
            .collect()
    };
    assert_eq!(who(&mut uwc), is(&[("1", &["2"]), ("3", &[])]));
    let c = uwc.connect();
    let outputs = |c: &Client| c.globals.contents().clone_list().iter().filter(|g| g.interface == "wl_output").count();
    assert_eq!(outputs(&c), 2, "programs do not hear of it");
    assert_eq!(uwc.state()["monitors"][1]["x"], 1000, "it has no place of its own");

    uwc.ok("mirror HEADLESS-3 HEADLESS-2");
    assert_eq!(who(&mut uwc), is(&[("1", &["2", "3"])]), "a mirror of a mirror");
    assert!(uwc.cmd("scale HEADLESS-2 2")["error"].as_str().unwrap().contains("mirrors"));
    uwc.ok("mirror HEADLESS-1 HEADLESS-2");
    assert_eq!(who(&mut uwc), is(&[("2", &["1", "3"])]), "the other way round");
    uwc.ok("mirror HEADLESS-1 off");
    uwc.ok("mirror HEADLESS-3 off");
    assert_eq!(who(&mut uwc), is(&[("2", &[]), ("1", &[]), ("3", &[])]));
    for bad in
        ["mirror HEADLESS-1 HEADLESS-1", "mirror HEADLESS-1 HEADLESS-9", "mirror HEADLESS-9 HEADLESS-1", "mirror"]
    {
        assert!(uwc.cmd(bad)["error"].is_string(), "{bad}");
    }

    // All of them at once, with a key.
    uwc.ok("action mirror-monitors");
    assert_eq!(who(&mut uwc)[0].1.len(), 2);
    assert_eq!(who(&mut uwc).len(), 1);
    uwc.ok("action mirror-monitors");
    assert_eq!(who(&mut uwc).len(), 3);

    // To programs that arrange monitors it is one that is off, which they can turn on.
    uwc.ok("mirror HEADLESS-1 HEADLESS-2");
    let mut a = Arranger::new(&uwc);
    assert!(!a.head("HEADLESS-1").enabled);
    let all = |on: bool| {
        [
            Want { name: "HEADLESS-1", off: !on, ..Want::default() },
            Want { name: "HEADLESS-2", ..Want::default() },
            Want { name: "HEADLESS-3", ..Want::default() },
        ]
    };
    assert!(a.configure(false, &all(false)));
    assert_eq!(who(&mut uwc).len(), 2, "as it was");
    assert_eq!(who(&mut uwc)[0].1, ["HEADLESS-1"]);
    a.sync();
    assert!(a.configure(false, &all(true)));
    assert_eq!(who(&mut uwc).len(), 3);
}

#[test]
fn a_game_that_asks_for_it_tears() {
    let rules = r#"rule { match title="game"; tearing "asked" }
        rule { match title="old game"; tearing "on" }"#;
    let mut uwc = Uwc::start("tearing", Some(rules));
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let manager: wp_tearing_control_manager_v1::WpTearingControlManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let tears = |uwc: &mut Uwc| uwc.state()["monitors"][0]["tearing"].as_bool().unwrap();
    let game = c.window("game", 300, 200);
    let id = win(&uwc.state(), "game")["id"].clone();
    uwc.ok(&format!("fullscreen {id}"));
    c.sync();
    assert!(!tears(&mut uwc), "it did not ask");
    let control = manager.get_tearing_control(&game.surface, &qh, ());
    control.set_presentation_hint(wp_tearing_control_v1::PresentationHint::Async);
    c.sync();
    assert!(!tears(&mut uwc), "from the next commit on");
    game.surface.commit();
    c.sync();
    uwc.wait("it asks", |s| s["monitors"][0]["tearing"] == true);
    uwc.ok(&format!("unfullscreen {id}"));
    uwc.wait("not in a window", |s| s["monitors"][0]["tearing"] == false);
    uwc.ok(&format!("fullscreen {id}"));
    uwc.wait("fullscreen again", |s| s["monitors"][0]["tearing"] == true);
    control.destroy();
    game.surface.commit();
    c.sync();
    uwc.wait("no longer asked", |s| s["monitors"][0]["tearing"] == false);

    // The hint of a part of the window counts, and a window without a rule does not get it.
    let part = c.app.compositor.create_surface(&qh, ());
    let subcompositor: wl_subcompositor::WlSubcompositor = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let sub = subcompositor.get_subsurface(&part, &game.surface, &qh, ());
    sub.set_desync();
    let again = manager.get_tearing_control(&part, &qh, ());
    again.set_presentation_hint(wp_tearing_control_v1::PresentationHint::Async);
    part.commit();
    game.surface.commit();
    c.sync();
    uwc.wait("a part of it", |s| s["monitors"][0]["tearing"] == true);
    let _plain = c.window("plain", 300, 200);
    let id = win(&uwc.state(), "plain")["id"].clone();
    uwc.ok(&format!("fullscreen {id}"));
    uwc.wait("under another", |s| s["monitors"][0]["tearing"] == false);
    let _old = c.window("old game", 300, 200);
    let id = win(&uwc.state(), "old game")["id"].clone();
    uwc.ok(&format!("fullscreen {id}"));
    uwc.wait("without asking", |s| s["monitors"][0]["tearing"] == true);

    manager.get_tearing_control(&part, &qh, ());
    assert!(c.queue.roundtrip(&mut c.app).is_err(), "one for each surface");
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

/// A program hears of a monitor and asks for it when it has just gone again. That must not be its end: for Xwayland it
/// would be the end of every X11 program.
#[test]
fn asking_for_a_monitor_that_has_just_gone_does_no_harm() {
    let mut uwc = Uwc::start_screens("mon-late", "1000x600,800x600");
    let mut a = Arranger::new(&uwc);
    let (one, two) = (Want { name: "HEADLESS-1", ..Want::default() }, Want { name: "HEADLESS-2", ..Want::default() });
    let mut c = uwc.connect();
    let outputs = c.globals.contents().with_list(|l| {
        l.iter().filter(|g| g.interface == "wl_output").map(|g| (g.name, g.version)).collect::<Vec<_>>()
    });
    assert_eq!(outputs.len(), 2);
    assert!(a.configure(false, &[one, Want { off: true, ..two }]));
    assert_eq!(uwc.state()["monitors"].as_array().unwrap().len(), 1);
    // The client has not looked at its messages since.
    for (name, version) in outputs {
        let _: wl_output::WlOutput = c.globals.registry().bind(name, version, &c.queue.handle(), ());
    }
    c.queue.roundtrip(&mut c.app).expect("still connected");
    let _w = c.window("A", 300, 200);
    uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    // Who comes later does not see it at all.
    let new = uwc.connect();
    assert_eq!(new.globals.contents().with_list(|l| l.iter().filter(|g| g.interface == "wl_output").count()), 1);
}

#[test]
fn a_monitor_is_known_by_its_own_name() {
    // What is said about the monitor goes over what is said about its port, also when that comes later.
    let config = "monitor \"uwc headless 1\" { scale 2 }\nmonitor \"HEADLESS-1\" { scale 1.25 }\n\
                  monitor \"uwc headless\" { scale 1.75 }";
    let state = std::env::temp_dir().join(format!("uwc-test-{}-monitor-id/state", std::process::id()));
    let mut uwc = Uwc::start_full("monitor-id", Some(config), &state, "1000x600,800x600");
    let of = |uwc: &mut Uwc, key: &str| -> Vec<Value> {
        uwc.state()["monitors"].as_array().unwrap().iter().map(|m| m[key].clone()).collect()
    };
    assert_eq!(of(&mut uwc, "id"), ["uwc headless 1", "uwc headless 2"]);
    assert_eq!(of(&mut uwc, "scale"), [2.0, 1.0], "a name that both have is nobody's");
    // They are still known after a reload; what is set while running is about the same monitor.
    let file = uwc.dir.join("config.kdl");
    std::fs::write(&file, "monitor \"uwc headless 2\" { scale 1.5; vrr \"on\" }").unwrap();
    uwc.ok("reload");
    assert_eq!(of(&mut uwc, "scale"), [1.0, 1.5]);
    uwc.ok("vrr HEADLESS-2 off");
    assert_eq!(
        (of(&mut uwc, "vrr"), of(&mut uwc, "scale")),
        (vec!["off".into(), "off".into()], vec![1.0.into(), 1.5.into()])
    );
    std::fs::write(&file, "monitor \"HEADLESS-2\" { mirror \"uwc headless 1\" }").unwrap();
    uwc.ok("reload");
    assert_eq!(of(&mut uwc, "mirrors"), [serde_json::json!(["HEADLESS-2"])]);
}
