//! Bars, launchers and menus.

use super::*;

#[test]
fn layer_surfaces_can_ask_for_a_background_effect() {
    let mut uwc = Uwc::start("bgfx", None);
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let mgr: ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1 = c.globals.bind(&qh, 1..=1, ()).unwrap();
    let bar = c.layer(
        "bar",
        zwlr_layer_shell_v1::Layer::Top,
        zwlr_layer_surface_v1::Anchor::Top | zwlr_layer_surface_v1::Anchor::Left | zwlr_layer_surface_v1::Anchor::Right,
        (1000, 24),
        24,
        zwlr_layer_surface_v1::KeyboardInteractivity::None,
    );
    let fx = mgr.get_background_effect(&bar.surface, &qh, ());
    fx.set_blur_region(None);
    c.sync();
    c.sync();
    // The blur capability is advertised, and the compositor carries on with the layer up.
    assert_eq!(c.app.bg_caps, Some(1), "capability blur");
    let s = uwc.state();
    assert!(s["monitors"][0]["layers"].as_array().unwrap().iter().any(|l| l["namespace"] == "bar"));
    // One effect object per surface at a time, but another may follow.
    fx.destroy();
    let fx = mgr.get_background_effect(&bar.surface, &qh, ());
    c.sync();
    uwc.state();
    // Using it after its surface is gone is an error, for that client only.
    bar.surface.destroy();
    fx.set_blur_region(None);
    assert!(c.queue.roundtrip(&mut c.app).is_err(), "surface_destroyed");
    let mut c = uwc.connect();
    let mgr: ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1 =
        c.globals.bind(&qh_of(&c), 1..=1, ()).unwrap();
    let s = c.app.compositor.create_surface(&qh_of(&c), ());
    let _one = mgr.get_background_effect(&s, &qh_of(&c), ());
    c.sync();
    let _two = mgr.get_background_effect(&s, &qh_of(&c), ());
    assert!(c.queue.roundtrip(&mut c.app).is_err(), "background_effect_exists");
    uwc.state();
}

#[test]
fn bars_reserve_space_and_windows_open_in_the_rest() {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity as K};
    let mut uwc = Uwc::start("bar", None);
    let mut c = uwc.connect();
    // A 30 px bar along the top edge, full width (width 0 = stretch between the anchors).
    let _bar = c.layer(
        "bar",
        zwlr_layer_shell_v1::Layer::Top,
        Anchor::Top | Anchor::Left | Anchor::Right,
        (0, 30),
        30,
        K::None,
    );
    let s = uwc.wait("bar", |s| !s["monitors"][0]["layers"].as_array().unwrap().is_empty());
    let m = &s["monitors"][0];
    let bar = &m["layers"][0];
    assert_eq!((&bar["namespace"], &bar["layer"]), (&"bar".into(), &"top".into()));
    assert_eq!((num(&bar["x"]), num(&bar["y"]), num(&bar["width"]), num(&bar["height"])), (0.0, 0.0, 1000.0, 30.0));
    let wa = &m["work_area"];
    assert_eq!((num(&wa["y"]), num(&wa["height"])), (30.0, 570.0), "the bar's exclusive zone is reserved");

    // A window opens centred in what is left: y = 30 + (570 - 200) / 2.
    let _w = c.window("A", 300, 200);
    let s = uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let a = win(&s, "A");
    assert_eq!((num(&a["x"]), num(&a["y"])), (350.0, 215.0));
    // The bar is screen-fixed: panning and zooming leave it alone.
    uwc.ok("pan 500 500");
    uwc.ok("zoom 0.5");
    let bar = &uwc.state()["monitors"][0]["layers"][0];
    assert_eq!((num(&bar["x"]), num(&bar["y"]), num(&bar["width"])), (0.0, 0.0, 1000.0));
}

