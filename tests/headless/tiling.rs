//! The tiling layouts.

use super::*;

#[test]
fn a_row_of_windows_goes_on_and_the_view_goes_along() {
    let state = std::env::temp_dir().join(format!("uwc-test-{}-row-state", std::process::id()));
    let cfg = r#"options { tile-gap 10; tile-inner-gap 10; view-ms 0; move-ms 0 }
        binds {
            MouseLeft { drag-move; }
            MouseRight { drag-resize; }
            H { move-window "left"; }
            L { resize-window "right"; }
            W { focus-direction "left"; }
            R { close-window; }
        }"#;
    let mut uwc = Uwc::start_with_state("row1", Some(cfg), &state);
    let mut apps = Apps(vec![]);
    uwc.ok("tile row");
    for t in ["A", "B", "C"] {
        apps.open(&mut uwc, t);
    }
    // Two fit on the screen; the third is next to them, and the view goes there.
    apps.wait_rect(&mut uwc, "A", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 580));
    apps.wait_rect(&mut uwc, "C", (1000, 10, 485, 580));
    uwc.wait("the view to follow", |s| s["monitors"][0]["viewport"]["x"] == 495.0);
    // Keyboard focus takes the view back, only as far as it has to.
    uwc.tap(K_W);
    assert_eq!(uwc.view_x(), 495.0, "B is in view already");
    uwc.tap(K_W);
    uwc.wait("A in view", |s| s["monitors"][0]["viewport"]["x"] == 0.0);
    // A new window opens beside the focused one.
    apps.open(&mut uwc, "D");
    apps.wait_rect(&mut uwc, "D", (505, 10, 485, 580));
    apps.wait_rect(&mut uwc, "B", (1000, 10, 485, 580));
    // Keys that move and resize windows stay within the row.
    uwc.tap(K_H);
    apps.wait_rect(&mut uwc, "D", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "A", (505, 10, 485, 580));
    uwc.tap(K_H);
    uwc.tap(K_L);
    apps.wait_rect(&mut uwc, "D", (10, 10, 535, 580));
    apps.wait_rect(&mut uwc, "A", (555, 10, 485, 580));
    uwc.ok("tile ratio 1");
    apps.wait_rect(&mut uwc, "D", (10, 10, 980, 580));
    uwc.ok("tile ratio 0.25");
    apps.wait_rect(&mut uwc, "D", (10, 10, 238, 580));
    apps.wait_rect(&mut uwc, "A", (258, 10, 485, 580));
    let s = uwc.state();
    assert!(s["windows"].as_array().unwrap().iter().all(|w| w["floating"] == false));
    settle(&mut uwc);

    // Dropped between two others, and made wider by its edge.
    pointer_drag(&mut apps.0[3].0, 0x110, (100, 300), (700, 300));
    apps.wait_rect(&mut uwc, "A", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "D", (505, 10, 238, 580));
    settle(&mut uwc);
    pointer_drag(&mut apps.0[3].0, 0x111, (700, 300), (799, 300));
    apps.wait_rect(&mut uwc, "D", (505, 10, 337, 580));
    apps.wait_rect(&mut uwc, "B", (852, 10, 485, 580));

    // Order and widths are there again after a restart, whatever comes first.
    uwc.ok("session save");
    uwc.ok("quit");
    let start = Instant::now();
    while uwc.child.try_wait().unwrap().is_none() {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(apps);
    let mut uwc = Uwc::start_with_state("row2", Some(cfg), &state);
    let mut apps = Apps(vec![]);
    for t in ["C", "D", "B", "A"] {
        apps.open(&mut uwc, t);
    }
    apps.wait_rect(&mut uwc, "D", (505, 10, 337, 580));
    apps.wait_rect(&mut uwc, "B", (852, 10, 485, 580));
    apps.wait_rect(&mut uwc, "C", (1347, 10, 485, 580));

    // Closing the last one: the view does not stay on nothing.
    let c = win(&uwc.state(), "C")["id"].as_u64().unwrap();
    uwc.ok(&format!("focus {c}"));
    uwc.wait("the end of the row", |s| s["monitors"][0]["viewport"]["x"] == 842.0);
    drop(apps.0.remove(0));
    let s = uwc.wait("C to close", |s| s["windows"].as_array().unwrap().iter().all(|w| w["title"] != "C"));
    assert_eq!(win(&s, "B")["focused"], true, "its neighbour, though A was used last");
    assert!(uwc.view_x() <= 842.0);
    let a = win(&s, "A")["id"].as_u64().unwrap();
    uwc.ok(&format!("focus {a}"));
    uwc.wait("the start of the row", |s| s["monitors"][0]["viewport"]["x"] == 0.0);
    let b = win(&s, "B")["id"].as_u64().unwrap();
    uwc.ok(&format!("focus {b}"));
    uwc.wait("B whole", |s| s["monitors"][0]["viewport"]["x"] == 347.0);
    drop(apps);
    drop(uwc);
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn in_monocle_every_window_has_the_whole_area() {
    let cfg = "options { tile-gap 10; view-ms 0; move-ms 0 }\n\
               binds { H { focus-direction \"left\"; }\n L { focus-direction \"right\"; } }\ninclude \"not-there.kdl\" optional=true";
    let mut uwc = Uwc::start("monocle", Some(cfg));
    assert_eq!(uwc.state()["config_error"], Value::Null);
    let mut apps = Apps(vec![]);
    uwc.ok("tile monocle");
    for t in ["A", "B", "C"] {
        apps.open(&mut uwc, t);
    }
    for t in ["A", "B", "C"] {
        apps.wait_rect(&mut uwc, t, (10, 10, 980, 580));
    }
    let focused = |uwc: &mut Uwc| {
        let s = uwc.state();
        s["windows"].as_array().unwrap().iter().find(|w| w["focused"] == true).unwrap()["title"].clone()
    };
    let mut seen = vec![focused(&mut uwc)];
    for key in [K_L, K_H, K_H, K_H, K_L] {
        uwc.tap(key);
        seen.push(focused(&mut uwc));
    }
    assert_eq!(seen, ["C", "C", "B", "A", "A", "B"]);
}

pub fn tiling_uwc(name: &str) -> Uwc {
    let mut uwc = Uwc::start(name, None);
    uwc.ok("set tile-gap 10");
    uwc.ok("set tile-inner-gap 10");
    uwc.ok("set tile-ratio 0.5");
    uwc
}

#[test]
fn tiling_lays_windows_out_and_keeps_them_there() {
    // The screen is 1000x600 at the origin: with gaps of 10 the master column is 485 wide, and the
    // stack beside it shares 580 px of height.
    let mut uwc = tiling_uwc("tiling");
    let mut apps = Apps(vec![]);
    for t in ["A", "B", "C"] {
        apps.open(&mut uwc, t);
    }
    let ids: Vec<u64> = ["A", "B", "C"].iter().map(|t| win(&uwc.state(), t)["id"].as_u64().unwrap()).collect();

    uwc.ok("tile master-stack");
    apps.wait_rect(&mut uwc, "A", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 285));
    let s = apps.wait_rect(&mut uwc, "C", (505, 305, 485, 285));
    let t = &s["monitors"][0]["tags"][0]["tiling"];
    assert_eq!(
        (t["layout"].clone(), t["ratio"].clone(), t["masters"].clone()),
        ("master-stack".into(), 0.5.into(), 1.into())
    );
    assert_eq!(
        (t["x"].clone(), t["y"].clone(), t["width"].clone(), t["height"].clone()),
        (0.into(), 0.into(), 1000.into(), 600.into())
    );
    assert!(s["monitors"][0]["tags"][1]["tiling"].is_null(), "only the tag in use is tiled");
    assert!(s["windows"].as_array().unwrap().iter().all(|w| w["floating"] == false));

    // Panning only moves the camera: the tiles stay where they are on the canvas.
    uwc.ok("pan 300 0");
    let s = uwc.state();
    assert_eq!(rect4(&s, "B"), (505, 10, 485, 285));
    assert_eq!(s["monitors"][0]["tags"][0]["tiling"]["x"], 0);
    uwc.ok("home");

    // A new window joins the layout: the stack now has three.
    apps.open(&mut uwc, "D");
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 187));
    apps.wait_rect(&mut uwc, "C", (505, 207, 485, 187));
    apps.wait_rect(&mut uwc, "D", (505, 404, 485, 186));
    assert_eq!(rect4(&uwc.state(), "A"), (10, 10, 485, 580));

    // Minimizing one closes the gap; restoring puts it back in.
    let id_d = win(&uwc.state(), "D")["id"].as_u64().unwrap();
    uwc.ok(&format!("minimize {id_d}"));
    apps.wait_rect(&mut uwc, "C", (505, 305, 485, 285));
    uwc.ok(&format!("restore {id_d}"));
    apps.wait_rect(&mut uwc, "D", (505, 404, 485, 186));

    // Moving a tile by hand takes it out of the layout, and the others close up around the gap.
    uwc.ok(&format!("move {} 300 250", ids[1]));
    let s = apps.wait_rect(&mut uwc, "C", (505, 10, 485, 285));
    assert_eq!(rect4(&s, "B").0, 300);
    assert_eq!((win(&s, "B")["floating"].clone(), win(&s, "C")["floating"].clone()), (true.into(), false.into()));
    apps.wait_rect(&mut uwc, "D", (505, 305, 485, 285));
    // Floated windows can be put back.
    uwc.ok(&format!("unfloat {}", ids[1]));
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 187));
    uwc.ok(&format!("float {}", ids[1]));
    apps.wait_rect(&mut uwc, "D", (505, 305, 485, 285));
    uwc.ok(&format!("unfloat {}", ids[1]));

    // Layout options re-place everything: two masters, and a wider master column.
    uwc.ok("tile masters 2");
    apps.wait_rect(&mut uwc, "B", (10, 305, 485, 285));
    uwc.ok("tile masters 1");
    uwc.ok("tile ratio 0.6");
    let s = apps.wait_rect(&mut uwc, "A", (10, 10, 582, 580));
    assert_eq!(s["monitors"][0]["tags"][0]["tiling"]["ratio"], 0.6);
    assert!(uwc.cmd("tile ratio 2").get("error").is_some());
    assert!(uwc.cmd("tile nonsense").get("error").is_some());
    assert!(uwc.cmd("float 9999").get("error").is_some());

    // Stepping through the layouts ends in off, which leaves the windows where they are.
    uwc.ok("tile ratio 0.5");
    let mut seen = vec![];
    for _ in 0..7 {
        uwc.ok("tile cycle");
        seen.push(uwc.state()["monitors"][0]["tags"][0]["tiling"]["layout"].clone());
    }
    let want: Vec<Value> = ["dwindle", "spiral", "columns", "row", "monocle", "", "master-stack"]
        .map(|l| if l.is_empty() { Value::Null } else { l.into() })
        .to_vec();
    assert_eq!(seen, want);
    uwc.ok("tile off");
    apps.follow();
    let s = uwc.state();
    assert!(s["monitors"][0]["tags"][0]["tiling"].is_null());
    assert!(s["windows"].as_array().unwrap().iter().all(|w| w["floating"] == true));
    let before = rect4(&s, "C");
    apps.open(&mut uwc, "E");
    assert_eq!(rect4(&uwc.state(), "C"), before, "nothing is tiled any more");
}

