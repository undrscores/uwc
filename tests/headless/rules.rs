//! Window rules.

use super::*;

const RULES: &str = r#"
rule {
    match title="Pip"
    open { pinned; size 320 180; position 20 20; focus false }
}
rule {
    match title="Later"
    open { tag 5 }
}
rule {
    match title="Hidden*"
    open { minimized }
}
rule {
    match title="Big"
    open { fullscreen }
}
rule {
    match app-id="uwc.*" focused=false
    exclude title="Pip"
    border-width 9
}
"#;

#[test]
fn open_rules_place_size_and_hide_new_windows() {
    let mut uwc = Uwc::start("open-rules", Some(RULES));
    let mut c = uwc.connect();
    let _main = c.window("Main", 300, 200);
    let main = win(&uwc.wait("Main", |s| !s["windows"].as_array().unwrap().is_empty()), "Main")["id"].clone();

    let _pip = c.window("Pip", 500, 500);
    let s = uwc.wait("Pip", |s| s["windows"].as_array().unwrap().len() == 2);
    let pip = win(&s, "Pip");
    assert_eq!(
        (pip["pinned"].clone(), pip["width"].clone(), pip["height"].clone()),
        (true.into(), 320.into(), 180.into())
    );
    assert_eq!((num(&pip["x"]), num(&pip["y"])), (20.0, 20.0), "a pinned window's position is a screen spot");
    assert_eq!(s["keyboard_focus"]["window"], main, "focus false keeps the keyboard where it was");

    let _later = c.window("Later", 100, 100);
    let s = uwc.wait("Later", |s| s["windows"].as_array().unwrap().len() == 3);
    assert_eq!(win(&s, "Later")["tags"], 16);
    assert_eq!(s["keyboard_focus"]["window"], main, "a window opening out of sight does not take the keyboard");

    let _hidden = c.window("Hidden scratch", 100, 100);
    let s = uwc.wait("Hidden", |s| s["windows"].as_array().unwrap().len() == 4);
    assert_eq!(win(&s, "Hidden scratch")["minimized"], true);

    let _big = c.window("Big", 100, 100);
    let s = uwc.wait("Big", |s| s["windows"].as_array().unwrap().len() == 5);
    let big = win(&s, "Big");
    assert_eq!(
        (big["fullscreen"].clone(), big["width"].clone(), big["height"].clone()),
        (true.into(), 1000.into(), 600.into()),
        "fullscreen from the very first configure"
    );
}

/// foot asks for its decoration before its first commit. The answer to that took the place of the first configure, and
/// `open { }` was not looked at.
#[test]
fn open_rules_work_for_a_window_that_asks_for_its_decoration_first() {
    use wayland_protocols::xdg::decoration::zv1::client::{
        zxdg_decoration_manager_v1::ZxdgDecorationManagerV1, zxdg_toplevel_decoration_v1::Mode,
    };

    let mut uwc = Uwc::start("open-decoration", Some(RULES));
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let deco: ZxdgDecorationManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let _pip = c.window_asking("Pip", 500, 500, |t| {
        deco.get_toplevel_decoration(t, &qh, ()).set_mode(Mode::ServerSide);
    });
    let s = uwc.wait("Pip", |s| !s["windows"].as_array().unwrap().is_empty());
    let pip = win(&s, "Pip");
    assert_eq!(
        (pip["pinned"].clone(), pip["width"].clone(), pip["height"].clone()),
        (true.into(), 320.into(), 180.into())
    );
    assert_eq!((num(&pip["x"]), num(&pip["y"])), (20.0, 20.0));
}

/// It is on every tag, which does not make them all used ones: a bar would show nine.
#[test]
fn a_pinned_window_does_not_occupy_the_tags() {
    let mut uwc = Uwc::start("pinned-tags", Some(RULES));
    let mut c = uwc.connect();
    let used = |s: &Value| -> Vec<bool> {
        let tags = s["monitors"][0]["tags"].as_array().unwrap();
        tags.iter().map(|t| t["occupied"] == true).collect()
    };
    let _pip = c.window("Pip", 500, 500);
    let s = uwc.wait("Pip", |s| !s["windows"].as_array().unwrap().is_empty());
    assert!(!used(&s).contains(&true), "{:?}", used(&s));
    let _later = c.window("Later", 100, 100);
    let s = uwc.wait("Later", |s| s["windows"].as_array().unwrap().len() == 2);
    assert_eq!(used(&s).iter().position(|u| *u), Some(4));
    assert_eq!(used(&s).iter().filter(|u| **u).count(), 1);
}

