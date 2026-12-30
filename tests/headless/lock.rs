//! The lock screen and idling.

use super::*;

#[test]
fn idle_notifications_fire_unless_inhibited() {
    let mut uwc = Uwc::start("idle", None);
    let mut c = uwc.connect();
    let w = c.window("A", 200, 100);
    uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let seat = c.bind_seat();
    let notifier = c.idle_notifier();

    // No input happens, so a notification fires once its timeout passes.
    let _n1 = c.idle_notification(&notifier, &seat, 150, 1);
    std::thread::sleep(Duration::from_millis(600));
    c.sync();
    assert_eq!(c.app.idle_fired, vec![1], "the idle notification fired");

    // While an inhibitor lives (a video player), nothing fires...
    let manager = c.idle_inhibit_manager();
    let qh = c.queue.handle();
    let inhibitor = manager.create_inhibitor(&w.surface, &qh, ());
    c.sync();
    let _n2 = c.idle_notification(&notifier, &seat, 150, 2);
    std::thread::sleep(Duration::from_millis(600));
    c.sync();
    assert!(!c.app.idle_fired.contains(&2), "an inhibitor pauses the notifications");

    // ...unless nobody sees it: on another tag it does not count, and it does again back here.
    let inhibited = |uwc: &mut Uwc, on: bool| uwc.wait("idle_inhibited", |s| s["idle_inhibited"] == on);
    inhibited(&mut uwc, true);
    uwc.ok("view 2");
    inhibited(&mut uwc, false);
    uwc.ok("view 1");
    inhibited(&mut uwc, true);
    uwc.ok("set view-ms 0");
    uwc.ok("pan 5000 0");
    inhibited(&mut uwc, false);
    uwc.ok("pan -5000 0");
    inhibited(&mut uwc, true);

    // ...and when it goes, they fire again.
    inhibitor.destroy();
    c.sync();
    std::thread::sleep(Duration::from_millis(600));
    c.sync();
    assert!(c.app.idle_fired.contains(&2), "the notification fires once the inhibitor is gone");

    // A rule can ask for it too, for a game played with a gamepad.
    uwc.ok(r#"rule { match title="A" focused=true; inhibit-idle true }"#);
    inhibited(&mut uwc, true);
    uwc.ok("view 2");
    inhibited(&mut uwc, false);
    // A surface that is no window at all counts too: small programs exist just for this.
    let bare = c.app.compositor.create_surface(&qh, ());
    let _small = manager.create_inhibitor(&bare, &qh, ());
    c.sync();
    inhibited(&mut uwc, true);
}

#[test]
fn a_session_lock_covers_the_screen_and_unlocks() {
    let mut uwc = Uwc::start("lock", None);
    let mut c = uwc.connect();
    let _w = c.window("A", 300, 200);
    let s = uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let id = win(&s, "A")["id"].clone();

    // A lock screen client: the lock is confirmed once it covers the output, and it takes
    // the keyboard (no window has focus while the session is locked).
    let output = c.bind_output();
    let lock = c.lock(&output);
    c.wait_lock("locked");
    assert_eq!(uwc.cmd("action quit")["error"], "the screen is locked");
    assert_eq!(uwc.state()["keyboard_focus"]["window"], Value::Null);

    // Unlocking ends the lock: the window has the keyboard again.
    lock.unlock_and_destroy();
    c.sync();
    let s = uwc.wait("unlocked", |s| s["keyboard_focus"]["window"] == id);
    assert_eq!(s["keyboard_focus"]["window"], id);
}

#[test]
fn a_lock_screen_may_clear_its_surface_when_it_is_done() {
    let mut uwc = Uwc::start("lock-clear", None);
    let mut c = uwc.connect();
    let _w = c.window("A", 300, 200);
    let s = uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let id = win(&s, "A")["id"].clone();
    let output = c.bind_output();
    let (lock, surface, role) = c.lock_with_surface(&output);
    c.wait_lock("locked");

    // As Quickshell does it: the surface is no lock surface any more when it is cleared, so that is no mistake.
    lock.unlock_and_destroy();
    role.destroy();
    surface.attach(None, 0, 0);
    surface.commit();
    surface.destroy();
    c.sync(); // (fails when uwc cut the connection)
    uwc.wait("unlocked", |s| s["keyboard_focus"]["window"] == id);
}

#[test]
fn only_the_lock_screen_unlocks() {
    let mut uwc = Uwc::start("lock-thief", None);
    let (mut c, mut thief) = (uwc.connect(), uwc.connect());
    let _w = c.window("A", 300, 200);
    let output = c.bind_output();
    let lock = c.lock(&output);
    c.wait_lock("locked");
    let locked = |uwc: &mut Uwc| uwc.cmd("action focus-next-window")["error"] == "the screen is locked";

    // Another program is told no, and what it puts on the screen does not take the place of the lock screen.
    let output = thief.bind_output();
    let second = thief.lock(&output);
    thief.wait_lock("finished");
    assert!(!thief.app.lock_events.iter().any(|e| e == "locked") && locked(&mut uwc));
    // It unlocks all the same: that costs it its connection, and nothing else happens.
    second.unlock_and_destroy();
    let _ = thief.conn.flush();
    std::thread::sleep(Duration::from_millis(100));
    assert!(locked(&mut uwc));
    c.sync();

    // The lock screen crashes: it stays locked, and another one may take over then.
    drop(lock);
    drop(c);
    std::thread::sleep(Duration::from_millis(100));
    assert!(locked(&mut uwc));
    let mut next = uwc.connect();
    let output = next.bind_output();
    let lock = next.lock(&output);
    next.wait_lock("locked");
    lock.unlock_and_destroy();
    next.sync();
    assert!(!locked(&mut uwc));
}

#[test]
fn monitors_come_and_go_on_a_locked_screen() {
    let mut uwc = Uwc::start_screens("lock-monitors", "1000x600,800x600");
    let mut a = Arranger::new(&uwc);
    let (one, two) =
        (|| Want { name: "HEADLESS-1", ..Want::default() }, || Want { name: "HEADLESS-2", ..Want::default() });
    let mut l = uwc.connect();
    l.keyboard();
    let outputs = l.bind_outputs();
    let (lock, surface, role) = l.lock_with_surface(&outputs[0]);
    assert!(!l.app.lock_events.iter().any(|e| e == "locked"), "one of two is covered: {:?}", l.app.lock_events);
    let _second = l.cover(&lock, &outputs[1]);
    l.wait_lock("locked");
    let mut typed = |l: &mut Client| {
        l.key_log();
        uwc.tap(K_A);
        l.key_log().len()
    };
    assert_eq!(typed(&mut l), 2);

    // The first one is unplugged: what covers the other is still there, and takes the keys.
    assert!(a.configure(false, &[Want { off: true, ..one() }, two()]));
    role.destroy();
    surface.destroy();
    l.sync();
    assert_eq!(typed(&mut l), 2);
    // It gets another size: so does what covers it.
    l.app.lock_events.clear();
    assert!(a.configure(false, &[Want { off: true, ..one() }, Want { scale: Some(2.0), ..two() }]));
    l.wait_lock("configure 400x300");

    // It is back, bare at first. The keys do not get lost, wherever the pointer is.
    assert!(a.configure(false, &[one(), two()]));
    l.sync();
    for x in [500.0, 1300.0] {
        Pointer::new(&uwc).to(&mut uwc, x, 100.0);
        l.key_log();
        uwc.tap(K_A);
        assert_eq!(l.key_log().len(), 2, "at {x}");
    }
    lock.unlock_and_destroy();
    l.sync();
    assert_eq!(uwc.cmd("action focus-next-window")["ok"], true);
}

/// The lock is confirmed when everything is covered: also when that is because what was not is unplugged.
#[test]
fn the_last_bare_monitor_goes_away() {
    let uwc = Uwc::start_screens("lock-last", "1000x600,800x600");
    let mut a = Arranger::new(&uwc);
    let mut l = uwc.connect();
    let outputs = l.bind_outputs();
    let (_lock, _surface, _role) = l.lock_with_surface(&outputs[0]);
    assert!(!l.app.lock_events.iter().any(|e| e == "locked"), "{:?}", l.app.lock_events);
    let bare = Want { name: "HEADLESS-2", off: true, ..Want::default() };
    assert!(a.configure(false, &[Want { name: "HEADLESS-1", ..Want::default() }, bare]));
    l.wait_lock("locked");
}

#[test]
fn nothing_gets_past_the_lock_screen() {
    use wl_pointer::ButtonState::{Pressed, Released};
    let mut uwc = Uwc::start("lock-input", Some("options { open-ms 0; move-ms 0; view-ms 0; snap-distance 0 }"));
    let (mut c, mut l) = (uwc.connect(), uwc.connect());
    let seat = c.bind_seat();
    let w = c.window("A", 300, 200);
    let id = win(&uwc.state(), "A")["id"].clone();
    uwc.ok(&format!("move {id} 100 100"));
    uwc.ok("home");
    for x in [&mut c, &mut l] {
        x.mouse();
        x.keyboard();
    }
    let output = l.bind_output();
    let mut p = Pointer::new(&uwc);
    p.to(&mut uwc, 200.0, 200.0);
    let presses = |log: Vec<String>| log.iter().filter(|e| e.starts_with("press")).count();
    let lock = |l: &mut Client| {
        l.app.lock_events.clear();
        let lock = l.lock(&output);
        l.wait_lock("locked");
        lock
    };

    // The mouse has not moved since the screen was locked: a click is the lock screen's all the same.
    let held = lock(&mut l);
    c.mouse_log();
    p.press(&mut uwc, 0x110, Pressed);
    p.press(&mut uwc, 0x110, Released);
    assert_eq!((presses(c.mouse_log()), presses(l.mouse_log())), (0, 1));
    held.unlock_and_destroy();
    l.sync();
    p.press(&mut uwc, 0x110, Pressed);
    p.press(&mut uwc, 0x110, Released);
    assert_eq!((presses(c.mouse_log()), presses(l.mouse_log())), (1, 0), "the window's again");

    // An open menu holds the keyboard: it closes, and the lock screen gets the keys.
    let menu = c.popup(&w, &seat, true);
    let held = lock(&mut l);
    c.sync();
    assert!(c.app.popup_done, "the menu closes");
    menu.destroy();
    c.key_log();
    l.key_log();
    uwc.tap(K_A);
    assert_eq!((c.key_log(), l.key_log()), (vec![], vec!["down 30".to_string(), "up 30".to_string()]));
    // Nor does one that opens now get them.
    c.app.popup_done = false;
    let menu = c.popup(&w, &seat, true);
    assert!(c.app.popup_done);
    uwc.tap(K_A);
    assert_eq!((c.key_log(), l.key_log()), (vec![], vec!["down 30".to_string(), "up 30".to_string()]));
    menu.destroy();
    held.unlock_and_destroy();
    l.sync();

    // A window that is being moved stays where it is then.
    uwc.ok("key down 125");
    p.press(&mut uwc, 0x110, Pressed);
    p.to(&mut uwc, 250.0, 200.0);
    let held = lock(&mut l);
    p.to(&mut uwc, 400.0, 400.0);
    p.press(&mut uwc, 0x110, Released);
    uwc.ok("key up 125");
    held.unlock_and_destroy();
    l.sync();
    p.to(&mut uwc, 200.0, 200.0);
    assert_eq!(rect4(&uwc.state(), "A"), (150, 100, 300, 200));

    // A drag-and-drop does not drop what it carries.
    let qh = c.queue.handle();
    let manager: wl_data_device_manager::WlDataDeviceManager = c.globals.bind(&qh, 3..=3, ()).unwrap();
    let device = manager.get_data_device(&seat, &qh, ());
    let source = manager.create_data_source(&qh, ());
    source.offer("text/plain".into());
    source.set_actions(wl_data_device_manager::DndAction::Move);
    let _pointer = seat.get_pointer(&qh, ());
    c.sync();
    p.press(&mut uwc, 0x110, Pressed);
    c.sync();
    device.start_drag(Some(&source), &w.surface, None, c.app.button_serial);
    c.sync();
    p.to(&mut uwc, 210.0, 210.0);
    c.sync();
    assert_eq!(c.app.dnd, [format!("enter {}", w.surface.id())]);
    let held = lock(&mut l);
    c.sync();
    assert_eq!(c.app.dnd.last().map(String::as_str), Some("cancelled"), "{:?}", c.app.dnd);
    p.press(&mut uwc, 0x110, Released);
    held.unlock_and_destroy();
    l.sync();
    c.mouse_log();
    p.press(&mut uwc, 0x110, Pressed);
    p.press(&mut uwc, 0x110, Released);
    assert!(presses(c.mouse_log()) > 0, "and the pointer goes about as before");
}

#[test]
fn marked_binds_work_on_a_locked_screen() {
    let log = std::env::temp_dir().join(format!("uwc-test-{}-locked-binds.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let bind = |key: &str, prop: &str| format!("{key} {prop} {{ spawn-sh \"echo {key} >> {}\"; }}\n", log.display());
    let config = format!("binds {{ {}{} }}", bind("XF86AudioMute", "allow-when-locked=true"), bind("A", ""));
    let mut uwc = Uwc::start("locked-binds", Some(&config));
    let mut c = uwc.connect();
    let _w = c.window("A", 300, 200);
    let output = c.bind_output();
    let _lock = c.lock(&output);
    c.wait_lock("locked");
    uwc.tap(K_A);
    uwc.tap(K_MUTE);
    let start = Instant::now();
    let read = || std::fs::read_to_string(&log).unwrap_or_default();
    while read().is_empty() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(50));
    let got = read();
    let _ = std::fs::remove_file(&log);
    assert_eq!(got, "XF86AudioMute\n", "and the other bind does not");
}
