//! Colors: what programs can say about their pictures (wp-color-management-v1), and monitors in HDR mode.

use super::*;
use wayland_client::WEnum;
use wayland_protocols::wp::color_management::v1::client::{
    wp_color_management_output_v1 as on_output, wp_color_management_surface_feedback_v1 as feedback,
    wp_color_management_surface_v1 as on_surface,
    wp_color_manager_v1::{self as manager, Primaries, RenderIntent, TransferFunction},
    wp_image_description_creator_icc_v1 as icc, wp_image_description_creator_params_v1 as params,
    wp_image_description_info_v1 as info, wp_image_description_v1 as image,
};

macro_rules! note {
    ($t:ty, |$e:ident| $note:expr) => {
        impl Dispatch<$t, ()> for App {
            fn event(app: &mut Self, _: &$t, $e: <$t as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
                let note: Option<String> = $note;
                app.colors.extend(note);
            }
        }
    };
}

fn n<T: Into<u32>>(v: WEnum<T>) -> u32 {
    v.into()
}

note!(manager::WpColorManagerV1, |e| match e {
    manager::Event::SupportedIntent { render_intent } => Some(format!("intent {}", n(render_intent))),
    manager::Event::SupportedFeature { feature } => Some(format!("feature {}", n(feature))),
    manager::Event::SupportedTfNamed { tf } => Some(format!("tf {}", n(tf))),
    manager::Event::SupportedPrimariesNamed { primaries } => Some(format!("primaries {}", n(primaries))),
    _ => Some("done".into()),
});
note!(image::WpImageDescriptionV1, |e| match e {
    image::Event::Ready { identity } => Some(format!("ready {identity}")),
    image::Event::Ready2 { identity_hi, identity_lo } => Some(format!("ready {identity_hi} {identity_lo}")),
    image::Event::Failed { cause, .. } => Some(format!("failed {}", n(cause))),
    _ => None,
});
note!(info::WpImageDescriptionInfoV1, |e| match e {
    info::Event::PrimariesNamed { primaries } => Some(format!("primaries {}", n(primaries))),
    info::Event::TfNamed { tf } => Some(format!("tf {}", n(tf))),
    info::Event::Luminances { min_lum, max_lum, reference_lum } =>
        Some(format!("light {min_lum} {max_lum} {reference_lum}")),
    info::Event::TargetLuminance { min_lum, max_lum } => Some(format!("target {min_lum} {max_lum}")),
    info::Event::Done => Some("done".into()),
    _ => None,
});
note!(feedback::WpColorManagementSurfaceFeedbackV1, |e| match e {
    feedback::Event::PreferredChanged { identity } => Some(format!("prefers {identity}")),
    feedback::Event::PreferredChanged2 { identity_hi, identity_lo } =>
        Some(format!("prefers {identity_hi} {identity_lo}")),
    _ => None,
});
note!(on_output::WpColorManagementOutputV1, |_e| Some("output changed".into()));
note!(on_surface::WpColorManagementSurfaceV1, |_e| None);
note!(params::WpImageDescriptionCreatorParamsV1, |_e| None);
note!(icc::WpImageDescriptionCreatorIccV1, |_e| None);

type Qh = QueueHandle<App>;

fn manager(c: &Client, version: u32) -> manager::WpColorManagerV1 {
    c.globals.bind(&c.queue.handle(), version..=version, ()).unwrap()
}

/// All there is to know about a description.
fn about(c: &mut Client, description: &image::WpImageDescriptionV1) -> Vec<String> {
    description.get_information(&c.queue.handle(), ());
    while c.app.colors.last().is_none_or(|last| last != "done") {
        c.queue.blocking_dispatch(&mut c.app).unwrap();
    }
    std::mem::take(&mut c.app.colors)
}

/// What was said since the last time.
fn said(c: &mut Client) -> Vec<String> {
    c.sync();
    std::mem::take(&mut c.app.colors)
}

const SDR: [&str; 5] = ["primaries 1", "tf 2", "light 2000 80 80", "target 2000 80", "done"];