#[test]
fn decoration_rules_follow_window_state_live() {
    let mut uwc = Uwc::start("deco-rules", Some(RULES));
    let mut c = uwc.connect();
    let _a = c.window("A", 300, 200);
    let _b = c.window("B", 300, 200);
    let s = uwc.wait("two", |s| s["windows"].as_array().unwrap().len() == 2);
    let (a, b) = (win(&s, "A")["id"].as_u64().unwrap(), win(&s, "B")["id"].as_u64().unwrap());
    let bw = |uwc: &mut Uwc, id: u64| uwc.cmd(&format!("get-window {id}"))["options"]["border-width"].clone();
    let base = uwc.cmd("get border-width")["value"].clone();
    assert_ne!(base, 9);
    // B has focus; the focused=false rule thickens A's border only.
    assert_eq!((bw(&mut uwc, a), bw(&mut uwc, b)), (9.into(), base.clone()));
    uwc.ok(&format!("focus {a}"));
    assert_eq!((bw(&mut uwc, a), bw(&mut uwc, b)), (base, 9.into()), "the rule follows focus");

    // Rules over IPC: later ones win, and `rule clear` / reload drop them.
    uwc.ok(r#"rule { match title="A"; opacity 0.5; border-width 3 }"#);
    let o = uwc.cmd(&format!("get-window {a}"))["options"].clone();
    assert_eq!((o["opacity"].clone(), o["border-width"].clone()), (0.5.into(), 3.into()));
    assert_eq!(uwc.cmd("rules"), serde_json::json!({"event": "rules", "file": 5, "ipc": 1}));
    for bad in [r"rule { match app-id=1 }", "rule { sloppy-focus false }", "rule nonsense", "rule { opacity 9 }"] {
        assert!(uwc.cmd(bad).get("error").is_some(), "should refuse: {bad}");
    }
    uwc.ok("rule clear");
    assert_eq!(uwc.cmd(&format!("get-window {a}"))["options"]["opacity"], 1.0);
    uwc.ok(r"rule { opacity 0.7 }");
    uwc.ok("reload");
    assert_eq!(uwc.cmd("rules")["ipc"], 0, "reload drops IPC rules");
}

#[test]
fn blur_radius_is_an_option_and_a_per_window_rule() {
    let mut uwc = Uwc::start("blur-option", Some("rule { match title=\"Glass\"; blur-radius 14 }"));
    let mut c = uwc.connect();
    let _a = c.window("Glass", 300, 200);
    let _b = c.window("Solid", 300, 200);
    let s = uwc.wait("two", |s| s["windows"].as_array().unwrap().len() == 2);
    let (glass, solid) = (win(&s, "Glass")["id"].as_u64().unwrap(), win(&s, "Solid")["id"].as_u64().unwrap());
    let radius = |uwc: &mut Uwc, id: u64| uwc.cmd(&format!("get-window {id}"))["options"]["blur-radius"].clone();
    assert_eq!(uwc.cmd("get blur-radius")["value"], 0.0, "off by default");
    assert_eq!((radius(&mut uwc, glass), radius(&mut uwc, solid)), (14.0.into(), 0.0.into()));
    uwc.ok("set blur-radius 6");
    assert_eq!(
        (radius(&mut uwc, glass), radius(&mut uwc, solid)),
        (14.0.into(), 6.0.into()),
        "a rule beats the option"
    );
    for bad in ["set blur-radius -1", "set blur-radius 1000", "set blur-radius wide"] {
        assert!(uwc.cmd(bad).get("error").is_some(), "{bad}");
    }
    // Headless has no renderer: a blurred window must not break anything there.
    uwc.ok(&format!("focus {glass}"));
    c.sync();
}
