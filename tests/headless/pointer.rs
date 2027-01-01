//! Virtual pointers, pens and touch, and programs that hold the pointer.

use super::*;
use wayland_protocols::wp::pointer_gestures::zv1::client::zwp_pointer_gesture_pinch_v1;

#[test]
fn a_virtual_pointer_moves_the_cursor_and_clicks() {
    let mut uwc = Uwc::start("vptr", None);
    let mut c = uwc.connect();
    let _a = c.window("A", 200, 150);
    let _b = c.window("B", 200, 150);
    let (a, b) = (win(&uwc.state(), "A")["id"].as_u64().unwrap(), win(&uwc.state(), "B")["id"].as_u64().unwrap());
    uwc.cmd(&format!("move {a} 100 100"));
    uwc.cmd(&format!("move {b} 600 300"));
    // Let the open and move animations settle: hit-testing follows what is drawn.
    for _ in 0..100 {
        if uwc.state()["monitors"][0]["animating"] == false {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let p = c.virtual_pointer();
    // Absolute motion maps onto the 1000x600 output: put the cursor over A's centre. B has the
    // focus (it opened last); a click through the virtual pointer focuses A.
    let st = uwc.state();
    assert_eq!(st["keyboard_focus"]["window"], b);
    let (vp, wa) = (&st["monitors"][0]["viewport"], win(&st, "A"));
    let (px, py) = (
        (num(&wa["x"]) - num(&vp["x"]) + num(&wa["width"]) / 2.0) as u32,
        (num(&wa["y"]) - num(&vp["y"]) + num(&wa["height"]) / 2.0) as u32,
    );
    p.motion_absolute(0, px, py, 1000, 600);
    p.frame();
    c.sync();
    let s = uwc.state();
    assert_eq!((num(&s["cursor"]["x"]), num(&s["cursor"]["y"])), (px as f64, py as f64));
    p.button(1, 0x110, wl_pointer::ButtonState::Pressed);
    p.button(2, 0x110, wl_pointer::ButtonState::Released);
    p.frame();
    c.sync();
    assert_eq!(uwc.state()["keyboard_focus"]["window"], a, "the click focused A");
    // Relative motion moves from there.
    p.motion(3, 10.0, -20.0);
    p.frame();
    c.sync();
    let s = uwc.state();
    assert_eq!((num(&s["cursor"]["x"]), num(&s["cursor"]["y"])), (px as f64 + 10.0, py as f64 - 20.0));
}

#[test]
fn pointer_constraints_activate_over_the_window() {
    let mut uwc = Uwc::start("constraints", None);
    let mut c = uwc.connect();
    let w = c.window("A", 300, 200);
    uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let seat = c.bind_seat();
    let qh = c.queue.handle();
    let manager = c
        .globals
        .bind::<wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1::ZwpPointerConstraintsV1, _, _>(&qh, 1..=1, ())
        .expect("zwp_pointer_constraints_v1");

    let pointer = seat.get_pointer(&qh, ());
    use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1::Lifetime;

    // The pointer sits over the window, so a confinement activates right away.
    let confined = manager.confine_pointer(&w.surface, &pointer, None, Lifetime::Oneshot, &qh, ());
    c.wait_constraint("confined");
    confined.destroy();
    c.sync();

    // A lock takes over: the cursor is held still and the client reads the deltas.
    let _locked = manager.lock_pointer(&w.surface, &pointer, None, Lifetime::Oneshot, &qh, ());
    c.wait_constraint("locked");
}

#[test]
fn a_game_hears_how_far_the_mouse_moves() {
    use wayland_protocols::wp::{
        pointer_constraints::zv1::client::zwp_pointer_constraints_v1 as constraints,
        relative_pointer::zv1::client::zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
    };
    let mut uwc = Uwc::start("mouse-look", Some("options { open-ms 0; move-ms 0; view-ms 0; hot-zone-delay-ms 0 }"));
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let w = c.window("Game", 300, 200);
    let id = win(&uwc.state(), "Game")["id"].clone();
    uwc.ok(&format!("move {id} 100 100"));
    uwc.ok("home");
    let pointer = c.bind_seat().get_pointer(&qh, ());
    let relative: ZwpRelativePointerManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let _relative = relative.get_relative_pointer(&pointer, &qh, ());
    let hold: constraints::ZwpPointerConstraintsV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let mut p = Pointer::new(&uwc);
    p.to(&mut uwc, 200.0, 200.0);
    let mut heard = |c: &mut Client, uwc: &mut Uwc, dx: f64, dy: f64| {
        c.sync();
        c.app.pointer.clear();
        let frames = c.app.pointer_frames;
        let at = p.by(uwc, dx, dy);
        c.sync();
        // (Xwayland passes nothing on before that.)
        assert_eq!(c.app.pointer_frames, frames + 1, "each move is one event");
        (at, c.app.pointer.join(", "))
    };
    // Free, then kept in the window, all of it: the mouse goes on where the pointer cannot.
    assert_eq!(heard(&mut c, &mut uwc, 10.0, -5.0), ((210.0, 195.0), "by 10,-5, motion 110,95".into()));
    let confined = hold.confine_pointer(&w.surface, &pointer, None, constraints::Lifetime::Persistent, &qh, ());
    c.wait_constraint("confined");
    assert_eq!(heard(&mut c, &mut uwc, 500.0, 5.0), ((399.0, 200.0), "by 500,5, motion 299,100".into()));
    assert_eq!(heard(&mut c, &mut uwc, 500.0, 0.0), ((399.0, 200.0), "by 500,0, motion 299,100".into()));
    assert_eq!(heard(&mut c, &mut uwc, -99.0, 900.0), ((300.0, 299.0), "by -99,900, motion 200,199".into()));
    confined.destroy();
    // Locked: the pointer stays, wherever the program says that it should be later.
    let lock = hold.lock_pointer(&w.surface, &pointer, None, constraints::Lifetime::Persistent, &qh, ());
    c.wait_constraint("locked");
    assert_eq!(heard(&mut c, &mut uwc, 40.0, -30.0), ((300.0, 299.0), "by 40,-30".into()));
    lock.set_cursor_position_hint(900.0, 50.0);
    w.surface.commit();
    c.sync();
    assert_eq!(heard(&mut c, &mut uwc, 7.0, 8.0), ((399.0, 150.0), "by 7,8".into()), "it does not lose the pointer");
}

#[test]
fn a_program_can_put_the_pointer_elsewhere_on_its_window() {
    let mut uwc = Uwc::start("pointerwarp", Some("options { open-ms 0; move-ms 0; view-ms 0; hot-zone-delay-ms 0 }"));
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let w = c.window("A", 300, 200);
    // The window without the shadow its program draws around it.
    w.xdg.set_window_geometry(10, 20, 280, 160);
    w.surface.commit();
    c.sync();
    let id = win(&uwc.state(), "A")["id"].clone();
    uwc.ok(&format!("move {id} 100 100"));
    uwc.ok("home");
    uwc.ok("zoom 0.5 0 0");
    let seat = c.bind_seat();
    let pointer = seat.get_pointer(&qh, ());
    let warp: wp_pointer_warp_v1::WpPointerWarpV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    c.sync();
    let mut other = uwc.connect();
    let mut p = Pointer::new(&uwc);
    p.to(&mut uwc, 100.0, 100.0);
    c.sync();
    let serial = c.app.pointer_serial;
    c.app.pointer.clear();
    // 50,60 on the surface is 40,40 on the window, which is at 50,50 on the screen at half its size.
    warp.warp_pointer(&w.surface, &pointer, 50.0, 60.0, serial);
    c.sync();
    assert_eq!(cursor(&uwc.state()), (70.0, 70.0));
    c.sync();
    assert_eq!(c.app.pointer, ["motion 50,60"], "and hears of it like of any other move");
    // Not with another serial, not off the surface, and not for a program that does not have the pointer.
    warp.warp_pointer(&w.surface, &pointer, 80.0, 80.0, serial + 1);
    warp.warp_pointer(&w.surface, &pointer, 300.0, 80.0, serial);
    c.sync();
    let (seat, oh) = (other.bind_seat(), other.queue.handle());
    let own = seat.get_pointer(&oh, ());
    let sneaky: wp_pointer_warp_v1::WpPointerWarpV1 = other.globals.bind(&oh, 1..=1, ()).unwrap();
    let o = other.window("B", 100, 100);
    let b = win(&uwc.state(), "B")["id"].clone();
    uwc.ok(&format!("move {b} 1000 800"));
    p.to(&mut uwc, 70.0, 70.0);
    sneaky.warp_pointer(&o.surface, &own, 10.0, 10.0, serial);
    other.sync();
    assert_eq!(cursor(&uwc.state()), (70.0, 70.0));

    // The other way a program does it: hold the pointer, say where it should be, let go.
    use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1 as constraints;
    let manager: constraints::ZwpPointerConstraintsV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let lock = manager.lock_pointer(&w.surface, &pointer, None, constraints::Lifetime::Oneshot, &qh, ());
    c.wait_constraint("locked");
    lock.set_cursor_position_hint(110.0, 120.0);
    w.surface.commit();
    lock.destroy();
    c.sync();
    assert_eq!(cursor(&uwc.state()), (100.0, 100.0));
}

#[test]
fn a_press_carried_out_of_its_window_keeps_its_place() {
    // Selecting text to beyond the window's edge: the client goes on getting where the pointer is, in its own
    // px, wherever the view is, whatever the zoom and whatever is under the pointer.
    let mut uwc = Uwc::start("press-out", Some("options { open-ms 0\n move-ms 0\n view-ms 0\n sloppy-focus false }"));
    let mut c = uwc.connect();
    let _w = c.window("A", 200, 150);
    let mut other = uwc.connect();
    let _o = other.window("B", 100, 100);
    let s = uwc.wait("both", |s| s["windows"].as_array().unwrap().len() == 2);
    let (a, b) = (win(&s, "A")["id"].as_u64().unwrap(), win(&s, "B")["id"].as_u64().unwrap());
    uwc.ok(&format!("move {a} 5000 3000"));
    uwc.ok(&format!("move {b} 5400 3000"));
    uwc.ok("panto 4900 2900");
    uwc.ok("zoom 0.5 0 0");
    let seat: wl_seat::WlSeat = c.globals.bind(&c.queue.handle(), 1..=7, ()).unwrap();
    seat.get_pointer(&c.queue.handle(), ());
    c.sync();
    let mut p = Pointer::new(&uwc);
    use wl_pointer::ButtonState::{Pressed, Released};
    let mut to = |uwc: &mut Uwc, x: f64, y: f64| {
        let at = cursor(&uwc.state());
        p.by(uwc, x - at.0, y - at.1);
    };
    // A is drawn at 50,50 100x75 and B at 250,50 50x50.
    to(&mut uwc, 100.0, 80.0);
    let mut press = Pointer::new(&uwc);
    press.p.button(1, 0x110, Pressed);
    press.p.frame();
    press.c.sync();
    c.sync();
    assert_eq!(c.app.pointer, ["enter 100,60", "press 0x110"]);
    c.app.pointer.clear();
    to(&mut uwc, 200.0, 80.0); // bare canvas
    to(&mut uwc, 260.0, 60.0); // over B
    to(&mut uwc, 0.0, 0.0);
    c.sync();
    assert_eq!(c.app.pointer, ["motion 300,60", "motion 420,20", "motion -100,-100"]);
    c.app.pointer.clear();
    press.p.button(1, 0x110, Released);
    press.p.frame();
    press.c.sync();
    c.sync();
    assert_eq!(c.app.pointer[0], "release 0x110");
}

/// P (which knows pens) at 100,100 and M (which does not) at 500,100, both 200x150.
fn pen_uwc(name: &str, more: &str) -> (Uwc, Client, Client) {
    let config = format!("options {{ open-ms 0\n move-ms 0\n view-ms 0\n sloppy-focus false }}\n{more}");
    let mut uwc = Uwc::start(name, Some(&config));
    let (mut p, mut m) = (uwc.connect(), uwc.connect());
    p.window("P", 200, 150);
    m.window("M", 200, 150);
    let s = uwc.wait("both", |s| s["windows"].as_array().unwrap().len() == 2);
    for (t, x) in [("P", 100), ("M", 500)] {
        uwc.ok(&format!("move {} {x} 100", win(&s, t)["id"]));
    }
    p.mouse();
    p.tablets();
    m.mouse();
    (uwc, p, m)
}

#[test]
fn a_pen_talks_to_clients_that_know_pens() {
    let (mut uwc, mut p, mut m) = pen_uwc("pen", "");
    // Coming near over P: it hears of the tablet and tool, and all of how the pen is held. The mouse is not there.
    uwc.ok("pen in at=110,120 distance=0.5 tilt=10,-20 pressure=0");
    assert_eq!(
        p.pen_log(),
        [
            "tablet",
            "tool",
            "type Pen",
            "serial 1",
            "done",
            "in",
            "motion 10,20",
            "frame",
            "motion 10,20",
            "pressure 0",
            "distance 32768",
            "tilt 10,-20",
            "frame"
        ]
    );
    uwc.ok("pen move at=111,120 pressure=0.25 rotation=90 slider=-0.5 wheel=15,1");
    assert_eq!(p.pen_log(), ["motion 11,20", "pressure 16384", "slider -32768", "rotation 90", "wheel 15,1", "frame"]);
    // Touching down focuses the window as a click does, and is not a click.
    assert_eq!(uwc.state()["keyboard_focus"]["window"], win(&uwc.state(), "M")["id"]);
    uwc.ok("pen down pressure=0.5");
    assert_eq!(p.pen_log(), ["motion 11,20", "pressure 32768", "frame", "down", "frame"]);
    assert_eq!(uwc.state()["keyboard_focus"]["window"], win(&uwc.state(), "P")["id"]);
    // A stroke out of the window stays in it: over bare canvas, over M, and with the view moving under the pen.
    uwc.ok("pen move at=400,300 pressure=0.75");
    uwc.ok("pen move at=550,150");
    uwc.ok("pan 100 0");
    assert_eq!(
        p.pen_log(),
        ["motion 300,200", "pressure 49151", "frame", "motion 450,50", "frame", "motion 550,50", "frame"]
    );
    uwc.ok("pan -100 0");
    // The pen's button is told as it is.
    uwc.ok("pen press 331");
    uwc.ok("pen release 331");
    // Lifting over M: M has the pen (as a mouse) from then on.
    assert_eq!(m.mouse_log(), [""; 0]);
    uwc.ok("pen up pressure=0");
    let log = p.pen_log().join(" ");
    assert!(log.contains("press 331 frame") && log.contains("release 331 frame"), "{log}");
    assert!(log.ends_with("up frame out frame"), "{log}");
    assert_eq!(m.mouse_log(), ["enter 50,50"]);
    assert_eq!(p.mouse_log(), [""; 0], "the mouse was never in P");

    // Over a client that only knows the mouse it is one, with the buttons a mouse has.
    uwc.ok("pen move at=510,110 pressure=0.3");
    uwc.ok("pen down");
    uwc.ok("pen up");
    uwc.ok("pen press 331");
    uwc.ok("pen release 331");
    assert_eq!(
        m.mouse_log(),
        [
            "motion 10,10",
            "motion 10,10",
            "press 0x110",
            "motion 10,10",
            "release 0x110",
            "motion 10,10",
            "press 0x111",
            "motion 10,10",
            "release 0x111"
        ]
    );
    // Back over P it is told again how the pen is held.
    uwc.ok("pen move at=150,150");
    let log = p.pen_log();
    assert_eq!(log[..3], ["in", "motion 50,50", "frame"]);
    assert!(log.contains(&"tilt 10,-20".into()) && log.contains(&"pressure 19661".into()), "{log:?}");
    assert_eq!(m.mouse_log(), ["leave"]);
    // Another tool (the pen's other end) takes over; taking it away leaves the mouse there.
    uwc.ok("pen in eraser at=150,150");
    let log = p.pen_log().join(" ");
    assert!(log.starts_with("out frame tool type Eraser serial 2 done in"), "{log}");
    uwc.ok("pen out eraser");
    assert_eq!(p.pen_log(), ["out", "frame"]);
    assert_eq!(p.mouse_log(), ["enter 50,50", "leave", "enter 50,50"]);
}

#[test]
fn a_pen_is_a_mouse_for_uwc_itself() {
    let (mut uwc, mut p, mut m) = pen_uwc("pen-uwc", "binds { MouseRight { drag-move; } }");
    let vp = |uwc: &mut Uwc| num(&uwc.state()["monitors"][0]["viewport"]["x"]);
    // Dragging bare canvas pans, also when it comes over a client that knows pens.
    uwc.ok("pen move at=400,400");
    uwc.ok("pen down");
    uwc.ok("pen move at=150,150");
    assert_eq!(vp(&mut uwc), 250.0);
    uwc.ok("pen up");
    uwc.ok("pan -250 -250");
    assert!(!p.pen_log().contains(&"down".into()));
    // A bind takes the press: the pen's button (the right one) moves the window, and the client sees none of it.
    uwc.ok("pen move at=150,150");
    uwc.ok("pen press 331");
    uwc.ok("pen move at=170,200");
    uwc.ok("pen release 331");
    assert_eq!(rect4(&uwc.state(), "P"), (120, 150, 200, 150));
    let log = p.pen_log();
    assert!(!log.iter().any(|e| e.contains("331")), "{log:?}");
    // The window closes in the middle of a stroke: the rest of it is nobody's.
    let mut q = uwc.connect();
    q.tablets();
    let w = q.window("Q", 200, 150);
    let id = win(&uwc.state(), "Q")["id"].clone();
    uwc.ok(&format!("move {id} 520 120"));
    uwc.ok("pen move at=600,200");
    uwc.ok("pen down");
    assert!(q.pen_log().contains(&"down".into()));
    m.mouse_log();
    drop(w);
    drop(q);
    uwc.wait("Q gone", |s| s["windows"].as_array().unwrap().len() == 2);
    uwc.ok("pen move at=610,200");
    uwc.ok("pen up");
    let log = m.mouse_log();
    assert!(!log.iter().any(|e| e.starts_with("press") || e.starts_with("release")), "{log:?}");
    uwc.ok("pen down");
    uwc.ok("pen up");
    let log = m.mouse_log();
    assert_eq!(log.iter().filter(|e| e.contains("0x110")).count(), 2, "the next one is M's: {log:?}");
}

#[test]
fn the_mouse_works_while_a_pen_lies_on_its_tablet() {
    use wl_pointer::ButtonState::{Pressed, Released};
    let (mut uwc, mut p, _m) = pen_uwc("pen-left", "");
    uwc.ok("pen in at=150,150");
    assert!(p.pen_log().contains(&"in".into()));
    let mut mouse = Pointer::new(&uwc);
    // A click without moving first: the client gets the mouse, and the pen is gone from it.
    mouse.p.button(0, 0x110, Pressed);
    mouse.p.button(0, 0x110, Released);
    mouse.p.frame();
    mouse.c.sync();
    assert_eq!(p.mouse_log(), ["enter 50,50", "press 0x110", "release 0x110"]);
    assert_eq!(p.pen_log(), ["out", "frame"]);
    mouse.by(&mut uwc, 5.0, 0.0);
    assert_eq!(p.mouse_log(), ["motion 55,50"]);
    // The pen moves: it is the pen's again. While it is down the mouse does not take it away.
    uwc.ok("pen move at=160,150");
    uwc.ok("pen down");
    mouse.by(&mut uwc, 5.0, 0.0);
    uwc.ok("pen up");
    assert_eq!(p.mouse_log(), ["leave"]);
    let log = p.pen_log().join(" ");
    assert!(
        log.starts_with("in motion 60,50")
            && log.ends_with("down frame motion 65,50 frame motion 65,50 frame up frame motion 65,50 frame"),
        "{log}"
    );
}

#[test]
fn a_pen_drives_menus_title_bars_and_its_own_cursor() {
    let (mut uwc, mut p, mut m) = pen_uwc("pen-menu", "");
    let mut q = uwc.connect();
    let w = q.window("Q", 300, 200);
    q.tablets();
    let id = win(&uwc.state(), "Q")["id"].clone();
    uwc.ok(&format!("move {id} 100 300"));
    let seat = q.bind_seat();
    // A client-side title bar: the client asks to be moved while the pen is down on it.
    uwc.ok("pen move at=150,350");
    uwc.ok("pen down");
    q.sync();
    w.toplevel._move(&seat, 1);
    q.sync();
    uwc.ok("pen move at=250,370");
    uwc.ok("pen up");
    assert_eq!(rect4(&uwc.state(), "Q"), (200, 320, 300, 200));
    assert_eq!(q.pen_log().iter().filter(|e| *e == "down" || *e == "up").count(), 2, "press and release both arrive");
    uwc.ok("pen move at=600,500");
    assert_eq!(rect4(&uwc.state(), "Q"), (200, 320, 300, 200), "and the drag is over");
    // Its own cursor, or none, and only while the pen is there.
    let hidden = |uwc: &mut Uwc| uwc.state()["cursor"]["hidden"] == true;
    uwc.ok("pen move at=300,400");
    q.sync();
    q.app.tools.last().unwrap().set_cursor(0, None, 0, 0);
    q.sync();
    assert!(hidden(&mut uwc));
    uwc.ok("pen move at=600,500");
    assert!(!hidden(&mut uwc));
    q.app.tools.last().unwrap().set_cursor(0, None, 0, 0);
    q.sync();
    assert!(!hidden(&mut uwc), "it has no say elsewhere");
    // A menu: the pen can use it, and touching down anywhere else only closes it.
    let _menu = q.popup(&w, &seat, true);
    p.pen_log();
    m.mouse_log();
    uwc.ok("pen move at=300,400");
    uwc.ok("pen down");
    uwc.ok("pen up");
    q.sync();
    assert!(!q.app.popup_done);
    assert!(q.pen_log().contains(&"down".into()));
    uwc.ok("pen move at=150,150");
    uwc.ok("pen down");
    uwc.ok("pen up");
    q.sync();
    assert!(q.app.popup_done);
    assert!(!p.pen_log().contains(&"down".into()));
    uwc.ok("pen move at=151,150");
    uwc.ok("pen down");
    assert!(p.pen_log().contains(&"down".into()), "the next one is P's");
}

#[test]
fn a_touch_carried_out_of_its_window_keeps_its_place() {
    let (mut uwc, mut p, _m) = pen_uwc("touch-out", "");
    let qh = p.queue.handle();
    let seat: wl_seat::WlSeat = p.globals.bind(&qh, 1..=7, ()).unwrap();
    seat.get_touch(&qh, ());
    p.sync();
    uwc.ok("panto 50 50");
    uwc.ok("zoom 0.5 0 0");
    // P is drawn at 25,25 100x75, M at 225,25.
    uwc.ok("touch down 0 35 45");
    uwc.ok("touch move 0 150 45");
    uwc.ok("touch down 1 240 30"); // on M, but the first finger's window has them all
    uwc.ok("touch move 0 10 10");
    uwc.ok("touch up 0");
    uwc.ok("touch move 1 250 30");
    uwc.ok("touch up 1");
    assert_eq!(
        p.pen_log(),
        ["touch 0 20,40", "move 0 250,40", "touch 1 430,10", "move 0 -30,-30", "lift 0", "move 1 450,10", "lift 1"]
    );
    // The next one starts afresh.
    uwc.ok("touch down 0 125 95");
    uwc.ok("touch up 0");
    uwc.ok("touch down 0 45 45");
    uwc.ok("touch up 0");
    assert_eq!(p.pen_log(), ["touch 0 40,40", "lift 0"]);
}

#[test]
fn a_virtual_pointer_for_one_monitor_stays_on_it() {
    let mut uwc = Uwc::start_full(
        "vp-output",
        None,
        &std::env::temp_dir().join(format!("uwc-test-{}-vp-output/state", std::process::id())),
        "1000x600,800x400",
    );
    let c = uwc.connect();
    let qh = c.queue.handle();
    let m: ZwlrVirtualPointerManagerV1 = c.globals.bind(&qh, 2..=2, ()).unwrap();
    let mut to = |p: ZwlrVirtualPointerV1| {
        p.motion_absolute(0, 50, 50, 100, 100);
        p.frame();
        let _ = c.conn.roundtrip();
        cursor(&uwc.state())
    };
    // Halfway over both, and halfway on the second.
    assert_eq!(to(m.create_virtual_pointer(None, &qh, ())), (900.0, 300.0));
    let list = c.globals.contents().clone_list();
    let outputs: Vec<u32> = list.iter().filter(|g| g.interface == "wl_output").map(|g| g.name).collect();
    let second: wl_output::WlOutput = c.globals.registry().bind(outputs[1], 4, &qh, ());
    assert_eq!(to(m.create_virtual_pointer_with_output(None, Some(&second), &qh, ())), (1400.0, 200.0));
}

#[test]
fn the_pointer_goes_into_the_window_the_keyboard_picked() {
    let mut uwc = Uwc::start_full(
        "warp",
        Some("options { view-ms 200; open-ms 0; move-ms 0; hot-zone-delay-ms 0; }"),
        &std::env::temp_dir().join(format!("uwc-test-{}-warp/state", std::process::id())),
        "1000x600,800x600",
    );
    let mut c = uwc.connect();
    let _w = c.window("A", 300, 200);
    uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let id = win(&uwc.state(), "A")["id"].clone();
    let over = |uwc: &mut Uwc, what: &str| {
        let s = uwc.wait(what, |s| s["cursor"]["under"] == format!("window:{id}"));
        let (c, w) = (cursor(&s), &win(&s, "A"));
        let m = s["monitors"].as_array().unwrap().iter().find(|m| m["name"] == s["selmon"]).unwrap().clone();
        let (z, v) = (num(&m["viewport"]["zoom"]), &m["viewport"]);
        // Its middle, on the monitor in use.
        let mid = |p: &str, l: &str| num(&m[p]) + (num(&w[p]) + num(&w[l]) / 2.0 - num(&v[p])) * z;
        let off = (c.0 - mid("x", "width")).hypot(c.1 - mid("y", "height"));
        assert!(off < 2.0, "{what}: {c:?} {w} {m}");
    };
    // The view glides there, so the window is not where it will be yet.
    uwc.ok("panto 5000 3000");
    uwc.ok(&format!("focus {id}"));
    over(&mut uwc, "out of view");
    // The second monitor has a view and a place of its own.
    let mut p = Pointer::new(&uwc);
    p.to(&mut uwc, 1400.0, 300.0);
    uwc.ok("panto -4000 700");
    uwc.ok(&format!("move {id} 9000 9000"));
    uwc.ok(&format!("focus {id}"));
    over(&mut uwc, "on the second monitor");
    assert!(cursor(&uwc.state()).0 >= 1000.0);
}

#[test]
fn the_pointer_comes_back_to_where_it_was_on_a_window() {
    let config = "options { view-ms 0; open-ms 0; move-ms 0; hot-zone-delay-ms 0; sloppy-focus false; }";
    let mut uwc = Uwc::start("warp-back", Some(config));
    let mut c = uwc.connect();
    let _w = (c.window("A", 300, 200), c.window("B", 300, 200));
    let s = uwc.wait("both", |s| s["windows"].as_array().unwrap().len() == 2);
    let id = |t: &str| win(&s, t)["id"].as_u64().unwrap();
    let (a, b) = (id("A"), id("B"));
    uwc.ok(&format!("move {a} 0 0"));
    uwc.ok(&format!("move {b} 500 0"));
    uwc.ok("home");
    uwc.ok(&format!("focus {a}"));
    assert_eq!(cursor(&uwc.state()), (150.0, 100.0), "never been there: the middle");
    let mut p = Pointer::new(&uwc);
    p.to(&mut uwc, 30.0, 180.0);
    uwc.ok(&format!("focus {b}"));
    assert_eq!(cursor(&uwc.state()), (650.0, 100.0));
    // It is on the window already: nothing to do.
    p.to(&mut uwc, 510.0, 10.0);
    uwc.ok(&format!("focus {b}"));
    assert_eq!(cursor(&uwc.state()), (510.0, 10.0));
    uwc.ok("zoom 0.5 0 0");
    uwc.ok(&format!("focus {a}"));
    assert_eq!(cursor(&uwc.state()), (15.0, 90.0), "the same place on it, at another zoom");
}

#[test]
fn the_pointer_gets_out_of_the_way() {
    let config = "options { cursor-hide-typing true; }\nbinds { Mod+W { view-tag 1; } }";
    let mut uwc = Uwc::start("cursor-hide", Some(config));
    let mut c = uwc.connect();
    let _w = c.window("A", 300, 200);
    uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let mut p = Pointer::new(&uwc);
    let hidden = |uwc: &mut Uwc| uwc.state()["cursor"]["hidden"] == true;
    p.by(&mut uwc, 5.0, 0.0);
    assert!(!hidden(&mut uwc));
    // uwc's own keys and modifiers are not typing.
    uwc.ok(&format!("key down {K_SUPER}"));
    uwc.tap(K_W);
    uwc.ok(&format!("key up {K_SUPER}"));
    assert!(!hidden(&mut uwc));
    uwc.tap(K_A);
    assert!(hidden(&mut uwc));
    assert_eq!(uwc.state()["cursor"].get("shape"), None);
    p.by(&mut uwc, 5.0, 0.0);
    assert!(!hidden(&mut uwc), "using the pointer brings it back");
    uwc.ok("touch down 0 100 100");
    uwc.ok("touch up 0");
    assert!(hidden(&mut uwc), "a finger is a pointer of its own");

    // After a while without use, but not while something is being dragged.
    uwc.ok("set cursor-hide-ms 200");
    p.by(&mut uwc, 5.0, 0.0);
    assert!(!hidden(&mut uwc));
    uwc.wait("the pointer to go", |s| s["cursor"]["hidden"] == true);
    p.by(&mut uwc, 5.0, 0.0);
    p.press(&mut uwc, 0x110, wl_pointer::ButtonState::Pressed);
    std::thread::sleep(Duration::from_millis(500));
    assert!(!hidden(&mut uwc));
    p.press(&mut uwc, 0x110, wl_pointer::ButtonState::Released);
    uwc.wait("the pointer to go", |s| s["cursor"]["hidden"] == true);
}

wayland_client::delegate_noop!(App: ignore wayland_protocols::wp::pointer_gestures::zv1::client::zwp_pointer_gestures_v1::ZwpPointerGesturesV1);

impl Dispatch<zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1,
        event: zwp_pointer_gesture_pinch_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_pointer_gesture_pinch_v1::Event;
        match event {
            Event::Begin { fingers, .. } => app.pointer.push(format!("pinch begin {fingers}")),
            Event::Update { scale, .. } => app.pointer.push(format!("pinch {scale}")),
            Event::End { .. } => app.pointer.push("pinch end".into()),
            _ => {}
        }
    }
}