#[test]
fn keys_swap_promote_and_widen_tiles() {
    let mut uwc = tiling_uwc("tile-keys");
    let mut apps = Apps(vec![]);
    uwc.ok("tile master-stack");
    for t in ["A", "B", "C", "D"] {
        apps.open(&mut uwc, t);
    }
    // A at the left, B, C and D under each other at the right.
    apps.wait_rect(&mut uwc, "D", (505, 404, 485, 186));
    apps.wait_rect(&mut uwc, "A", (10, 10, 485, 580));
    // Up past C, and no further than there are windows on that side.
    uwc.ok("action move-window up");
    apps.wait_rect(&mut uwc, "C", (505, 404, 485, 186));
    uwc.ok("action move-window right");
    uwc.ok("action move-window left");
    apps.wait_rect(&mut uwc, "D", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "A", (505, 207, 485, 187));
    // To the front, with the others in their order after it; the one that is there already lets the next one be it.
    let s = uwc.state();
    uwc.ok(&format!("focus {}", win(&s, "C")["id"]));
    uwc.ok("home");
    uwc.ok("action tile-promote");
    apps.wait_rect(&mut uwc, "C", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "D", (505, 10, 485, 187));
    uwc.ok("action tile-promote");
    apps.wait_rect(&mut uwc, "C", (505, 10, 485, 187));
    let s = apps.wait_rect(&mut uwc, "D", (10, 10, 485, 580));
    assert_eq!(win(&s, "D")["focused"], true);
    // Wider: by 50 px (`move-step`), whichever side of the split it is on.
    uwc.ok("action resize-window right");
    apps.wait_rect(&mut uwc, "D", (10, 10, 535, 580));
    uwc.ok("action focus-direction right");
    uwc.ok("action resize-window right");
    uwc.ok("action resize-window right");
    apps.wait_rect(&mut uwc, "D", (10, 10, 435, 580));
    let s = uwc.state();
    assert!(s["windows"].as_array().unwrap().iter().all(|w| w["floating"] == false), "none left the layout");
    // From list to list, coming in at the front.
    let mut layouts = Vec::new();
    for _ in 0..4 {
        uwc.ok("action tile-cycle columns row off");
        layouts.push(uwc.state()["monitors"][0]["tags"][0]["tiling"]["layout"].clone());
    }
    assert_eq!(layouts, [Value::from("columns"), "row".into(), Value::Null, "columns".into()]);
    assert!(uwc.cmd("action tile-cycle columns nope")["error"].is_string());
}

