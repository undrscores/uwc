//! Moving and resizing with the pointer.

use super::*;

#[test]
fn dragging_a_window_moves_it_and_the_screen_edge_carries_the_view() {
    // A plain right-button drag-move bind, so the test needs no keyboard modifiers.
    let mut uwc =
        Uwc::start("drag", Some("options { open-ms 0\n move-ms 0\n view-ms 0 }\nbinds { MouseRight { drag-move; } }"));
    let mut c = uwc.connect();
    let _w = c.window("D", 200, 150);
    let id = win(&uwc.state(), "D")["id"].as_u64().unwrap();
    uwc.cmd(&format!("move {id} 100 100"));
    let p = c.virtual_pointer();
    let right = wl_pointer::ButtonState::Pressed;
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
    p.button(4, 0x111, wl_pointer::ButtonState::Released);
    p.frame();
    c.sync();
    // Released: the view stops.
    std::thread::sleep(Duration::from_millis(150));
    let a = vp(&uwc.state());
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(vp(&uwc.state()), a, "the view stopped when the drag ended");
    assert_eq!(vy0, vp(&uwc.state()).1);

    // Zoomed out it goes as fast over the screen, and the window stays under the pointer there too.
    uwc.ok("zoom 0.5 0 0");
    uwc.ok(&format!("move {id} 0 0"));
    uwc.ok("home");
    uwc.ok("zoom 0.5 0 0");
    p.motion_absolute(5, 50, 40, 1000, 600);
    p.frame();
    p.button(6, 0x111, right);
    p.motion_absolute(7, 50, 599, 1000, 600);
    p.frame();
    c.sync();
    let s = uwc.wait("the view to pan down", |s| vp(s).1 > 400.0);
    let on_screen = (num(&win(&s, "D")["y"]) - vp(&s).1) * 0.5;
    assert!((on_screen - (599.0 - 40.0)).abs() <= 1.0, "{on_screen}");
    p.button(8, 0x111, wl_pointer::ButtonState::Released);
    p.frame();
    c.sync();
}