#[test]
fn programs_say_what_their_colors_are() {
    let mut uwc = Uwc::start("color", None);
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let m = manager(&c, 3);
    let offer = said(&mut c);
    let has = |what: &str| offer.iter().any(|o| o == what);
    assert_eq!(offer.last().unwrap(), "done");
    assert!(has("intent 0") && has("tf 11") && has("primaries 6") && has("feature 1"), "{offer:?}");
    assert!(!has("feature 0"), "no ICC profiles");
    assert!(!has("tf 9") && has("tf 14"), "sRGB's curve has a new name in version 2");
    manager(&c, 1);
    let old = said(&mut c);
    assert!(old.iter().any(|o| o == "tf 9") && !old.iter().any(|o| o == "tf 14" || o == "feature 8"), "{old:?}");

    // What the window's monitor shows is what an ordinary one does; the same thing has the same number.
    let w = c.window("film", 300, 200);
    let f = m.get_surface_feedback(&w.surface, &qh, ());
    let preferred = f.get_preferred(&qh, ());
    let number = said(&mut c);
    assert_eq!(number, ["ready 0 1"]);
    assert_eq!(about(&mut c, &preferred), SDR);
    f.get_preferred_parametric(&qh, ());
    let output: wl_output::WlOutput = c.globals.bind(&qh, 4..=4, ()).unwrap();
    m.get_output(&output, &qh, ()).get_image_description(&qh, ());
    assert_eq!(said(&mut c), [&number[..], &number].concat());

    // HDR10, with what it was made on.
    let creator = m.create_parametric_creator(&qh, ());
    creator.set_tf_named(TransferFunction::St2084Pq);
    creator.set_primaries_named(Primaries::Bt2020);
    creator.set_mastering_display_primaries(680000, 320000, 265000, 690000, 150000, 60000, 312700, 329000);
    creator.set_mastering_luminance(50, 1000);
    creator.set_max_cll(1000);
    creator.set_max_fall(400);
    let hdr = creator.create(&qh, ());
    assert_eq!(said(&mut c), ["ready 0 2"]);
    let of = m.get_surface(&w.surface, &qh, ());
    of.set_image_description(&hdr, RenderIntent::Perceptual);
    hdr.destroy();
    w.surface.commit();
    m.create_windows_scrgb(&qh, ());
    m.create_windows_bt2100(&qh, ());
    assert_eq!(said(&mut c).len(), 2);
    of.unset_image_description();
    of.destroy();
    w.surface.commit();
    m.get_surface(&w.surface, &qh, ());
    // Colors no monitor can make are not taken, but that is no reason to throw it out.
    let creator = m.create_parametric_creator(&qh, ());
    creator.set_tf_power(22000);
    creator.set_primaries(300000, 300000, 300000, 300000, 300000, 300000, 312700, 329000);
    creator.create(&qh, ());
    assert_eq!(said(&mut c), ["failed 1"]);
    assert_eq!(win(&uwc.state(), "film")["title"], "film", "still there");
}

#[test]
fn nonsense_about_colors_is_refused() {
    let uwc = Uwc::start("color-errors", None);
    let creating = |set: fn(&params::WpImageDescriptionCreatorParamsV1)| {
        move |m: &manager::WpColorManagerV1, _: &wl_surface::WlSurface, qh: &Qh| {
            let p = m.create_parametric_creator(qh, ());
            p.set_tf_named(TransferFunction::Gamma22);
            p.set_primaries_named(Primaries::Srgb);
            set(&p);
            p.create(qh, ());
        }
    };
    type Wrong = Box<dyn Fn(&manager::WpColorManagerV1, &wl_surface::WlSurface, &Qh)>;
    let wrong: [(&str, u32, Wrong); 14] = [
        ("params", 1, Box::new(creating(|p| p.set_tf_named(TransferFunction::Gamma22)))),
        ("params", 1, Box::new(creating(|p| p.set_primaries_named(Primaries::Srgb)))),
        ("params", 3, Box::new(creating(|p| p.set_tf_named(TransferFunction::Log100)))),
        ("params", 3, Box::new(creating(|p| p.set_tf_power(9999)))),
        ("params", 4, Box::new(creating(|p| p.set_primaries_named(Primaries::Cie1931Xyz)))),
        ("params", 5, Box::new(creating(|p| p.set_luminances(10000, 1, 80)))),
        ("params", 5, Box::new(creating(|p| p.set_mastering_luminance(10000, 1)))),
        (
            "params",
            5,
            Box::new(creating(|p| {
                p.set_max_cll(100);
                p.set_max_fall(101);
            })),
        ),
        (
            "params",
            0,
            Box::new(|m, _, qh| {
                m.create_parametric_creator(qh, ()).create(qh, ());
            }),
        ),
        (
            "color_manager",
            0,
            Box::new(|m, _, qh| {
                m.create_icc_creator(qh, ());
            }),
        ),
        (
            "color_manager",
            1,
            Box::new(|m, s, qh| {
                m.get_surface(s, qh, ());
                m.get_surface(s, qh, ());
            }),
        ),
        (
            "surface",
            0,
            Box::new(|m, s, qh| {
                let of = m.get_surface(s, qh, ());
                of.set_image_description(&m.create_windows_scrgb(qh, ()), RenderIntent::Absolute);
            }),
        ),
        (
            "surface",
            2,
            Box::new(|m, s, qh| {
                let (of, scrgb) = (m.get_surface(s, qh, ()), m.create_windows_scrgb(qh, ()));
                s.destroy();
                of.set_image_description(&scrgb, RenderIntent::Perceptual);
            }),
        ),
        (
            "image_description",
            1,
            Box::new(|m, _, qh| {
                m.create_windows_scrgb(qh, ()).get_information(qh, ());
            }),
        ),
    ];
    for (i, (on, code, wrong)) in wrong.iter().enumerate() {
        let mut c = uwc.connect();
        let qh = c.queue.handle();
        let m = manager(&c, 3);
        let surface = c.app.compositor.create_surface(&qh, ());
        wrong(&m, &surface, &qh);
        use wayland_client::{backend::WaylandError, DispatchError};
        match c.queue.roundtrip(&mut c.app) {
            Err(DispatchError::Backend(WaylandError::Protocol(e))) => {
                // (Of an object the client is done with it does not know the kind.)
                assert!(e.code == *code && (*on == "params" || e.object_interface.contains(on)), "{i}: {e}");
            }
            other => panic!("{i} is not refused: {other:?}"),
        }
    }
}

