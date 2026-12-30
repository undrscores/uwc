use super::*;

#[test]
fn a_nul_in_a_key_is_an_unknown_key() {
    let e = Config::parse("binds { \"Mod+\0Return\" { none; } }", None).unwrap_err();
    assert!(format!("{e:#}").contains("unknown key"), "{e:#}");
}

#[test]
fn builtin_default_is_valid() {
    let c = Config::default();
    assert!(c.keys.len() > 20, "default binds missing");
    assert!(c.mouse.iter().any(|m| m.action == Action::DragMove));
}

#[test]
fn gesture_defaults_match_uwm() {
    let c = Config::default();
    // A 3-finger swipe pans, a 4-finger swipe focuses the neighbour that way, a 2-finger pinch zooms.
    assert_eq!(c.swipe_plan(3), Some(Gesture::Pan));
    assert_eq!(
        c.swipe_plan(4),
        Some(Gesture::Dir {
            // the canvas follows the fingers: a swipe left focuses what was to the right
            dirs: vec![
                (Dir::Left, Action::FocusDirection(Dir::Right)),
                (Dir::Right, Action::FocusDirection(Dir::Left)),
                (Dir::Up, Action::FocusDirection(Dir::Down)),
                (Dir::Down, Action::FocusDirection(Dir::Up)),
            ],
            dx: 0.0,
            dy: 0.0,
        })
    );
    assert_eq!(c.pinch_plan(2), Some(Gesture::Zoom { last: 1.0 }));
    // libinput reports a 3/4-finger swipe as a pinch on some trackpads (the Magic Trackpad):
    // with no `pinch N` entry the pinch falls back to the swipe plan.
    assert_eq!(c.pinch_plan(3), Some(Gesture::Pan));
    assert!(matches!(c.pinch_plan(4), Some(Gesture::Dir { .. })));
    // Unbound finger counts go to the client.
    assert_eq!(c.swipe_plan(2), None);
    assert_eq!(c.pinch_plan(5), None);
}

#[test]
fn gestures_section_parses_and_replaces() {
    let c = Config::parse(
        "gestures {\n  swipe 3 { client; }\n  swipe 4 left { toggle-overview; }\n  swipe 4 up { focus-direction; }\n  pinch 2 { client; }\n  pinch 3 { zoom; }\n}",
        None,
    )
    .unwrap();
    // `swipe 3 { client; }` replaced the default pan; `pinch 3 { zoom; }` now wins over the fallback.
    assert_eq!(c.swipe_plan(3), None);
    assert_eq!(c.pinch_plan(3), Some(Gesture::Zoom { last: 1.0 }));
    // A directional entry replaces only that direction; `focus-direction` with no argument
    // takes the entry's direction.
    assert_eq!(
        c.swipe_plan(4),
        Some(Gesture::Dir {
            dirs: vec![
                (Dir::Right, Action::FocusDirection(Dir::Left)),
                (Dir::Down, Action::FocusDirection(Dir::Up)),
                (Dir::Left, Action::ToggleOverview),
                (Dir::Up, Action::FocusDirection(Dir::Up)),
            ],
            dx: 0.0,
            dy: 0.0,
        })
    );
    assert_eq!(c.pinch_plan(2), None, "pinch 2 client forwards two-finger pinches to the app");
    // A direction-less entry replaces every entry for that kind and finger count.
    let c = Config::parse("gestures { swipe 4 { client; } }", None).unwrap();
    assert_eq!(c.swipe_plan(4), None, "swipe 4 client turns off all four 4-finger directions");
    // Bad entries are errors, not panics.
    assert!(Config::parse("gestures { swipe { pan; } }", None).is_err());
    assert!(Config::parse("gestures { swipe 0 { pan; } }", None).is_err());
    assert!(Config::parse("gestures { swipe 3 sideways { pan; } }", None).is_err());
    assert!(Config::parse("gestures { pinch 3 left { zoom; } }", None).is_err());
    assert!(Config::parse("gestures { swipe 3 { zoom; } }", None).is_err());
    assert!(Config::parse("gestures { pinch 2 { pan; } }", None).is_err());
    assert!(Config::parse("gestures { tap 3 { pan; } }", None).is_err());
    // Extra arguments or handlers are errors, not silently ignored.
    assert!(Config::parse("gestures { swipe 3 left extra { pan; } }", None).is_err());
    assert!(Config::parse("gestures { swipe 3 { pan; zoom; } }", None).is_err());
    assert!(Config::parse("gestures { swipe 3 { pan { deep; } } }", None).is_err());
}

