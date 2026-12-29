//! Opening, closing, focus, fullscreen, maximized, pinned, minimized.

use super::*;

#[test]
fn focus_ms_is_an_option_and_focus_still_works() {
    let mut uwc = Uwc::start("focusfade", Some("options { focus-ms 120 }"));
    assert_eq!(uwc.cmd("get focus-ms")["value"], 120.0);
    let mut c = uwc.connect();
    let _a = c.window("fa", 100, 100);
    let _b = c.window("fb", 100, 100);
    let s = uwc.wait("two windows", |s| s["windows"].as_array().map(Vec::len) == Some(2));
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
            .args(["--ignored", "--exact", "windows::helper_program"])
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

const STILL: &str = "options { open-ms 0\n move-ms 0\n view-ms 0 }\n";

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
        let mut w = c.window_asking("A", 300, 200, xdg_toplevel::XdgToplevel::set_maximized);
        assert_eq!(rect4(&uwc.state(), "A"), (0, 0, 1000, 600));
        // It has no other size to go back to: it picks one, and is put in the middle.
        w.toplevel.unset_maximized();
        c.redraw("A", &mut w, 320, 240);
        assert_eq!(rect4(&uwc.state(), "A"), (340, 180, 320, 240));
        let _no = c.window_asking("no", 300, 200, xdg_toplevel::XdgToplevel::set_maximized);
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
