//! What comes back after a restart.

use super::*;

#[test]
fn the_canvas_comes_back_after_a_restart() {
    let state = std::env::temp_dir().join(format!("uwc-test-{}-session-state", std::process::id()));
    let file = state.join("uwc/session.json");
    let where_a;
    {
        let mut uwc = Uwc::start_with_state("session1", None, &state);
        let mut c = uwc.connect();
        let _a = c.window("A", 300, 200);
        let _b = c.window("B", 200, 100);
        let s = uwc.wait("two", |s| s["windows"].as_array().unwrap().len() == 2);
        let (a, b) = (win(&s, "A")["id"].as_u64().unwrap(), win(&s, "B")["id"].as_u64().unwrap());
        uwc.ok(&format!("move {a} 1234 567"));
        uwc.ok(&format!("window-scale {a} 0.75"));
        // Scaling keeps the centre, so the corner moved: remember where it is now.
        let s = uwc.state();
        where_a = (num(&win(&s, "A")["x"]), num(&win(&s, "A")["y"]));
        uwc.ok(&format!("pin {b}"));
        uwc.ok("panto 40 50");
        uwc.ok("bookmark save 2");
        uwc.ok("view 3");
        uwc.ok("panto 500 -200");
        uwc.ok("session save");
        assert!(file.exists());
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "the session file names your windows: owner only, was {mode:o}");
        }
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(saved["windows"].as_array().unwrap().len(), 2);
        uwc.quit();
    }

    let mut uwc = Uwc::start_with_state("session2", None, &state);
    let s = uwc.state();
    let m = &s["monitors"][0];
    assert_eq!(m["tags"][2]["active"], true, "the tags in view come back");
    assert_eq!((num(&m["viewport"]["x"]), num(&m["viewport"]["y"])), (500.0, -200.0), "and their views");
    assert_eq!(m["tags"][0]["bookmarks"][0]["n"], 2, "and the bookmarks");

    let mut c = uwc.connect();
    let _a = c.window("A", 640, 480);
    let s = uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let a = win(&s, "A");
    assert_eq!((num(&a["x"]), num(&a["y"]), num(&a["scale"])), (where_a.0, where_a.1, 0.75), "where it was, its scale");
    assert_eq!((num(&a["width"]), num(&a["height"])), (300.0, 200.0), "its size, in the first configure");
    assert_eq!(a["tags"], 1);
    let _b = c.window("B", 200, 100);
    let s = uwc.wait("B", |s| s["windows"].as_array().unwrap().len() == 2);
    assert_eq!(win(&s, "B")["pinned"], true);
    // Nothing remembered for this one: it opens as usual.
    let _c2 = c.window("C", 100, 100);
    let s = uwc.wait("C", |s| s["windows"].as_array().unwrap().len() == 3);
    assert_eq!(win(&s, "C")["tags"], 4, "on the tag in view");

    uwc.ok("session forget");
    assert!(!file.exists());
    assert!(uwc.cmd("session").get("error").is_some());
    drop(uwc);
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn a_tags_tiling_layout_comes_back_after_a_restart() {
    let state = std::env::temp_dir().join(format!("uwc-test-{}-tiling-state", std::process::id()));
    {
        let mut uwc = Uwc::start_with_state("tile-session1", None, &state);
        uwc.ok("set tile-gap 10");
        uwc.ok("set tile-inner-gap 10");
        uwc.ok("tile dwindle");
        uwc.ok("tile ratio 0.6");
        uwc.ok("session save");
        uwc.quit();
    }
    let mut uwc = Uwc::start_with_state("tile-session2", None, &state);
    let s = uwc.state();
    let t = &s["monitors"][0]["tags"][0]["tiling"];
    assert_eq!((t["layout"].clone(), t["ratio"].clone()), ("dwindle".into(), 0.6.into()), "layout and split");
    assert_eq!(
        (t["x"].clone(), t["y"].clone(), t["width"].clone(), t["height"].clone()),
        (0.into(), 0.into(), 1000.into(), 600.into()),
        "and the area it works in"
    );
    assert!(s["monitors"][0]["tags"][1]["tiling"].is_null(), "untiled tags stay untiled");
    // Windows tile into it as they open: the first fills the area, the second takes the 0.4 side.
    uwc.ok("set tile-gap 10");
    uwc.ok("set tile-inner-gap 10");
    let mut apps = Apps(vec![]);
    apps.open(&mut uwc, "A");
    apps.open(&mut uwc, "B");
    let s = uwc.state();
    assert!(s["windows"].as_array().unwrap().iter().all(|w| w["floating"] == false));
    assert_eq!(rect4(&s, "A").0, 10, "tiled into the restored layout");
    drop(apps);
    drop(uwc);
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn tiles_and_floats_come_back_in_place_whatever_order_the_apps_start_in() {
    let state = std::env::temp_dir().join(format!("uwc-test-{}-tile-order-state", std::process::id()));
    let quit = |mut uwc: Uwc| {
        uwc.quit();
    };
    {
        let mut uwc = Uwc::start_with_state("tile-order1", Some(tiling_pointer_config()), &state);
        let mut apps = Apps(vec![]);
        for t in ["A", "B", "C", "D"] {
            apps.open(&mut uwc, t);
        }
        // D floats, A (the master) and C swap: the layout is C, B, A.
        let d = win(&uwc.state(), "D")["id"].as_u64().unwrap();
        uwc.ok(&format!("float {d}"));
        uwc.ok(&format!("move {d} 1200 50"));
        // The last ones did not fit on the screen any more, so the view went after them.
        uwc.ok("home");
        uwc.ok("tile master-stack");
        apps.wait_rect(&mut uwc, "C", (505, 305, 485, 285));
        settle(&mut uwc);
        pointer_drag(&mut apps.0[0].0, 0x110, (250, 300), (750, 450));
        apps.wait_rect(&mut uwc, "C", (10, 10, 485, 580));
        apps.wait_rect(&mut uwc, "A", (505, 305, 485, 285));
        quit(uwc);
    }
    {
        // They come back in another order, with a stranger in between; C, the master, does not come back.
        let mut uwc = Uwc::start_with_state("tile-order2", Some(tiling_pointer_config()), &state);
        let mut apps = Apps(vec![]);
        for t in ["A", "D", "B"] {
            apps.open(&mut uwc, t);
        }
        // Until C is back the others fill the layout, in their order.
        apps.wait_rect(&mut uwc, "B", (10, 10, 485, 580));
        let s = apps.wait_rect(&mut uwc, "A", (505, 10, 485, 580));
        assert_eq!((win(&s, "D")["floating"].clone(), rect4(&s, "D").0), (true.into(), 1200), "D still floats, there");
        quit(uwc);
    }
    // Even another restart later C is the master again, and B is before A.
    let mut uwc = Uwc::start_with_state("tile-order3", Some(tiling_pointer_config()), &state);
    let mut apps = Apps(vec![]);
    for t in ["A", "C", "B", "D"] {
        apps.open(&mut uwc, t);
    }
    apps.wait_rect(&mut uwc, "C", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 285));
    apps.wait_rect(&mut uwc, "A", (505, 305, 485, 285));
    // Windows nobody remembers go last.
    apps.open(&mut uwc, "E");
    apps.wait_rect(&mut uwc, "E", (505, 404, 485, 186));
    drop(apps);
    drop(uwc);
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn windows_share_a_frame_again_after_a_restart() {
    let state = std::env::temp_dir().join(format!("uwc-test-{}-tabs-state", std::process::id()));
    let tab = |s: &Value, t: &str| win(s, t)["tab"].clone();
    {
        let mut uwc = Uwc::start_with_state("tabs-session1", None, &state);
        let mut apps = Apps(vec![]);
        uwc.ok("tile columns");
        for t in ["A", "B", "C", "D"] {
            apps.open(&mut uwc, t);
        }
        let s = uwc.state();
        let id = |t: &str| win(&s, t)["id"].as_u64().unwrap();
        for t in ["C", "D"] {
            uwc.ok(&format!("tab-into {} {}", id(t), id("A")));
        }
        uwc.ok(&format!("focus {}", id("C")));
        assert_eq!(
            (tab(&uwc.state(), "A")["at"].clone(), tab(&uwc.state(), "C")["shown"].clone()),
            (0.into(), true.into())
        );
        uwc.ok("session save");
        uwc.quit();
    }
    // In another order than they had, and one of them stays away.
    let mut uwc = Uwc::start_with_state("tabs-session2", None, &state);
    let mut apps = Apps(vec![]);
    apps.open(&mut uwc, "D");
    assert!(tab(&uwc.state(), "D").is_null(), "alone for now");
    for t in ["B", "C"] {
        apps.open(&mut uwc, t);
    }
    let s = uwc.state();
    assert_eq!((tab(&s, "C")["at"].clone(), tab(&s, "D")["at"].clone()), (0.into(), 1.into()), "{s}");
    assert_eq!(tab(&s, "C")["shown"], true);
    // The frame has its slot, left of B, and more room above than B.
    let (c, b) = (rect4(&s, "C"), rect4(&s, "B"));
    assert!(c.0 < b.0 && c.1 > b.1, "{c:?} {b:?}");
    let _ = std::fs::remove_dir_all(&state);
}
