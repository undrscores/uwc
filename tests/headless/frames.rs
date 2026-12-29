//! When windows are told to draw, and when their commits count.

use super::*;

/// Commit a fresh buffer on `w` asking for a frame callback, and wait (bounded) for it.
fn commit_and_wait_for_frame(c: &mut Client, w: &Window, name: &str, size: (i32, i32)) -> bool {
    let qh = c.queue.handle();
    let before = c.app.frames_done;
    w.surface.frame(&qh, ());
    let buf = c.buffer(name, size.0, size.1);
    w.surface.attach(Some(&buf), 0, 0);
    w.surface.commit();
    let start = Instant::now();
    while c.app.frames_done == before {
        if start.elapsed() > Duration::from_secs(2) {
            return false;
        }
        c.dispatch_pending();
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

/// How long a commit on `surface` waits for its frame callback.
fn frame_wait(c: &mut Client, surface: &wl_surface::WlSurface) -> Duration {
    let qh = c.queue.handle();
    let before = c.app.frames_done;
    surface.frame(&qh, ());
    surface.commit();
    let start = Instant::now();
    while c.app.frames_done == before {
        assert!(start.elapsed() < Duration::from_secs(5), "no frame callback at all");
        c.dispatch_pending();
        std::thread::sleep(Duration::from_millis(5));
    }
    start.elapsed()
}

#[test]
fn only_windows_in_view_draw_at_full_speed() {
    let mut uwc = Uwc::start("frames", Some("options { view-ms 0; open-ms 0; }"));
    let mut c = uwc.connect();
    let w = c.window("A", 300, 200);
    let mut other = uwc.connect();
    let o = other.window("B", 200, 100);
    uwc.wait("both", |s| s["windows"].as_array().unwrap().len() == 2);
    let (a, b) = (win(&uwc.state(), "A")["id"].clone(), win(&uwc.state(), "B")["id"].clone());
    let (fast, slow) = (Duration::from_millis(500), Duration::from_millis(700));
    assert!(frame_wait(&mut c, &w.surface) < fast);
    // The other window keeps the screen busy, which is no reason to draw what is not on it.
    std::thread::spawn(move || {
        for _ in 0..1000 {
            o.surface.commit();
            other.sync();
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    // Each way of not being on a screen: out of view, another tag, under a fullscreen window, the monitor off.
    for (hide, show) in [
        ("pan 5000 0".to_string(), "pan -5000 0".to_string()),
        ("view 2".into(), "view 1".into()),
        (format!("fullscreen {b}"), format!("unfullscreen {b}")),
        ("dpms off".into(), "dpms on".into()),
    ] {
        uwc.ok(&hide);
        let t = frame_wait(&mut c, &w.surface);
        assert!(t > slow, "{hide}: still told after {t:?}");
        uwc.ok(&show);
        let t = frame_wait(&mut c, &w.surface);
        assert!(t < fast, "{show}: only told after {t:?}");
    }
    // Partly in view is in view.
    uwc.ok(&format!("move {a} -299 0"));
    uwc.ok("panto 0 0");
    assert!(frame_wait(&mut c, &w.surface) < fast);

    // The lock screen draws, what is behind it does not.
    let mut l = uwc.connect();
    let output = l.bind_output();
    let (lock, surface, _role) = l.lock_with_surface(&output);
    l.wait_lock("locked");
    for _ in 0..3 {
        assert!(frame_wait(&mut l, &surface) < fast, "a lock screen has to be able to move");
    }
    assert!(frame_wait(&mut c, &w.surface) > slow);
    lock.unlock_and_destroy();
    l.sync();
    assert!(frame_wait(&mut c, &w.surface) < fast);
}

#[test]
fn a_frame_asked_for_just_before_the_window_leaves_the_view_still_comes() {
    let mut uwc = Uwc::start("frames-late", Some("options { view-ms 0; open-ms 0; }"));
    let mut c = uwc.connect();
    let w = c.window("A", 300, 200);
    uwc.wait("A", |s| s["windows"].as_array().unwrap().len() == 1);
    for (hide, show) in [("pan 5000 0", "pan -5000 0"), ("dpms off", "dpms on"), ("view 2", "view 1")] {
        c.sync();
        let qh = c.queue.handle();
        let before = c.app.frames_done;
        // The screen has just drawn something, so the answer is a refresh away and hiding is sooner.
        uwc.ok("move 1 10 10");
        w.surface.frame(&qh, ());
        w.surface.commit();
        c.conn.flush().unwrap();
        uwc.ok(hide);
        let start = Instant::now();
        while c.app.frames_done == before {
            assert!(start.elapsed() < Duration::from_secs(4), "{hide}: the program waits for ever");
            c.dispatch_pending();
            std::thread::sleep(Duration::from_millis(5));
        }
        uwc.ok(show);
    }
}

#[test]
fn presentation_feedback_is_answered_with_a_monotonic_time() {
    let uwc = Uwc::start("presentation", None);
    let mut c = uwc.connect();
    let w = c.window("Video", 200, 150);
    let qh = c.queue.handle();
    let pres: wp_presentation::WpPresentation = c.globals.bind(&qh, 1..=2, ()).unwrap();
    let _fb = pres.feedback(&w.surface, &qh, ());
    assert!(commit_and_wait_for_frame(&mut c, &w, "video-a", (200, 150)), "the frame callback arrives");
    c.sync();
    assert_eq!(c.app.presentation.len(), 1, "one feedback, one answer: {:?}", c.app.presentation);
    let said = c.app.presentation[0].clone();
    assert!(said.starts_with("presented "), "{said}");
    // The clock is CLOCK_MONOTONIC: seconds since boot, not since 1970.
    let secs: u64 = said["presented ".len()..].split('.').next().unwrap().parse().unwrap();
    assert!(secs < 365 * 24 * 3600 * 20, "a monotonic time, not the wall clock: {said}");
    // Feedback for a commit that another commit replaces before it is shown is discarded, never lost.
    let _a = pres.feedback(&w.surface, &qh, ());
    let buf = c.buffer("video-b", 200, 150);
    w.surface.attach(Some(&buf), 0, 0);
    w.surface.commit();
    let _b = pres.feedback(&w.surface, &qh, ());
    w.surface.attach(Some(&buf), 0, 0);
    w.surface.commit();
    let start = Instant::now();
    while c.app.presentation.len() < 3 && start.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(20));
        c.sync();
    }
    assert_eq!(c.app.presentation.len(), 3, "every request is answered: {:?}", c.app.presentation);
}

#[test]
fn a_client_waiting_on_fifo_barriers_keeps_running() {
    let mut uwc = Uwc::start("fifo", None);
    let mut c = uwc.connect();
    let w = c.window("Fifo", 200, 150);
    let qh = c.queue.handle();
    let mgr: wp_fifo_manager_v1::WpFifoManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let fifo = mgr.get_fifo(&w.surface, &qh, ());
    // Every commit waits for the previous one's barrier and sets its own, the way a vsynced game does.
    for i in 0..12 {
        fifo.wait_barrier();
        fifo.set_barrier();
        assert!(commit_and_wait_for_frame(&mut c, &w, "fifo", (200, 150)), "commit {i} was held for good");
    }
    // A hidden window is never drawn, and must not stall either.
    uwc.ok("view 2");
    for i in 0..6 {
        fifo.wait_barrier();
        fifo.set_barrier();
        let buf = c.buffer("fifo-hidden", 200, 150);
        w.surface.attach(Some(&buf), 0, 0);
        w.surface.commit();
        c.sync();
        std::thread::sleep(Duration::from_millis(40));
        let _ = i;
    }
    uwc.ok("view 1");
    assert!(commit_and_wait_for_frame(&mut c, &w, "fifo-back", (200, 150)), "back on screen it still runs");
}

#[test]
fn a_commit_with_a_timestamp_is_applied_at_that_time() {
    let uwc = Uwc::start("commit-timing", None);
    let mut c = uwc.connect();
    let w = c.window("Timed", 200, 150);
    let qh = c.queue.handle();
    let mgr: wp_commit_timing_manager_v1::WpCommitTimingManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let timer = mgr.get_timer(&w.surface, &qh, ());
    // CLOCK_MONOTONIC now, from the same clock the compositor uses.
    let now = {
        let mut ts = std::mem::MaybeUninit::<[i64; 2]>::uninit();
        // Safety: clock_gettime fills the two words of a timespec.
        unsafe {
            extern "C" {
                fn clock_gettime(clk: i32, ts: *mut [i64; 2]) -> i32;
            }
            assert_eq!(clock_gettime(1, ts.as_mut_ptr()), 0);
            ts.assume_init()
        }
    };
    let target = Duration::new(now[0] as u64, now[1] as u32) + Duration::from_millis(400);
    timer.set_timestamp((target.as_secs() >> 32) as u32, target.as_secs() as u32, target.subsec_nanos());
    let start = Instant::now();
    assert!(commit_and_wait_for_frame(&mut c, &w, "timed", (200, 150)), "the timed commit is applied in the end");
    let took = start.elapsed();
    assert!(took >= Duration::from_millis(300), "not before its time ({took:?})");
    assert!(took < Duration::from_millis(1500), "but not much after ({took:?})");
}