#[test]
fn swipe_direction_needs_the_threshold() {
    assert_eq!(swipe_direction(-100.0, 10.0, 60.0), Some(Dir::Left));
    assert_eq!(swipe_direction(100.0, -10.0, 60.0), Some(Dir::Right));
    assert_eq!(swipe_direction(5.0, -80.0, 60.0), Some(Dir::Up));
    assert_eq!(swipe_direction(5.0, 80.0, 60.0), Some(Dir::Down));
    assert_eq!(swipe_direction(-59.9, 0.0, 60.0), None, "not far enough: the swipe bounces back");
    assert_eq!(swipe_direction(0.0, 0.0, 60.0), None);
    // Diagonal: the dominant axis wins.
    assert_eq!(swipe_direction(-70.0, 69.0, 60.0), Some(Dir::Left));
    assert_eq!(swipe_direction(10.0, 100.0, 60.0), Some(Dir::Down));
}

#[test]
fn options_and_vars() {
    let c = Config::parse(
        "vars { accent \"#ff8800\" }\noptions { focus-color \"$accent\"\n sloppy-focus false\n border-width 3 }",
        Some(Path::new("/nonexistent/x.kdl")),
    )
    .unwrap();
    assert_eq!(c.deco.border_width, 3);
    assert!(!c.sloppy_focus);
    assert!((c.deco.focus_color[0] - 1.0).abs() < 1e-6 && (c.deco.focus_color[1] - 0.533).abs() < 1e-3);
}

/// Garbage must be an error, never a panic or a stack overflow: configs come from files a user pastes
/// from the internet, and `rule { }` lines arrive over the control socket.
#[test]
fn random_text_never_crashes_the_parsers() {
    let tokens = [
        "options",
        "binds",
        "rule",
        "match",
        "open",
        "tag",
        "hot-zones",
        "zone",
        "hooks",
        "input",
        "keyboard",
        "gestures",
        "swipe",
        "pinch",
        "left",
        "pan",
        "client",
        "monitor",
        "include",
        "vars",
        "{",
        "}",
        "{",
        "}",
        ";",
        "\n",
        " ",
        "\"",
        "\"x\"",
        "\\",
        "//",
        "/*",
        "*/",
        "1",
        "-1",
        "1e999",
        "nan",
        "0x10",
        "#ff0000",
        "\"#zzzz\"",
        "Mod+Q",
        "Mod+",
        "spawn",
        "zoom",
        "app-id=",
        "title=\"*\"",
        "corner-radius",
        "border-width",
        "99999999999",
        "\u{0}",
        "\u{1F600}",
        "$accent",
        "=",
        "r#\"raw\"#",
    ];
    let mut x: u64 = 0x2545F4914F6CDD1D;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for _ in 0..3000 {
        let n = (next() % 40) as usize;
        let text: String = (0..n).map(|_| tokens[(next() % tokens.len() as u64) as usize]).collect();
        if let Ok(nodes) = kdl::parse(&text) {
            for n in &nodes {
                let _ = crate::rules::Rule::parse(n, &HashMap::new());
            }
        }
        let _ = Config::parse(&text, Some(Path::new("/x/c.kdl")));
    }
    // Deep nesting is refused, not recursed into until the stack is gone.
    for depth in [100, 10_000, 200_000] {
        let deep = format!("{}{}", "a {".repeat(depth), "}".repeat(depth));
        let _ = kdl::parse(&deep);
    }
}