#[test]
fn an_exclusive_launcher_takes_the_keyboard_and_gives_it_back() {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity as K};
    let mut uwc = Uwc::start("launcher", None);
    let mut c = uwc.connect();
    let _w = c.window("A", 300, 200);
    uwc.wait("A", |s| win(s, "A")["focused"] == true);

    let l = c.layer("launcher", zwlr_layer_shell_v1::Layer::Overlay, Anchor::empty(), (400, 300), 0, K::Exclusive);
    let s = uwc.wait("launcher has the keyboard", |s| {
        s["monitors"][0]["layers"].as_array().unwrap().iter().any(|l| l["keyboard"] == true)
    });
    assert_eq!(s["keyboard_focus"]["layer"], "launcher");
    let la = &s["monitors"][0]["layers"][0];
    // Centred when not anchored.
    assert_eq!((num(&la["x"]), num(&la["y"])), (300.0, 150.0));
    assert!(uwc.cmd("focus 1").get("ok").is_some());
    let s = uwc.state();
    assert_eq!(
        s["monitors"][0]["layers"][0]["keyboard"], true,
        "window focus does not take it from an exclusive layer"
    );
    assert_eq!(s["keyboard_focus"]["layer"], "launcher");

    l.layer.destroy();
    l.surface.destroy();
    c.sync();
    let s = uwc.wait("launcher gone", |s| s["monitors"][0]["layers"].as_array().unwrap().is_empty());
    assert_eq!(win(&s, "A")["focused"], true);
    assert_eq!(s["keyboard_focus"]["window"], win(&s, "A")["id"], "the window gets the seat's keyboard back");
}

#[test]
fn popup_grabs_are_taken_and_end_cleanly() {
    let mut uwc = Uwc::start("grab", None);
    let mut c = uwc.connect();
    let w = c.window("A", 300, 200);
    uwc.wait("A", |s| !s["windows"].as_array().unwrap().is_empty());
    let seat = c.bind_seat();

    // A grabbed popup (a menu): the grab is taken without a protocol error.
    let popup = c.popup(&w, &seat, true);
    assert!(!c.app.popup_done);
    // The window can still be driven over IPC while the grab is held.
    assert_eq!(uwc.state()["windows"].as_array().unwrap().len(), 1);

    // The client dismissing its own popup ends the grab (popup_done, no error).
    popup.destroy();
    w.surface.commit();
    c.sync();
    uwc.ok("close 1");
    c.sync();
    assert_eq!(c.app.closed.len(), 1, "client is asked to close");
    w.toplevel.destroy();
    w.xdg.destroy();
    w.surface.destroy();
    c.sync();
    let s = uwc.wait("the window gone", |s| s["windows"].as_array().unwrap().is_empty());
    assert_eq!(s["monitors"][0]["animating"], false);
}

#[test]
fn a_bar_goes_on_the_monitor_it_asks_for() {
    let mut uwc = Uwc::start_screens("mon-bar", "1000x600,800x600");
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let outputs: Vec<u32> =
        c.globals.contents().clone_list().iter().filter(|g| g.interface == "wl_output").map(|g| g.name).collect();
    // The pointer is on the first; the bar wants the second (outputs are announced in order).
    let second: wl_output::WlOutput = c.globals.registry().bind(outputs[1], 4, &qh, ());
    let surface = c.app.compositor.create_surface(&qh, ());
    let l = c.app.layer_shell.get_layer_surface(
        &surface,
        Some(&second),
        zwlr_layer_shell_v1::Layer::Top,
        "bar".into(),
        &qh,
        (),
    );
    use zwlr_layer_surface_v1::Anchor;
    l.set_size(0, 24);
    l.set_anchor(Anchor::Top | Anchor::Left | Anchor::Right);
    l.set_exclusive_zone(24);
    surface.commit();
    c.sync();
    assert_eq!(c.app.layer_size, Some((800, 24)));
    let buf = c.buffer("bar", 800, 24);
    surface.attach(Some(&buf), 0, 0);
    surface.commit();
    c.sync();
    let s = uwc.wait("the bar", |s| num(&s["monitors"][1]["work_area"]["y"]) == 24.0);
    assert_eq!(num(&s["monitors"][0]["work_area"]["y"]), 0.0);
}
