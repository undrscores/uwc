//! Panning, zooming, tags and going back and forward.

use super::*;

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
fn zooming_leaves_what_is_under_the_pointer_where_it_is() {
    let mut uwc = Uwc::start("zoom-anchor", Some("options { view-ms 400\n open-ms 0\n move-ms 0 }"));
    let mut p = Pointer::new(&uwc);
    p.to(&mut uwc, 800.0, 150.0);
    let under = |s: &Value| {
        let v = &s["monitors"][0]["viewport"];
        let z = num(&v["zoom"]);
        (800.0 / z + num(&v["x"]), 150.0 / z + num(&v["y"]), z)
    };
    let (x, y, z0) = under(&uwc.state());
    let still = |s: &Value, what: &str| {
        let (nx, ny, z) = under(s);
        assert!((nx - x).abs() * z < 1.0 && (ny - y).abs() * z < 1.0, "{what}: {x},{y} became {nx},{ny} at zoom {z}");
        z
    };
    // Fingers: at once. Steps of a wheel or a key: on every frame on the way there.
    uwc.ok("pinch-begin 2");
    for by in ["1.1", "1.3", "1.7"] {
        uwc.ok(&format!("pinch-update 0 0 {by}"));
        still(&uwc.state(), "while pinching");
    }
    uwc.ok("pinch-end");
    let z1 = still(&uwc.state(), "after it");
    assert!((z1 - z0 * 1.7).abs() < 1e-6);
    uwc.ok("action zoom 0.8");
    uwc.ok("action zoom 0.8");
    let mut on_the_way = 0;
    loop {
        let s = uwc.state();
        let z = still(&s, "on the way");
        on_the_way += u32::from(z < z1);
        if s["monitors"][0]["view_moving"] == false {
            break;
        }
    }
    assert!(on_the_way > 3, "it did glide");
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
fn zones_are_named_places_on_a_canvas() {
    let config = "options { view-ms 0; view-history-ms 0; }\nzone \"mail\" { tag 2; position 5000 0; size 2000 1200 }";
    let mut uwc = Uwc::start("zones", Some(config));
    let view = |uwc: &mut Uwc| {
        let s = uwc.state();
        let v = &s["monitors"][0]["viewport"];
        let tag = s["monitors"][0]["tags"].as_array().unwrap().iter().position(|t| t["active"] == true).unwrap() + 1;
        (tag, num(&v["x"]), num(&v["y"]), num(&v["zoom"]))
    };
    // To its tag, and it fills the screen of 1000x600.
    uwc.ok("zone goto mail");
    assert_eq!(view(&mut uwc), (2, 5000.0, 0.0, 0.5));
    // What the screen shows is a zone, whose name may have spaces.
    uwc.ok("view 1");
    uwc.ok("panto -300 40");
    uwc.ok("zoom 2 0 0");
    let saved = view(&mut uwc);
    uwc.ok("zone save side project");
    uwc.ok("home");
    uwc.ok("view 3");
    uwc.ok("action zone-goto \"side project\"");
    assert_eq!(view(&mut uwc), saved);
    uwc.ok("back");
    assert_eq!(view(&mut uwc).0, 3, "going to one is a step in the history");
    // One saved with the name of the config's goes over it, until it is removed.
    uwc.ok("zone set 4 0 0 1000 600 mail");
    let zones = |uwc: &mut Uwc| uwc.state()["zones"].clone();
    let mail = zones(&mut uwc)[0].clone();
    let want = serde_json::json!(
        {"name": "mail", "tag": 4, "x": 0.0, "y": 0.0, "width": 1000.0, "height": 600.0, "saved": true}
    );
    assert_eq!(mail, want);
    uwc.ok("zone remove mail");
    assert_eq!((zones(&mut uwc)[0]["tag"].clone(), zones(&mut uwc)[0]["saved"].clone()), (2.into(), false.into()));
    let no = uwc.cmd("zone remove mail");
    assert!(no["error"].as_str().unwrap().contains("config"), "{no}");
    assert!(uwc.cmd("zone goto mial")["error"].as_str().unwrap().contains("mail"));
    for bad in
        ["zone", "zone save", "zone goto", "zone set 1 0 0 10 10", "zone set 0 0 0 10 10 x", "zone set 1 0 0 0 10 x"]
    {
        assert!(uwc.cmd(bad)["error"].is_string(), "should refuse: {bad}");
    }
    // The saved ones are there again after a restart.
    uwc.ok("session save");
    let session = std::fs::read_to_string(uwc.dir.join("state/uwc/session.json")).unwrap();
    assert!(session.contains("side project") && !session.contains("mail"), "{session}");
}

#[test]
fn the_view_fits_a_window_or_all_that_hang_together() {
    let mut uwc = Uwc::start("fit", Some("options { view-ms 0; move-ms 0; open-ms 0; fit-margin 50; }"));
    let mut c = uwc.connect();
    let _w: Vec<Window> = ["A", "B", "C"].iter().map(|t| c.window(t, 200, 100)).collect();
    let s = uwc.wait("three", |s| s["windows"].as_array().unwrap().len() == 3);
    let id = |t: &str| win(&s, t)["id"].as_u64().unwrap();
    for (t, x, y) in [("A", 0, 0), ("B", 210, 0), ("C", 5000, 0)] {
        uwc.ok(&format!("move {} {x} {y}", id(t)));
    }
    let view = |uwc: &mut Uwc| {
        let v = uwc.state()["monitors"][0]["viewport"].clone();
        (num(&v["x"]), num(&v["y"]), num(&v["zoom"]))
    };
    // 1000 px less 2 times 50, over 200.
    uwc.ok(&format!("fit {}", id("A")));
    assert_eq!(view(&mut uwc).2, 4.5);
    assert_eq!(win(&uwc.state(), "A")["focused"], true);
    uwc.ok(&format!("fit-group {}", id("B")));
    let (x, y, zoom) = view(&mut uwc);
    assert!((zoom - 900.0 / 410.0).abs() < 1e-9, "{zoom}");
    let middle = (x + 500.0 / zoom, y + 300.0 / zoom);
    assert!((middle.0 - 205.0).abs() < 0.5 && (middle.1 - 50.0).abs() < 0.5, "in the middle: {middle:?}");
    // Not larger than life, and still in the middle.
    uwc.ok("set fit-zoom-max 1");
    uwc.ok("action fit-window");
    assert_eq!(view(&mut uwc), (310.0 - 500.0, 50.0 - 300.0, 1.0));
    assert!(uwc.cmd("fit 9999")["error"].is_string());
    // The overview does not blow up what is small either.
    uwc.ok(&format!("move {} 420 0", id("C")));
    uwc.ok("overview");
    assert_eq!(view(&mut uwc).2, 1.0);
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

/// Each monitor has a zoom of its own, and one that moves meanwhile is no reason to forget the other.
#[test]
fn a_very_long_window_is_not_asked_for_a_picture_that_no_video_card_takes() {
    let mut uwc = Uwc::start("sharp-long", Some("options { view-ms 0; zoom-settle-ms 0; zoom-render-scale-max 8 }"));
    let mut c = uwc.connect();
    let w = c.window("Long", 300, 6000);
    uwc.wait("Long", |s| !s["windows"].as_array().unwrap().is_empty());
    let qh = c.queue.handle();
    let mgr: wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let _fs = mgr.get_fractional_scale(&w.surface, &qh, ());
    for (zoom, scale) in [("2.5", 300), ("4", 240), ("1", 120)] {
        uwc.ok(&format!("zoom {zoom}"));
        std::thread::sleep(Duration::from_millis(200));
        c.sync();
        assert_eq!(c.app.frac, Some(scale), "zoom {zoom}");
    }
}

#[test]
fn two_monitors_zoom_at_once() {
    let mut uwc = Uwc::start_screens("sharp-both", "1000x600,1000x600");
    uwc.ok("set view-ms 0");
    let mut c = uwc.connect();
    let w = c.window("A", 300, 200);
    let s = uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let on = win(&s, "A")["monitor"].as_str().unwrap().to_string();
    let qh = c.queue.handle();
    let mgr: wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let _fs = mgr.get_fractional_scale(&w.surface, &qh, ());
    uwc.ok("zoom 2");
    let p = c.virtual_pointer();
    let on_the_left = uwc.state()["selmon"] == "HEADLESS-1";
    p.motion(1, if on_the_left { 1000.0 } else { -1000.0 }, 0.0);
    p.frame();
    c.sync();
    uwc.ok("zoom 1.5");
    let s = uwc.state();
    let zoom = |m: &Value| (m["name"] == on.as_str(), num(&m["viewport"]["zoom"]));
    let mut zooms: Vec<_> = s["monitors"].as_array().unwrap().iter().map(zoom).collect();
    zooms.sort_by_key(|z| z.0);
    assert_eq!(zooms, [(false, 1.5), (true, 2.0)], "both, in less than zoom-settle-ms");
    std::thread::sleep(Duration::from_millis(400));
    c.sync();
    assert_eq!(c.app.frac, Some(240), "the window is told what its own monitor shows");
}

#[test]
fn dragging_over_a_wallpaper_pans_the_canvas() {
    use wayland_client::protocol::wl_pointer::ButtonState;
    let mut uwc = Uwc::start("wallpan", Some("options { view-ms 0 }"));
    let mut c = uwc.connect();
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
    let p = c.virtual_pointer();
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
fn dragging_over_click_through_shell_layers_pans_the_canvas() {
    use wayland_client::protocol::wl_pointer::ButtonState;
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
    let p = c.virtual_pointer();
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

#[test]
fn without_zoom_the_canvas_stays_at_zoom_1() {
    let mut uwc = Uwc::start("no-zoom", Some("options { view-ms 0 }"));
    let mut c = uwc.connect();
    let _a = c.window("A", 300, 200);
    let _b = c.window("B", 300, 200);
    let s = uwc.wait("two", |s| s["windows"].as_array().unwrap().len() == 2);
    let ib = win(&s, "B")["id"].as_u64().unwrap();
    uwc.ok(&format!("move {ib} 3000 2000"));
    let view = |uwc: &mut Uwc| {
        let v = uwc.state()["monitors"][0]["viewport"].clone();
        (num(&v["x"]), num(&v["y"]), num(&v["zoom"]))
    };
    let pinch = |uwc: &mut Uwc, scale: f64| {
        uwc.ok("pinch-begin 2");
        uwc.ok(&format!("pinch-update 0 0 {scale}"));
        uwc.ok("pinch-end");
    };
    // What was zoomed on this tag and another one, and a bookmark.
    uwc.ok("view 2");
    uwc.ok("zoom 0.3");
    uwc.ok("view 1");
    uwc.ok("zoom 0.5");
    uwc.ok("bookmark save 1");
    uwc.ok("set zoom false");
    assert_eq!(view(&mut uwc).2, 1.0);
    uwc.ok("view 2");
    assert_eq!(view(&mut uwc).2, 1.0, "the other tag too");
    uwc.ok("view 1");
    let at = view(&mut uwc);
    assert!(uwc.cmd("zoom 2").get("error").is_some());
    for cmd in ["zoom 1", "action zoom 0.8", "action zoom 1.25", "action zoom-reset"] {
        uwc.ok(cmd);
    }
    pinch(&mut uwc, 0.5);
    pinch(&mut uwc, 2.0);
    assert_eq!(view(&mut uwc), at, "nothing zooms, and nothing moves");
    uwc.ok("bookmark goto 1");
    assert_eq!(view(&mut uwc).2, 1.0);
    uwc.ok("pan 100 0");
    assert_eq!(view(&mut uwc).2, 1.0);
    // A window is centered instead of fitted.
    uwc.ok(&format!("fit {ib}"));
    let (x, y, z) = view(&mut uwc);
    let (w, h) = (num(&uwc.state()["monitors"][0]["width"]), num(&uwc.state()["monitors"][0]["height"]));
    assert_eq!((x + w / 2.0, y + h / 2.0, z), (3150.0, 2100.0, 1.0));
    // The overview zooms out, goes on while the view pans, and goes back.
    let before = view(&mut uwc);
    uwc.ok("overview");
    assert!(view(&mut uwc).2 < 0.5);
    uwc.ok("swipe-begin 3");
    uwc.ok("swipe-update 30 0");
    uwc.ok("swipe-end");
    assert!(view(&mut uwc).2 < 0.5);
    std::thread::sleep(Duration::from_millis(400)); // (no settling takes it to zoom 1)
    assert!(view(&mut uwc).2 < 0.5);
    uwc.ok("overview");
    assert_eq!(view(&mut uwc), before);
    // Zooming in goes into it, and a tag is not left in it.
    uwc.ok("overview");
    pinch(&mut uwc, 0.9);
    assert!(view(&mut uwc).2 < 0.5, "out is no way out");
    pinch(&mut uwc, 1.1);
    assert_eq!(view(&mut uwc).2, 1.0);
    uwc.ok("overview");
    uwc.ok("view 2");
    uwc.ok("view 1");
    assert_eq!(view(&mut uwc).2, 1.0);
    uwc.ok("overview");
    uwc.ok("pan 100 0");
    assert_eq!(view(&mut uwc).2, 1.0);
    // And on again.
    uwc.ok("action toggle-zoom");
    uwc.ok("zoom 2");
    assert_eq!(view(&mut uwc).2, 2.0);
    uwc.ok("action toggle-zoom");
    assert_eq!(view(&mut uwc).2, 1.0);
}