#[test]
fn the_example_configs_are_valid() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/configs");
    let all: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
    assert!(all.len() >= 3);
    for p in all {
        let text = std::fs::read_to_string(&p).unwrap();
        Config::parse(&text, Some(&p)).unwrap_or_else(|e| panic!("{}: {e:#}", p.display()));
    }
}

#[test]
fn the_shipped_themes_are_valid_configs() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("themes");
    let mut n = 0;
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        let text = std::fs::read_to_string(&p).unwrap();
        let c = Config::parse(&text, Some(&p)).unwrap_or_else(|e| panic!("{}: {e:#}", p.display()));
        assert!(c.deco.focus_gradient.is_some(), "{} sets a focus gradient", p.display());
        n += 1;
    }
    assert!(n >= 4, "themes are shipped");
    // And they work through `include`, under the user's own options.
    let tmp = std::env::temp_dir().join(format!("uwc-theme-test-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let inc = format!("include \"{}/nord.kdl\"\noptions {{ corner-radius 3 }}", dir.display());
    let c = Config::parse(&inc, Some(&tmp.join("c.kdl"))).unwrap();
    assert_eq!(c.deco.corner_radius, 3.0);
    assert!(c.deco.focus_gradient.is_some());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn tags_can_have_their_own_look() {
    let p = Some(Path::new("/x/c.kdl"));
    let c = Config::parse(
        "options { root-color \"#112233\" }\ntag 2 { root-color \"#445566\"\n background-shader \"w.glsl\" }",
        p,
    )
    .unwrap();
    assert_eq!(c.tag_looks[1].background_shader.as_deref(), Some("w.glsl"));
    assert!((c.tag_looks[1].root_color.unwrap()[0] - 0x44 as f32 / 255.0).abs() < 1e-3);
    assert_eq!(c.tag_looks[0], TagLook::default(), "other tags use the global options");
    assert!(c.files.iter().any(|f| f.ends_with("w.glsl")), "its shader is watched for changes");
    for bad in ["tag 0 { }", "tag 10 { }", "tag { }", "tag 1 { sparkle \"x\" }", "tag 1 { root-color \"red\" }"] {
        assert!(Config::parse(bad, p).is_err(), "{bad}");
    }
}

#[test]
fn uwm_grid_is_accepted_and_ignored() {
    let p = Some(Path::new("/x/c.kdl"));
    // In the options block and at the top level, with uwm's arguments: a theme that sets it
    // loads as a whole instead of being rejected.
    let c = Config::parse("options { grid 32 \"#1a1b26\"; border-width 2 }", p).unwrap();
    assert_eq!(c.deco.border_width, 2);
    let c = Config::parse("grid 32 \"#1a1b26\"\noptions { corner-radius 3 }", p).unwrap();
    assert_eq!(c.deco.corner_radius, 3.0);
    // A made-up option is still rejected.
    assert!(Config::parse("options { sparkle 1 }", p).is_err());
}

#[test]
fn binds_go_over_the_default_ones_when_asked() {
    let p = Some(Path::new("/x/c.kdl"));
    let plain = Config::default();
    // One replaced (its modifiers in another order), two taken away, one new.
    let c = Config::parse(
        "binds defaults=true { Shift+Mod+Q { spawn \"bye\"; }\n Mod+G { none; }\n Mod+Shift+WheelUp { none; }\n \
         Mod+F12 { quit; } }",
        p,
    )
    .unwrap();
    assert_eq!((c.keys.len(), c.wheel.len()), (plain.keys.len(), plain.wheel.len() - 1));
    assert_eq!(c.bind_lines.len(), plain.bind_lines.len() - 1);
    let does = |keys: &str| -> Vec<&str> {
        c.bind_lines.iter().filter(|l| l.keys == keys).map(|l| l.action.as_str()).collect()
    };
    assert_eq!(does("Shift+Super+Q"), ["spawn bye"]);
    assert_eq!((does("Super+Shift+Q").len(), does("Super+G").len()), (0, 0));
    assert_eq!((does("Super+F12"), does("Super+Shift+G")), (vec!["quit"], vec!["toggle-float"]));
    for bad in ["binds default=true { }", "binds defaults=1 { }"] {
        assert!(Config::parse(bad, p).is_err(), "{bad}");
    }
}

#[test]
fn user_binds_replace_defaults() {
    let c = Config::parse("binds { Mod+T { spawn \"foot\"; } }", Some(Path::new("/x/c.kdl"))).unwrap();
    assert_eq!(c.keys.len(), 1);
    assert_eq!(c.keys[0].action, Action::Spawn(vec!["foot".into()]));
}

#[test]
fn every_action_is_in_the_list() {
    // The list is what `parse_action` matches on, word for word.
    let source = include_str!("actions.rs");
    let from = source.find("fn parse_action(").unwrap();
    let body = &source[from..from + source[from..].find("\n}\n").unwrap()];
    let arms = body.lines().filter(|l| l.starts_with("        \"") && l.contains("=>"));
    let known: Vec<&str> = arms.flat_map(|l| l.split("=>").next().unwrap().split('"').skip(1).step_by(2)).collect();
    assert_eq!(known, ACTIONS);
    let e = Config::parse("binds { Mod+T { focus-dirction \"left\"; } }", None).unwrap_err();
    assert!(format!("{e:#}").contains("did you mean `focus-direction`?"), "{e:#}");
    let e = Config::parse("options { boarder-width 2 }", None).unwrap_err();
    assert!(format!("{e:#}").contains("did you mean `border-width`?"), "{e:#}");
}

#[test]
fn rejects_bad_input() {
    let p = Some(Path::new("/x/c.kdl"));
    for bad in [
        "options { nonsense 1 }",
        "options { border-width 9999 }",
        "options { root-color \"red\" }",
        "options { focus-color \"$nope\" }",
        "binds { Mod+T { frobnicate; } }",
        "binds { Hyper+T { quit; } }",
        "binds { Mod+NoSuchKey { quit; } }",
        "binds { Mod+T repeat=3 { quit; } }",
        "binds { Mod+T when=true { quit; } }",
        "binds { Mod+T on-release=true repeat=true { quit; } }",
        "binds { Mod+T allow-when-locked=true { quit; } }",
        "binds { Mod+MouseLeft repeat=true { drag-move; } }",
        "binds { Mod+T { enter-mode \"nope\"; } }",
        "mode \"m\" { MouseLeft { drag-move; } }",
        "mode { A { quit; } }",
        "binds { Mod+1 { view-tag 10; } }",
        "tag 2 { layout \"heap\" }",
        "wat { }",
        "options {",
    ] {
        assert!(Config::parse(bad, p).is_err(), "should reject: {bad}");
    }
}

#[test]
fn input_and_monitor_sections() {
    let c = Config::parse(
        "input {\n keyboard { xkb-layout \"de\"; xkb-options \"ctrl:nocaps\"; repeat-rate 40 }\n touchpad { tap; natural-scroll false; scroll-method \"edge\"; accel-speed 0.5 }\n mouse { accel-profile \"flat\" }\n device \"*Track*\" { accel-speed 0.1; scroll-factor 0.5 }\n device \"Apple Trackpad\" { tap false }\n device \"Wacom*\" { output \"eDP-1\"; left-handed }\n}\nmonitor \"eDP-1\" { mode 1920 1080 60; scale 1.5; transform \"90\"; position -1920 40 }",
        Some(Path::new("/x/c.kdl")),
    )
    .unwrap();
    assert_eq!(c.keyboard.layout, "de");
    assert_eq!(c.keyboard.repeat_rate, 40);
    let p = &c.pointers;
    assert_eq!(p.touchpad.tap, Some(true));
    assert_eq!(p.touchpad.natural_scroll, Some(false));
    assert_eq!(p.touchpad.scroll_method, Some(ScrollMethod::Edge));
    assert_eq!(p.mouse.accel_profile, Some(AccelProfile::Flat));
    // A device takes what its kind says, and what is said for its name over that.
    let of = |name, touchpad| {
        let d = p.of(name, touchpad);
        (d.tap, d.accel_speed, d.scroll_factor, d.accel_profile)
    };
    assert_eq!(of("Synaptics", true), (Some(true), Some(0.5), None, None));
    assert_eq!(of("Apple Trackpad", true), (Some(false), Some(0.1), Some(0.5), None));
    assert_eq!(of("Trackball", false), (None, Some(0.1), Some(0.5), Some(AccelProfile::Flat)));
    assert_eq!((p.output_of("Wacom One Pen"), p.output_of("Synaptics")), (Some("eDP-1"), None));
    assert_eq!(p.of("Wacom One Pen", false).left_handed, Some(true));
    let m = &c.monitors.list[0];
    assert_eq!((m.name.as_str(), m.mode, m.scale), ("eDP-1", Some((1920, 1080, Some(60.0))), Some(1.5)));
    assert_eq!(m.transform, Some(smithay::utils::Transform::_90));
    assert_eq!(m.position, Some((-1920, 40)));
}

#[test]
fn bad_input_sections_are_rejected() {
    let p = Some(Path::new("/x/c.kdl"));
    for bad in [
        "input { keyboard { xkb-layout \"no-such-layout\" } }",
        "input { touchpad { tap 3 } }",
        "input { touchpad { accel-speed 2 } }",
        "input { device { tap } }",
        "input { device \"a\" { scroll-factor 0 } }",
        "input { device \"a\" { output } }",
        "input { mouse { output \"a\" } }",
        "input { touchpad { scroll-method \"sideways\" } }",
        "input { joystick { } }",
        "monitor { scale 2 }",
        "monitor \"X\" { scale 0 }",
        "monitor \"X\" { mode 1920 }",
        "binds { Ctrl+Alt+F1 { switch-vt 0; } }",
    ] {
        assert!(Config::parse(bad, p).is_err(), "should reject: {bad}");
    }
}

#[test]
fn decoration_options() {
    let c = Config::parse(
        "vars { a \"#ff0000\"; b \"#0000ff\" }\noptions { corner-radius 12; shadow-size 30; focus-gradient \"$a\" \"$b\" angle=45; inactive-opacity 0.9; inactive-dim 0.2; focus-shadow-size -5 }",
        Some(Path::new("/x/c.kdl")),
    )
    .unwrap();
    assert_eq!(
        (c.deco.corner_radius, c.deco.shadow_size, c.deco.inactive_opacity, c.deco.inactive_dim),
        (12.0, 30.0, 0.9, 0.2)
    );
    let g = c.deco.focus_gradient.as_ref().unwrap();
    assert_eq!((g.colors.len(), g.angle), (2, 45.0));
    assert_eq!(c.deco.focus_shadow_size, None, "any negative size means 'same as shadow-size'");
    // An empty gradient turns it off.
    let c2 = Config::parse("options { focus-gradient }", Some(Path::new("/x/c.kdl"))).unwrap();
    assert!(c2.deco.focus_gradient.is_none());
    for bad in [
        "options { focus-gradient \"#fff\" }",
        "options { focus-gradient \"#fff\" \"#000\" spin=1 }",
        "options { opacity 1.5 }",
        "options { corner-radius -1 }",
    ] {
        assert!(Config::parse(bad, Some(Path::new("/x/c.kdl"))).is_err(), "should reject: {bad}");
    }
}

#[test]
fn set_line_validates_and_uses_vars() {
    let c = Config::parse("vars { accent \"#00ff00\" }", Some(Path::new("/x/c.kdl"))).unwrap();
    let c2 = c.set_line("focus-color \"$accent\"").unwrap();
    assert_eq!(c2.deco.focus_color, [0.0, 1.0, 0.0, 1.0]);
    let c3 = c.set_line("border-gradient \"#ff0000\" \"#0000ff\" angle=10").unwrap();
    assert_eq!(c3.deco.border_gradient.unwrap().angle, 10.0);
    assert!(c.set_line("mod-key \"Alt\"").is_err());
    assert!(c.set_line("opacity 7").is_err());
    assert!(c.set_line("nonsense 1").is_err());
    assert!(c.set_line("a 1; b 2").is_err());
}

#[test]
fn mod_key_option_changes_mod() {
    let c =
        Config::parse("options { mod-key \"Alt\" }\nbinds { Mod+T { quit; } }", Some(Path::new("/x/c.kdl"))).unwrap();
    assert!(c.keys[0].mods.alt && !c.keys[0].mods.logo);
}

#[test]
fn the_examples_in_the_default_config_work() {
    // The sections in comments, taken out of them: from `// name ... {` to `// }`.
    let sections = ["monitor", "input", "rule", "zone", "hot-zones", "tag", "hooks", "startup", "environment"];
    let mut lines = DEFAULT_CONFIG.lines();
    let mut found = Vec::new();
    while let Some(line) = lines.next() {
        let Some(mut line) = line.strip_prefix("// ") else { continue };
        let word = line.split([' ', '{']).next().unwrap();
        if !sections.contains(&word) || !line.contains('{') {
            continue;
        }
        let mut text = String::new();
        let whole = line.ends_with('}');
        loop {
            text += line;
            text.push('\n');
            if whole || line == "}" {
                break;
            }
            line = lines.next().and_then(|l| l.strip_prefix("// ")).expect("the example goes on");
        }
        Config::parse(&text, Some(Path::new("/x/c.kdl"))).unwrap_or_else(|e| panic!("{e:#}\n{text}"));
        found.push(word);
    }
    for s in sections {
        assert!(found.contains(&s), "no example of `{s}`");
    }
}

#[test]
fn your_config_goes_over_that_of_the_system() {
    let dir = std::env::temp_dir().join(format!("uwc-test-{}-layers", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (yours, system) = (dir.join("yours.kdl"), dir.join("system.kdl"));
    let default = Config::default().keys.len();
    let keys = |under: &str, over: &str| {
        std::fs::write(&system, under).unwrap();
        let (c, wrong) = Config::parse_over(over, Some(&yours), Some(&system));
        assert!(wrong.is_empty(), "{wrong:?}");
        assert_eq!(c.files, [yours.clone(), system.clone()]);
        c.keys.len()
    };
    let (more, all) = ("binds defaults=true { Mod+F9 { zoom 2; } }", "binds { Mod+F9 { zoom 2; } }");
    assert_eq!(keys("", ""), default);
    assert_eq!(keys(more, ""), default + 1);
    assert_eq!(keys(all, ""), 1);
    // Yours in place of all, or on top of what the system has.
    let (mine, too) = ("binds { Mod+F8 { zoom 2; } }", "binds defaults=true { Mod+F8 { zoom 2; } }");
    assert_eq!(keys(more, mine), 1);
    assert_eq!(keys(more, too), default + 2);
    assert_eq!(keys(all, too), 2);
    assert_eq!(keys(all, "binds defaults=true { Mod+F9 { none; } }"), 0);
    // It need not be there, but is watched.
    std::fs::remove_file(&system).unwrap();
    let (c, wrong) = Config::parse_over("", Some(&yours), Some(&system));
    assert!(wrong.is_empty() && c.keys.len() == default && c.files.len() == 2);
    let _ = std::fs::remove_dir_all(&dir);
}