#[test]
fn dragged_windows_snap_to_other_windows_and_to_a_grid() {
    use wayland_client::protocol::wl_pointer::ButtonState;
    let mut uwc =
        Uwc::start("snap", Some("options { open-ms 0\n move-ms 0\n view-ms 0 }\nbinds { MouseRight { drag-move; } }"));
    let mut c = uwc.connect();
    let _a = c.window("Anchor", 200, 150);
    let _b = c.window("Mover", 200, 150);
    let s = uwc.state();
    let (a, b) = (win(&s, "Anchor")["id"].as_u64().unwrap(), win(&s, "Mover")["id"].as_u64().unwrap());
    let p = c.virtual_pointer();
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
    let mut uwc = Uwc::start(
        "dragunder",
        Some("options { open-ms 0\n move-ms 0\n view-ms 0\n snap-distance 0 }\nbinds {\nMouseRight { drag-move; }\nMouseMiddle { drag-resize; }\n}"),
    );
    let mut c = uwc.connect();
    let _a = c.window("Below", 200, 150);
    let _b = c.window("Above", 200, 150);
    let s = uwc.state();
    let (a, b) = (win(&s, "Below")["id"].as_u64().unwrap(), win(&s, "Above")["id"].as_u64().unwrap());
    uwc.ok(&format!("move {a} 100 100"));
    uwc.ok(&format!("move {b} 600 100"));
    let p = c.virtual_pointer();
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
fn a_finger_drags_windows_too() {
    let options = "options { open-ms 0; move-ms 0; view-ms 0; snap-distance 0; edge-pan-size 20; edge-pan-speed 400 }";
    let mut uwc = Uwc::start("fingers", Some(options));
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let seat = c.bind_seat();
    seat.get_touch(&qh, ());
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
    let touch = |uwc: &mut Uwc, c: &mut Client, what: &str| {
        uwc.ok(&format!("touch {what}"));
        c.sync();
    };

    // A tab is torn off, over another window, and dropped next to it. A second finger has no say in it.
    touch(&mut uwc, &mut c, "down 0 100 60");
    let source = manager.create_data_source(&qh, ());
    source.offer("text/plain".into());
    source.set_actions(wl_data_device_manager::DndAction::Move);
    let drag = drags.get_xdg_toplevel_drag(&source, &qh, ());
    device.start_drag(Some(&source), &tabs.surface, None, c.app.touch_serial);
    touch(&mut uwc, &mut c, "move 0 200 400");
    let _torn = c.window_asking("Torn", 200, 150, |t| drag.attach(t, 20, 10));
    assert_eq!(rect4(&uwc.state(), "Torn"), (180, 390, 200, 150));
    c.app.dnd.clear();
    touch(&mut uwc, &mut c, "move 0 700 100");
    assert_eq!(rect4(&uwc.state(), "Torn"), (680, 90, 200, 150));
    assert_eq!(c.app.dnd, [format!("enter {}", dock.surface.id())]);
    touch(&mut uwc, &mut c, "down 1 100 100");
    touch(&mut uwc, &mut c, "move 1 150 120");
    // The mouse goes its own way.
    Pointer::new(&uwc).by(&mut uwc, 40.0, 0.0);
    touch(&mut uwc, &mut c, "move 0 400 400");
    assert_eq!(rect4(&uwc.state(), "Torn"), (380, 390, 200, 150));
    touch(&mut uwc, &mut c, "up 0");
    assert_eq!(c.app.dnd.last().map(String::as_str), Some("cancelled"), "{:?}", c.app.dnd);
    touch(&mut uwc, &mut c, "move 1 200 200");
    touch(&mut uwc, &mut c, "up 1");
    assert_eq!(rect4(&uwc.state(), "Torn"), (380, 390, 200, 150), "it stays there");

    // A title bar of the program's own: it asks for the window to be moved, and its finger is lifted in the end.
    c.app.pen.clear();
    touch(&mut uwc, &mut c, "down 0 650 60");
    dock.toplevel._move(&seat, c.app.touch_serial);
    c.sync();
    touch(&mut uwc, &mut c, "move 0 660 90");
    assert_eq!(rect4(&uwc.state(), "Dock"), (610, 80, 300, 200));
    // Against the edge of the screen the view goes along, and the window with it.
    touch(&mut uwc, &mut c, "move 0 1000 90");
    let went = |s: &Value| num(&s["monitors"][0]["viewport"]["x"]) > 50.0;
    let s = uwc.wait("the view to pan", went);
    let view = num(&s["monitors"][0]["viewport"]["x"]);
    assert!((num(&win(&s, "Dock")["x"]) - view - 950.0).abs() < 2.0, "{} {view}", win(&s, "Dock")["x"]);
    touch(&mut uwc, &mut c, "move 0 500 90");
    touch(&mut uwc, &mut c, "up 0");
    assert_eq!(c.app.pen, ["touch 0 50,10", "lift 0"], "not told of what is not its own");
    let at = rect4(&uwc.state(), "Dock");
    uwc.ok("touch down 0 500 95");
    touch(&mut uwc, &mut c, "move 0 550 95");
    touch(&mut uwc, &mut c, "up 0");
    assert_eq!(rect4(&uwc.state(), "Dock"), at, "the drag is over");
    // From a corner.
    c.app.asked = None;
    touch(&mut uwc, &mut c, "down 0 500 95");
    dock.toplevel.resize(&seat, c.app.touch_serial, xdg_toplevel::ResizeEdge::BottomRight);
    c.sync();
    touch(&mut uwc, &mut c, "move 0 540 125");
    touch(&mut uwc, &mut c, "up 0");
    assert_eq!(c.app.asked, Some((340, 230)));
    // Too late: nothing is held any more.
    dock.toplevel._move(&seat, c.app.touch_serial);
    c.sync();
    Pointer::new(&uwc).by(&mut uwc, 40.0, 0.0);
    assert_eq!(rect4(&uwc.state(), "Dock"), at);
}

#[test]
fn a_client_requested_move_ends_when_the_button_is_released() {
    use wayland_client::protocol::wl_pointer::ButtonState;
    let mut uwc = Uwc::start("clientmove", Some("options { open-ms 0\n move-ms 0\n view-ms 0 }"));
    let mut c = uwc.connect();
    let seat = c.bind_seat();
    let w = c.window("M", 200, 150);
    let id = win(&uwc.state(), "M")["id"].as_u64().unwrap();
    uwc.cmd(&format!("move {id} 100 100"));
    let p = c.virtual_pointer();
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
fn windows_that_lie_together_are_resized_together() {
    let config = "options { view-ms 0; move-ms 0; open-ms 0; }\nbinds { MouseRight { drag-resize-group; }\n A { resize-group \"right\"; } }";
    let mut uwc = Uwc::start("group-resize", Some(config));
    let mut c = uwc.connect();
    let mut w: Vec<Window> = ["A", "B", "C"].iter().map(|t| c.window(t, 200, 100)).collect();
    let s = uwc.wait("three", |s| s["windows"].as_array().unwrap().len() == 3);
    let id = |t: &str| win(&s, t)["id"].as_u64().unwrap();
    uwc.ok("panto 0 0");
    uwc.ok("zoom 0.5 0 0");
    for (t, x, y) in [("A", 100, 100), ("B", 310, 100), ("C", 1000, 800)] {
        uwc.ok(&format!("move {} {x} {y}", id(t)));
    }
    let x = |uwc: &mut Uwc| ["A", "B", "C"].map(|t| num(&win(&uwc.state(), t)["x"]) as i32);
    // By the right side of the block of the two, 100 px on the screen: 200 on the canvas, half for each.
    pointer_drag(&mut c, 0x111, (240, 90), (340, 90));
    assert_eq!(x(&mut uwc), [100, 410, 1000], "10 px between them as before");
    c.sync();
    assert_eq!(c.app.asked.take(), Some((300, 100)));
    for (t, w) in ["A", "B"].iter().zip(&mut w) {
        c.redraw(t, w, 300, 100);
    }
    // By the left side: the right one stays where it is.
    pointer_drag(&mut c, 0x111, (60, 90), (110, 90));
    assert_eq!(x(&mut uwc), [200, 460, 1000]);
    c.sync();
    assert_eq!(c.app.asked.take(), Some((250, 100)));
    for (t, w) in ["A", "B"].iter().zip(&mut w) {
        c.redraw(t, w, 250, 100);
    }
    // With keys: 50 px more for the two of them.
    uwc.ok(&format!("focus {}", id("B")));
    uwc.tap(K_A);
    assert_eq!(x(&mut uwc), [200, 485, 1000]);
}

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
