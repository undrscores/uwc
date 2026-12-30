//! The config file: mistakes, reloads, hooks, startup.

use super::*;

#[test]
fn hooks_run_commands_with_the_event_in_their_environment() {
    let log = std::env::temp_dir().join(format!("uwc-test-{}-hooks.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let l = log.display();
    let line =
        r"printf '%s|%s|%s|%s\n' $UWC_EVENT $UWC_APP_ID $UWC_TITLE $UWC_TAGSET >> LOG".replace("LOG", &l.to_string());
    let cfg = format!(
        "hooks {{\n window-open \"{line}\"\n window-close \"{line}\"\n focus \"{line}\"\n tag-change \"{line}\"\n}}\n"
    );
    let mut uwc = Uwc::start("hooks", Some(&cfg));
    assert!(uwc.state()["config_error"].is_null(), "{}", uwc.state()["config_error"]);
    let mut c = uwc.connect();
    let w = c.window("Hooked", 200, 150);
    let read = || std::fs::read_to_string(&log).unwrap_or_default();
    let wait_for = |want: &str| {
        let start = Instant::now();
        while !read().lines().any(|l| l == want) {
            assert!(start.elapsed() < Duration::from_secs(5), "waiting for {want:?}, have:\n{}", read());
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait_for("window-open|uwc.test|Hooked|1");
    wait_for("focus|uwc.test|Hooked|1");
    uwc.ok("view 2");
    wait_for("tag-change|2||");
    uwc.ok("view 1");
    wait_for("tag-change|1||");
    w.toplevel.destroy();
    w.xdg.destroy();
    w.surface.destroy();
    c.sync();
    wait_for("window-close|uwc.test|Hooked|1");
    // A bad hook name is a config error, not silence.
    let bad_cfg = std::env::temp_dir().join(format!("uwc-test-{}-hooks-bad.kdl", std::process::id()));
    std::fs::write(&bad_cfg, "hooks { sunrise \"x\" }").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_uwc")).args(["-t", "-c", bad_cfg.to_str().unwrap()]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown hook `sunrise`"), "{:?}", out);
    let _ = std::fs::remove_file(&bad_cfg);
    let _ = std::fs::remove_file(&log);
}

#[test]
fn hot_zones_fire_once_when_the_pointer_rests_in_a_corner() {
    let mut uwc = Uwc::start(
        "hot",
        Some("options { hot-zone-delay-ms 150 }\nhot-zones {\n top-left { view-tag 2; }\n bottom-right { view-tag 3; }\n}"),
    );
    assert!(uwc.state()["config_error"].is_null());
    let c = uwc.connect();
    let p = c.virtual_pointer();
    let mut c = c;
    let active = |uwc: &mut Uwc| {
        let s = uwc.state();
        s["monitors"][0]["tags"].as_array().unwrap().iter().position(|t| t["active"] == true).unwrap() + 1
    };
    p.motion_absolute(0, 500, 300, 1000, 600);
    p.frame();
    c.sync();
    assert_eq!(active(&mut uwc), 1);
    // Passing through the corner without resting does nothing.
    p.motion_absolute(1, 0, 0, 1000, 600);
    p.frame();
    p.motion_absolute(2, 500, 300, 1000, 600);
    p.frame();
    c.sync();
    std::thread::sleep(Duration::from_millis(350));
    assert_eq!(active(&mut uwc), 1, "no dwell, no action");
    // Resting in it fires.
    p.motion_absolute(3, 0, 0, 1000, 600);
    p.frame();
    c.sync();
    uwc.wait("the top-left zone to fire", |s| s["monitors"][0]["tags"][1]["active"] == true);
    // Staying does not fire again; going to the other corner fires that one.
    p.motion_absolute(4, 999, 599, 1000, 600);
    p.frame();
    c.sync();
    uwc.wait("the bottom-right zone to fire", |s| s["monitors"][0]["tags"][2]["active"] == true);
    // Bad zone names and actions are config errors.
    for bad in ["hot-zones { middle { zoom-reset; } }", "hot-zones { left { } }", "hot-zones { left { sing; } }"] {
        let f = std::env::temp_dir().join(format!("uwc-test-{}-hot.kdl", std::process::id()));
        std::fs::write(&f, bad).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_uwc")).args(["-t", "-c", f.to_str().unwrap()]).output().unwrap();
        assert!(!out.status.success(), "{bad}");
        let _ = std::fs::remove_file(&f);
    }
}

#[test]
fn config_error_is_reported_and_old_config_kept() {
    let dir_cfg = "options { border-width 5 }";
    let mut uwc = Uwc::start("cfg", Some(dir_cfg));
    let got = uwc.cmd("get border-width");
    assert_eq!(got["value"], 5);
    std::fs::write(uwc.dir.join("config.kdl"), "options { nonsense 1 }").unwrap();
    let r = uwc.cmd("reload");
    assert!(r["error"].as_str().unwrap().contains("nonsense"), "{r}");
    let s = uwc.state();
    assert!(s["config_error"].as_str().unwrap().contains("nonsense"));
    assert_eq!(uwc.cmd("get border-width")["value"], 5, "the old config stays");
    std::fs::write(uwc.dir.join("config.kdl"), "options { border-width 7 }").unwrap();
    uwc.ok("reload");
    assert_eq!(uwc.cmd("get border-width")["value"], 7);
    let s = uwc.state();
    assert_eq!(s["config_error"], Value::Null);
    assert!(num(&s["config_rev"]) >= 2.0);
}

#[test]
fn a_config_that_is_made_later_counts_from_then_on() {
    let mut uwc = Uwc::start("later", None);
    let file = uwc.dir.join("none.kdl");
    let usual = uwc.cmd("get border-width")["value"].clone();
    std::fs::write(&file, "options { border-width 9 }").unwrap();
    uwc.wait("the new file to be read", |s| num(&s["config_rev"]) == 2.0);
    assert_eq!(uwc.cmd("get border-width")["value"], 9);
    // The same when it goes away and comes back, which is also how some editors save.
    std::fs::remove_file(&file).unwrap();
    uwc.wait("the defaults", |s| num(&s["config_rev"]) == 3.0);
    assert_eq!(uwc.cmd("get border-width")["value"], usual);
    std::fs::write(&file, "options { border-width 7 }").unwrap();
    uwc.wait("the file that is back", |s| num(&s["config_rev"]) == 4.0);
    assert_eq!(uwc.cmd("get border-width")["value"], 7);
}

#[test]
fn what_happens_on_the_way_to_the_config_counts() {
    let dir = std::env::temp_dir().join(format!("uwc-test-{}-way", std::process::id()));
    let border = |uwc: &mut Uwc, is: f64| {
        let start = Instant::now();
        while num(&uwc.cmd("get border-width")["value"]) != is {
            assert!(start.elapsed() < Duration::from_secs(5), "border-width {is}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    for (n, name) in ["one", "two", "three"].iter().enumerate() {
        std::fs::create_dir_all(dir.join(name).join("uwc")).unwrap();
        std::fs::write(dir.join(name).join("uwc/config.kdl"), format!("options {{ border-width {} }}", n + 4)).unwrap();
    }
    // A link to all of it, which gets another end: how a system or somebody's dotfiles change at once.
    let link = |to: &str| {
        std::os::unix::fs::symlink(to, dir.join("new")).unwrap();
        std::fs::rename(dir.join("new"), dir.join("home")).unwrap();
    };
    link("one");
    let home = dir.join("home");
    let mut uwc = Uwc::start_env("way-there", None, &[("XDG_CONFIG_HOME", home.to_str().unwrap())]);
    border(&mut uwc, 4.0);
    link("two");
    border(&mut uwc, 5.0);
    // The directory itself moves away, and another one comes.
    std::fs::rename(dir.join("two"), dir.join("old")).unwrap();
    std::fs::rename(dir.join("three"), dir.join("two")).unwrap();
    border(&mut uwc, 6.0);
    // An include that is not there yet: a mistake until it is.
    std::fs::write(dir.join("two/uwc/config.kdl"), "include \"more/looks.kdl\"").unwrap();
    uwc.wait("a mistake", |s| s["config_error"].as_str().is_some_and(|e| e.contains("looks.kdl")));
    std::fs::create_dir_all(dir.join("two/uwc/more")).unwrap();
    std::fs::write(dir.join("two/uwc/more/looks.kdl"), "options { border-width 8 }").unwrap();
    border(&mut uwc, 8.0);
    assert!(uwc.state()["config_error"].is_null());
    // In the place of the old one, as editors do.
    std::fs::write(dir.join("two/uwc/more/new"), "options { border-width 9 }").unwrap();
    std::fs::rename(dir.join("two/uwc/more/new"), dir.join("two/uwc/more/looks.kdl")).unwrap();
    border(&mut uwc, 9.0);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn saving_a_shader_file_reloads_it() {
    let mut uwc = Uwc::start("shader-watch", Some("options { background-shader \"bg.glsl\" }"));
    // Relative paths are next to the config file.
    std::fs::write(
        uwc.dir.join("bg.glsl"),
        "vec4 background(vec2 p, vec2 s, float t, vec2 v, float z) { return vec4(1.0); }\n",
    )
    .unwrap();
    uwc.ok("reload");
    let rev = num(&uwc.state()["config_rev"]);
    std::thread::sleep(Duration::from_millis(1100)); // the mtime has 1 s resolution on some filesystems
    std::fs::write(
        uwc.dir.join("bg.glsl"),
        "vec4 background(vec2 p, vec2 s, float t, vec2 v, float z) { return vec4(0.5); }\n",
    )
    .unwrap();
    uwc.wait("reload after the shader changed", |s| num(&s["config_rev"]) > rev);
    assert_eq!(uwc.cmd("get background-shader")["value"], "bg.glsl");
}

#[test]
fn a_tag_has_a_name_and_a_layout_it_starts_with() {
    let head = "options { tile-gap 10; tile-inner-gap 10; tile-ratio 0.5; view-ms 0; move-ms 0 }\n";
    let config = format!("{head}tag 1 {{ layout \"columns\" }}\ntag 3 {{ name \"web\"; layout \"row\" }}");
    let mut uwc = Uwc::start("tagname", Some(&config));
    let mut bar = uwc.connect();
    let _m = bar.bind_workspaces();
    assert_eq!(bar.app.ws_info[&bar.ws("web").0.id()].id, "uwc-tag-3");
    let s = uwc.state();
    let tags = &s["monitors"][0]["tags"];
    assert_eq!((tags[2]["name"].clone(), tags[0]["name"].clone()), ("web".into(), Value::Null));
    assert!(tags[0]["tiling"].is_null(), "nothing to lay out yet");
    let mut apps = Apps(vec![]);
    apps.open(&mut uwc, "A");
    apps.open(&mut uwc, "B");
    apps.wait_rect(&mut uwc, "A", (10, 10, 485, 580));
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 580));

    // A bar takes its room from the tiles, and gives it back.
    let mut b = uwc.connect();
    let strip = top_bar(&mut b, 40);
    apps.wait_rect(&mut uwc, "A", (10, 50, 485, 540));
    drop(strip);
    drop(b);
    apps.wait_rect(&mut uwc, "B", (505, 10, 485, 580));

    // Turned off by hand it stays off, whatever opens.
    uwc.ok("tile off");
    apps.open(&mut uwc, "C");
    assert!(uwc.state()["monitors"][0]["tags"][0]["tiling"].is_null());
    uwc.ok("view 3");
    apps.open(&mut uwc, "D");
    apps.wait_rect(&mut uwc, "D", (10, 10, 485, 580));

    // A changed config: a layout that is new there starts, the rest is left alone, bars hear the name.
    let path = uwc.dir.join("config.kdl");
    std::fs::write(
        &path,
        format!("{head}tag 1 {{ layout \"columns\" }}\ntag 3 {{ name \"www\"; layout \"dwindle\" }}"),
    )
    .unwrap();
    uwc.ok("reload");
    let s = uwc.state();
    let tags = &s["monitors"][0]["tags"];
    assert_eq!((tags[2]["name"].clone(), tags[2]["tiling"]["layout"].clone()), ("www".into(), "dwindle".into()));
    assert!(tags[0]["tiling"].is_null());
    std::thread::sleep(Duration::from_millis(50));
    bar.sync();
    assert_eq!(bar.app.ws_info[&bar.ws("www").0.id()].id, "uwc-tag-3");
}

#[test]
fn a_program_that_is_not_installed_is_told() {
    let dir = std::env::temp_dir().join(format!("uwc-test-{}-terminal", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (terminal, ran) = (dir.join("terminal"), dir.join("ran"));
    std::fs::write(&terminal, format!("#!/bin/sh\necho yes > {}\n", ran.display())).unwrap();
    std::fs::set_permissions(&terminal, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let config = format!(
        "binds {{ Mod+T {{ spawn \"no-such-program\"; }}\n Mod+Return {{ spawn-terminal; }}\n }}
         environment {{ TERMINAL \"{}\"; }}",
        terminal.display()
    );
    let mut uwc = Uwc::start("missing", Some(&config));
    assert!(uwc.state()["config_error"].is_null(), "{}", uwc.state()["config_error"]);
    assert!(uwc.state()["notice"].is_null());
    let press = |code: u32, uwc: &mut Uwc| {
        for key in ["down 125".into(), format!("down {code}"), format!("up {code}"), "up 125".into()] {
            uwc.ok(&format!("key {key}"));
        }
    };
    press(28, &mut uwc);
    let start = Instant::now();
    while !ran.exists() {
        assert!(start.elapsed() < Duration::from_secs(5), "$TERMINAL was not started");
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = std::fs::remove_dir_all(&dir);
    press(20, &mut uwc);
    uwc.wait("what is missing", |s| s["notice"] == "no-such-program is not installed");
    // It goes by itself, and nobody has to click it away.
    let start = Instant::now();
    while !uwc.state()["notice"].is_null() {
        assert!(start.elapsed() < Duration::from_secs(8), "it is still there");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn startup_commands_and_lid_hooks_run_with_the_environment_of_the_config() {
    let log = std::env::temp_dir().join(format!("uwc-test-{}-startup.log", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let l = log.display();
    let config = format!(
        "startup {{\n view-tag 3\n spawn-sh \"echo start $MY_VAR ${{SHLVL_GONE-none}} >> {l}\"\n}}
         environment {{\n MY_VAR \"some value\"\n SHLVL_GONE null\n}}
         hooks {{\n lid-close \"echo $UWC_EVENT $MY_VAR >> {l}\"\n tablet-mode-off \"echo $UWC_EVENT >> {l}\"\n}}"
    );
    let mut uwc = Uwc::start("startup", Some(&config));
    let s = uwc.state();
    assert!(s["config_error"].is_null(), "{}", s["config_error"]);
    assert_eq!(s["monitors"][0]["tags"][2]["active"], true);
    let wait_for = |want: &str| {
        let start = Instant::now();
        loop {
            let have = std::fs::read_to_string(&log).unwrap_or_default();
            if have.lines().any(|l| l == want) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "waiting for {want:?}, have:\n{have}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait_for("start some value none");
    uwc.ok("switch lid on");
    wait_for("lid-close some value");
    uwc.ok("switch lid off"); // no hook for it
    uwc.ok("switch tablet-mode off");
    wait_for("tablet-mode-off");
    let _ = std::fs::remove_file(&log);
    assert!(uwc.cmd("switch lid").to_string().contains("on|off"));
}

#[test]
fn a_session_starts_with_what_is_right_in_a_broken_config() {
    let config = "options { border-width 5; nonsense 1; corner-radius \"wide\" }
        input { keyboard { xkb-layout \"xx-no-such\" } }
        include \"missing.kdl\"
        binds { Mod+T { frobnicate; }; Mod+Y { view-tag 2; } }";
    let mut uwc = Uwc::start("broken", Some(config));
    let error = uwc.state()["config_error"].as_str().unwrap().to_string();
    for what in ["nonsense", "corner-radius", "keyboard", "missing.kdl", "frobnicate"] {
        assert!(error.contains(what), "{what} is reported: {error}");
    }
    assert_eq!(error.lines().count(), 5, "one line each: {error}");
    assert_eq!(uwc.cmd("get border-width")["value"], 5, "the good lines count");
    uwc.ok("key down 125");
    uwc.tap(21);
    uwc.ok("key up 125");
    assert_eq!(uwc.state()["monitors"][0]["tags"][1]["active"], true, "and the good binds");
    // While it runs, a config with a mistake is refused as a whole; every mistake is named.
    let r = uwc.cmd("reload");
    assert!(r["error"].as_str().unwrap().contains("nonsense") && r["error"].as_str().unwrap().contains("frobnicate"));
}

#[test]
fn the_config_of_the_system_is_under_yours() {
    let dir = std::env::temp_dir().join(format!("uwc-test-{}-system", std::process::id()));
    for d in ["one/uwc", "two/uwc", "system/uwc", "home"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    std::fs::write(dir.join("one/uwc/config.kdl"), "options { border-width 5; tile-gap 3 }").unwrap();
    std::fs::write(dir.join("two/uwc/config.kdl"), "options { border-width 6 }").unwrap();
    // As on NixOS: a link to a file, which becomes a link to another one with the same time.
    let file = dir.join("system/uwc/config.kdl");
    for d in ["one", "two"] {
        let f = std::fs::File::open(dir.join(d).join("uwc/config.kdl")).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1)).unwrap();
    }
    std::os::unix::fs::symlink(dir.join("one/uwc/config.kdl"), &file).unwrap();
    let (home, dirs) = (dir.join("home"), format!("/nowhere:{}", dir.join("system").display()));
    let env = [("XDG_CONFIG_HOME", home.to_str().unwrap()), ("XDG_CONFIG_DIRS", &dirs)];
    let mut uwc = Uwc::start_env("system-yours", None, &env);
    let get = |uwc: &mut Uwc, what: &str| uwc.cmd(&format!("get {what}"))["value"].clone();
    assert_eq!(get(&mut uwc, "border-width"), 5);
    // Yours is made later, and says something about one of the two.
    std::fs::create_dir_all(home.join("uwc")).unwrap();
    std::fs::write(home.join("uwc/config.kdl"), "options { tile-gap 4 }").unwrap();
    uwc.wait("your own", |s| num(&s["config_rev"]) == 2.0);
    assert_eq!((get(&mut uwc, "border-width"), get(&mut uwc, "tile-gap")), (5.into(), 4.into()));
    // Without yours, an option is what the system says.
    let all = uwc.cmd("describe");
    let gap = all["options"].as_array().unwrap().iter().find(|o| o["name"] == "tile-gap").unwrap();
    assert_eq!((num(&gap["value"]), num(&gap["default"])), (4.0, 3.0));
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(dir.join("two/uwc/config.kdl"), &file).unwrap();
    uwc.wait("the other file", |s| num(&s["config_rev"]) == 3.0);
    assert_eq!((get(&mut uwc, "border-width"), get(&mut uwc, "tile-gap")), (6.into(), 4.into()));
    drop(uwc);
    // A settings window has a new file checked before it takes the place of yours: with the same one under it.
    std::fs::write(&file, "vars { mine \"#ff0000\" }").unwrap();
    for (name, right) in [("config.kdl-new", true), ("other.kdl", false)] {
        let new = home.join("uwc").join(name);
        std::fs::write(&new, "options { border-color \"$mine\" }").unwrap();
        let args = ["-t", "-c", new.to_str().unwrap()];
        let out = Command::new(env!("CARGO_BIN_EXE_uwc")).args(args).envs(env).output().unwrap();
        assert_eq!(out.status.success(), right, "{name}: {out:?}");
    }
    // Not under a file that was asked for.
    let out = Command::new(env!("CARGO_BIN_EXE_uwc")).args(["-t"]).envs(env).env_remove("UWC_CONFIG").output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let mut uwc = Uwc::start_env("system-not", Some("options { tile-gap 4 }"), &env[1..]);
    assert_ne!(get(&mut uwc, "border-width"), 6);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_config_that_is_not_kdl_gives_the_defaults_and_is_still_watched() {
    let mut uwc = Uwc::start("not-kdl", Some("options { border-width 5"));
    let s = uwc.state();
    assert!(s["config_error"].is_string());
    assert_eq!(uwc.cmd("get border-width")["value"], 2);
    // Saving a good one is all it takes.
    std::fs::write(uwc.dir.join("config.kdl"), "options { border-width 7 }").unwrap();
    uwc.wait("the fixed config", |s| s["config_error"].is_null());
    assert_eq!(uwc.cmd("get border-width")["value"], 7);
}

#[test]
fn hacking_md_knows_every_module() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(root.join("docs/HACKING.md")).unwrap();
    let mut missing = Vec::new();
    for dir in ["src", "tests"] {
        for f in std::fs::read_dir(root.join(dir)).unwrap().map(|f| f.unwrap()) {
            let slash = if f.file_type().unwrap().is_dir() { "/" } else { "" };
            let name = format!("{dir}/{}{slash}", f.file_name().into_string().unwrap());
            if !name.contains("__pycache__") && !text.contains(&format!("\n{name} ")) {
                missing.push(name);
            }
        }
    }
    assert_eq!(missing, [""; 0], "a line in the layout of docs/HACKING.md, please");
}