#[test]
fn tile_once_arranges_and_leaves_the_windows_floating() {
    let mut uwc = tiling_uwc("tileonce");
    let mut apps = Apps(vec![]);
    for t in ["A", "B"] {
        apps.open(&mut uwc, t);
    }
    uwc.ok("tile once columns");
    apps.wait_rect(&mut uwc, "A", (10, 10, 485, 580));
    let s = apps.wait_rect(&mut uwc, "B", (505, 10, 485, 580));
    assert!(s["monitors"][0]["tags"][0]["tiling"].is_null(), "nothing stays on");
    assert!(s["windows"].as_array().unwrap().iter().all(|w| w["floating"] == true));
    // A third window is left alone, and moving one is just moving it.
    apps.open(&mut uwc, "C");
    assert_eq!(rect4(&uwc.state(), "A"), (10, 10, 485, 580));
    let ia = win(&uwc.state(), "A")["id"].as_u64().unwrap();
    uwc.ok(&format!("move {ia} 40 40"));
    assert_eq!(rect4(&uwc.state(), "B"), (505, 10, 485, 580));
}

#[test]
fn the_tile_area_is_what_the_view_shows_when_the_layout_is_turned_on() {
    let mut uwc = tiling_uwc("tilearea");
    let mut apps = Apps(vec![]);
    apps.open(&mut uwc, "A");
    uwc.ok("pan 500 100");
    uwc.ok("tile columns");
    let s = apps.wait_rect(&mut uwc, "A", (510, 110, 980, 580));
    assert_eq!(s["monitors"][0]["tags"][0]["tiling"]["x"], 500);
    // Zoomed out it covers more canvas; run `tile` again to re-anchor.
    uwc.ok("zoom 0.5");
    uwc.ok("tile columns");
    let s = uwc.state();
    let t = &s["monitors"][0]["tags"][0]["tiling"];
    assert_eq!((t["width"].clone(), t["height"].clone()), (2000.into(), 1200.into()));
}