#[test]
fn a_monitor_in_hdr_mode() {
    let mut uwc = Uwc::start_full(
        "hdr",
        Some("monitor \"HEADLESS-1\" { hdr-white 250 }"),
        &std::env::temp_dir().join(format!("uwc-test-{}-hdr/state", std::process::id())),
        "1000x600,800x600",
    );
    let mut c = uwc.connect();
    let qh = c.queue.handle();
    let m = manager(&c, 3);
    let w = c.window("film", 300, 200);
    let f = m.get_surface_feedback(&w.surface, &qh, ());
    let output: wl_output::WlOutput = c.globals.bind(&qh, 4..=4, ()).unwrap();
    let screen = m.get_output(&output, &qh, ());
    said(&mut c);

    assert!(uwc.state()["monitors"][0]["hdr"].is_null());
    uwc.ok("hdr HEADLESS-1 on");
    let hdr = |uwc: &mut Uwc, want: Value| uwc.wait("the mode", |s| s["monitors"][0]["hdr"] == want);
    hdr(&mut uwc, serde_json::json!({"white": 250.0, "peak": 812.0}));
    // The window and the monitor both have another description now.
    let mut news = said(&mut c);
    news.sort();
    assert_eq!(news.len(), 2, "{news:?}");
    assert_eq!(news[0], "output changed");
    let number = news[1].strip_prefix("prefers ").unwrap().to_string();
    let description = f.get_preferred(&qh, ());
    screen.get_image_description(&qh, ());
    assert_eq!(said(&mut c), [format!("ready {number}"), format!("ready {number}")]);
    assert_eq!(about(&mut c, &description), ["primaries 6", "tf 11", "light 50 10000 250", "target 50 812", "done"]);

    // On the other monitor it is as before.
    let id = win(&uwc.state(), "film")["id"].clone();
    Pointer::new(&uwc).by(&mut uwc, 800.0, 0.0);
    uwc.ok(&format!("pin {id}"));
    let there = f.get_preferred(&qh, ());
    said(&mut c);
    assert_eq!(about(&mut c, &there), SDR);

    // That one does not say it can, unless you do.
    assert!(uwc.cmd("hdr HEADLESS-2 on")["error"].as_str().unwrap().contains("hdr-peak"));
    assert!(uwc.cmd("hdr HEADLESS-9 on")["error"].is_string());
    uwc.ok("hdr HEADLESS-1 off");
    hdr(&mut uwc, Value::Null);
    let config = "monitor \"HEADLESS-1\" { hdr true }\nmonitor \"HEADLESS-2\" { hdr; hdr-peak 600 }";
    std::fs::write(uwc.dir.join("config.kdl"), config).unwrap();
    uwc.ok("reload");
    hdr(&mut uwc, serde_json::json!({"white": 203.0, "peak": 812.0}));
    uwc.wait("its peak", |s| s["monitors"][1]["hdr"]["peak"] == 600.0);
    let cur = uwc.state()["monitors"].as_array().unwrap().iter().position(|m| m["focused"] == true).unwrap();
    uwc.ok("action toggle-hdr");
    uwc.wait("a key turns it off", |s| s["monitors"][cur]["hdr"].is_null());
    uwc.ok("action toggle-hdr");
    uwc.wait("and on", |s| s["monitors"][cur]["hdr"].is_object());
}