#[test]
fn a_window_with_client_pinch_gets_the_pinch_itself() {
    use wayland_protocols::wp::pointer_gestures::zv1::client::zwp_pointer_gestures_v1::ZwpPointerGesturesV1;
    let config = "options { open-ms 0; move-ms 0; view-ms 0; hot-zone-delay-ms 0 }\n\
                  rule { match title=\"Viewer\"; client-pinch true; }";
    let mut uwc = Uwc::start("client-pinch", Some(config));
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let _viewer = c.window("Viewer", 300, 200);
    let _other = c.window("Other", 300, 200);
    for (title, x) in [("Viewer", 100), ("Other", 600)] {
        let id = win(&uwc.state(), title)["id"].clone();
        uwc.ok(&format!("move {id} {x} 100"));
    }
    uwc.ok("home");
    let pointer = c.bind_seat().get_pointer(&qh, ());
    let gestures: ZwpPointerGesturesV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let _pinch = gestures.get_pinch_gesture(&pointer, &qh, ());
    let mut mouse = Pointer::new(&uwc);
    // Pinch apart over a place: the zoom of the view after it, and what the program heard of it.
    let mut pinch = |uwc: &mut Uwc, x: f64, y: f64, fingers: u32| {
        mouse.to(uwc, x, y);
        c.sync();
        c.app.pointer.clear();
        uwc.ok(&format!("pinch-begin {fingers}"));
        uwc.ok("pinch-update 0 0 2.0");
        uwc.ok("pinch-end");
        c.sync();
        let heard: Vec<&str> = c.app.pointer.iter().filter(|e| e.starts_with("pinch")).map(String::as_str).collect();
        (num(&uwc.state()["monitors"][0]["viewport"]["zoom"]), heard.join(", "))
    };
    let its_own = String::from("pinch begin 2, pinch 2, pinch end");
    assert_eq!(pinch(&mut uwc, 200.0, 200.0, 2), (1.0, its_own), "over the window");
    assert_eq!(pinch(&mut uwc, 700.0, 200.0, 2), (2.0, String::new()), "another window: the view zooms");
    uwc.ok("home");
    assert_eq!(pinch(&mut uwc, 500.0, 500.0, 2), (2.0, String::new()), "the canvas: the view zooms");
    uwc.ok("home");
    // Three fingers are a swipe that the trackpad calls a pinch: that stays uwc's.
    assert_eq!(pinch(&mut uwc, 200.0, 200.0, 3), (1.0, String::new()));
    // In the overview the windows are pictures of themselves, and the pinch is for the view.
    uwc.ok("home");
    uwc.ok("action toggle-overview");
    let s = uwc.state();
    let (v, w) = (&s["monitors"][0]["viewport"], win(&s, "Viewer"));
    let z = num(&v["zoom"]);
    let x = ((num(&w["x"]) + num(&w["width"]) / 2.0 - num(&v["x"])) * z).round();
    let y = ((num(&w["y"]) + num(&w["height"]) / 2.0 - num(&v["y"])) * z).round();
    let (zoomed, heard) = pinch(&mut uwc, x, y, 2);
    assert_eq!((zoomed > z, heard), (true, String::new()), "in the overview");
}