#[test]
fn tiling_leaves_rule_floated_windows_and_dialogs_alone() {
    let cfg = "options {\n tile-gap 10\n tile-inner-gap 10\n tile-ratio 0.5\n}\nrule {\n match title=\"Float*\"\n open { float }\n}\n";
    let mut uwc = Uwc::start("tilefloat", Some(cfg));
    let mut apps = Apps(vec![]);
    apps.open(&mut uwc, "A");
    apps.open(&mut uwc, "Float1");
    uwc.ok("tile master-stack");
    let s = apps.wait_rect(&mut uwc, "A", (10, 10, 980, 580));
    assert_eq!(win(&s, "Float1")["floating"], true);
    assert_eq!(rect4(&s, "Float1").2, 300, "the floating window keeps its own size");

    // A dialog opens over its parent instead of taking a slot.
    let (c, parent, _) = &mut apps.0[0];
    let _dlg = c.window_with_parent("Dialog", 200, 100, Some(&*parent));
    let s = uwc.wait("dialog", |s| s["windows"].as_array().unwrap().len() == 3);
    assert_eq!(win(&s, "Dialog")["floating"], true);
    assert_eq!(rect4(&s, "A"), (10, 10, 980, 580));
}

pub fn tiling_pointer_config() -> &'static str {
    "options {\n tile-gap 10\n tile-inner-gap 10\n tile-ratio 0.5\n}\nbinds {\n MouseLeft { drag-move; }\n MouseRight { drag-resize; }\n}\n"
}

#[test]
fn a_tile_that_will_not_shrink_gets_room_and_a_fixed_size_window_floats() {
    let mut uwc = tiling_uwc("tilemin");
    let mut apps = Apps(vec![]);
    for t in ["A", "B", "C"] {
        apps.open(&mut uwc, t);
    }
    // C announces a minimum height: it gets it, and B takes the rest of the stack.
    apps.0[2].1.toplevel.set_min_size(300, 450);
    apps.0[2].1.surface.commit();
    apps.0[2].0.sync();
    uwc.ok("tile master-stack");
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 120));
    apps.wait_rect(&mut uwc, "C", (505, 140, 485, 450));

    // A client that announces nothing but draws bigger than it was told is given the room too.
    uwc.ok("tile off");
    apps.0[2].1.toplevel.set_min_size(0, 0);
    apps.0[2].1.surface.commit();
    uwc.ok("tile master-stack");
    apps.wait_rect(&mut uwc, "C", (505, 305, 485, 285));
    let (c, w, _) = &mut apps.0[2];
    let big = c.buffer("C-big", 485, 400);
    w.surface.attach(Some(&big), 0, 0);
    w.surface.commit();
    w._buf = big;
    c.sync();
    apps.wait_rect(&mut uwc, "C", (505, 190, 485, 400));
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 170));

    // A window with one fixed size is not tiled.
    apps.open(&mut uwc, "F");
    apps.0[3].1.toplevel.set_min_size(300, 200);
    apps.0[3].1.toplevel.set_max_size(300, 200);
    apps.0[3].1.surface.commit();
    apps.0[3].0.sync();
    let s = uwc.wait("F floats", |s| win(s, "F")["floating"] == true);
    assert_eq!(win(&s, "C")["floating"], false);
    // The others have closed up around it: three tiles, not four.
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 170));
}

#[test]
fn dropping_a_tile_on_another_swaps_them_and_resizing_moves_the_split() {
    let mut uwc = Uwc::start("tiledrag", Some(tiling_pointer_config()));
    let mut apps = Apps(vec![]);
    for t in ["A", "B", "C"] {
        apps.open(&mut uwc, t);
    }
    uwc.ok("tile master-stack");
    apps.wait_rect(&mut uwc, "A", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "C", (505, 305, 485, 285));
    settle(&mut uwc);

    // Carry A (the master) onto C: the two swap places.
    pointer_drag(&mut apps.0[0].0, 0x110, (250, 300), (750, 450));
    let s = apps.wait_rect(&mut uwc, "A", (505, 305, 485, 285));
    assert_eq!(rect4(&s, "C"), (10, 10, 485, 580));
    assert_eq!(rect4(&s, "B"), (505, 10, 485, 285));
    assert!(s["windows"].as_array().unwrap().iter().all(|w| w["floating"] == false));
    settle(&mut uwc);

    // Dropped in a gap or anywhere inside the area: back into its slot.
    pointer_drag(&mut apps.0[1].0, 0x110, (750, 150), (500, 300));
    let s = apps.wait_rect(&mut uwc, "B", (505, 10, 485, 285));
    assert_eq!(win(&s, "B")["floating"], false);
    settle(&mut uwc);

    // Resizing a tile with the mouse moves the split with the pointer's horizontal travel.
    pointer_drag(&mut apps.0[2].0, 0x111, (700, 400), (798, 400));
    let s = uwc.state();
    let ratio = s["monitors"][0]["tags"][0]["tiling"]["ratio"].as_f64().unwrap();
    assert!((ratio - 0.601).abs() < 0.005, "ratio {ratio}");
    apps.wait_rect(&mut uwc, "C", (10, 10, 583, 580));
    assert_eq!(win(&uwc.state(), "A")["floating"], false);
}
