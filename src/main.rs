//! uwc: a Wayland compositor with an infinite 2D canvas and dwm-style tags, in Rust on smithay.
//! The successor to uwm (the same ideas, the same config and IPC), see README.md.

mod actions;
mod activation;
mod backdrop;
mod backend;
mod background_effect;
mod bindlist;
mod blur;
mod canvas;
mod capture;
mod client;
mod coast;
mod color;
mod color_management;
mod completions;
mod config;
mod constraints;
mod cursor;
mod deco;
mod describe;
mod direct;
mod dnd;
mod doctor;
mod drag;
mod export;
mod ext_capture;
mod extras;
mod focus;
mod frames;
mod fullscreen;
mod gamma;
mod ghosts;
mod globals;
mod group;
mod handlers;
mod hdr;
mod held;
mod hints;
mod history;
mod hooks;
mod hotzones;
mod icc;
mod icon;
mod idle;
mod ime;
mod input;
mod ipc;
mod kblayout;
mod kdl;
mod keys;
mod layer;
mod layout;
mod marks;
mod maximize;
mod menus;
mod mirror;
mod monitors;
mod notice;
mod options;
mod output_management;
mod output_power;
mod pick;
mod picture;
mod placement;
mod pointer_warp;
mod presentation;
mod protocol;
mod protocols;
mod render;
mod resize;
mod rules;
mod sandbox;
mod scale;
mod screencopy;
mod session;
mod sessionlock;
mod shortcuts;
mod snap;
mod stack;
mod state;
mod summon;
mod swallow;
mod switcher;
mod sync;
mod tablet;
mod tabs;
mod tags;
mod tearing;
mod text;
mod tiling;
mod timing;
mod titles;
mod toplevel_drag;
mod toplevels;
mod touch;
mod view;
mod virtual_pointer;
mod vrr;
mod watchers;
mod wheel;
mod widgets;
mod windowed;
mod workspace;
mod xwayland;
mod zones;

use std::{path::PathBuf, time::Duration};

use anyhow::{bail, Context, Result};
use calloop::signals::{Signal, Signals};
use smithay::reexports::{
    calloop::{
        timer::{TimeoutAction, Timer},
        EventLoop,
    },
    wayland_server::Display,
};

use crate::{config::Config, state::Uwc};

const USAGE: &str = "usage: uwc [-c FILE] [-s CMD] [-t] [--backend udev|winit] [--headless [WxH]]
       uwc msg [-p] COMMAND...   talk to a running uwc (`uwc msg --help` lists the commands)
       uwc doctor [-c FILE]      check what a real session needs (seat, GPU, NVIDIA, libraries) and say what to fix
       uwc completions SHELL     print completions for bash, zsh or fish (`make install` puts them in place)
  -c, --config FILE   config file (default: $UWC_CONFIG, else ~/.config/uwc/config.kdl)
  -s CMD              run CMD (through sh) once the compositor is up
  -t, --check-config  validate the config and exit
      --backend NAME  udev: a real session (run from a TTY); winit: a window in the current session.
                      Default: winit if WAYLAND_DISPLAY or DISPLAY is set, else udev
      --headless [WxH,WxH,...]  no display: virtual outputs (default one 1280x720), for tests
  -h, --help
  -V, --version";

/// The version, and the commit it was made from if whoever built it said so (`make` and the Nix package do).
pub fn version() -> String {
    match option_env!("UWC_COMMIT").filter(|c| !c.is_empty()) {
        Some(commit) => format!("{} ({commit})", env!("CARGO_PKG_VERSION")),
        None => env!("CARGO_PKG_VERSION").into(),
    }
}

#[derive(Debug, Clone, PartialEq)]
enum BackendKind {
    Udev,
    Winit,
    Headless(Vec<(i32, i32)>),
}

struct Args {
    config: Option<String>,
    startup: Option<String>,
    check: bool,
    backend: Option<BackendKind>,
}

fn parse_args() -> Result<Args> {
    let mut a = Args { config: None, startup: None, check: false, backend: None };
    let mut it = std::env::args().skip(1).peekable();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-c" | "--config" => a.config = Some(it.next().context("-c needs a file")?),
            "-s" => a.startup = Some(it.next().context("-s needs a command")?),
            "-t" | "--check-config" => a.check = true,
            "--headless" => {
                let sizes = match it.peek().filter(|n| !n.starts_with('-')) {
                    Some(s) => {
                        let sizes: Vec<(i32, i32)> = s
                            .split(',')
                            .map(|p| {
                                let (w, h) = p.split_once('x').context("--headless size must look like 1280x720")?;
                                Ok((w.parse::<i32>()?, h.parse::<i32>()?))
                            })
                            .collect::<Result<Vec<_>>>()?;
                        it.next();
                        sizes
                    }
                    None => vec![(1280, 720)],
                };
                if sizes.is_empty() || sizes.iter().any(|&(w, h)| w < 1 || h < 1 || w > 16384 || h > 16384) {
                    bail!("--headless size out of range");
                }
                a.backend = Some(BackendKind::Headless(sizes));
            }
            "--backend" => {
                a.backend = Some(match it.next().as_deref() {
                    Some("udev") => BackendKind::Udev,
                    Some("winit") => BackendKind::Winit,
                    Some("headless") => BackendKind::Headless(vec![(1280, 720)]),
                    _ => bail!("--backend needs udev, winit or headless"),
                });
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("uwc {}", version());
                std::process::exit(0);
            }
            other => bail!("unknown argument `{other}`\n{USAGE}"),
        }
    }
    Ok(a)
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some("msg") {
        if let Err(e) = msg(&argv[1..]) {
            eprintln!("uwc msg: {e:#}");
            std::process::exit(1);
        }
        return;
    }
    if argv.first().map(String::as_str) == Some("doctor") {
        std::process::exit(if doctor::main(&argv[1..]) { 0 } else { 1 });
    }
    if argv.first().map(String::as_str) == Some("completions") {
        let script = argv.get(1).and_then(|shell| completions::script(shell));
        let Some(script) = script else {
            eprintln!("usage: uwc completions bash|zsh|fish");
            std::process::exit(1);
        };
        return print!("{script}");
    }
    if let Err(e) = run() {
        // One readable line: this is what someone starting a session from a TTY sees.
        eprintln!("uwc: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    {
        use tracing_subscriber::prelude::*;
        tracing_subscriber::registry()
            .with(tracing_subscriber::fmt::layer())
            .with(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
            .with(GlLog)
            .init();
    }
    let args = parse_args()?;
    let path = config::config_path(args.config.as_deref());

    if args.check {
        match Config::load(path.as_deref()) {
            Ok(_) => {
                match &path {
                    Some(p) if !p.exists() => println!("config ok: there is no {}, so all is default", p.display()),
                    Some(p) => println!("config ok: {}", p.display()),
                    None => println!("config ok"),
                }
                return Ok(());
            }
            Err(e) => {
                eprintln!("config error: {e:#}");
                std::process::exit(1);
            }
        }
    }

    tracing::info!("uwc {}", version());
    hooks::ask_for_files();
    // A session starts with what is right in the config and shows what is not: see `config_error`.
    let (cfg, wrong) = Config::load_what_works(path.as_deref());
    for w in &wrong {
        tracing::error!("config: {w}");
    }
    let mut event_loop: EventLoop<Uwc> = EventLoop::try_new()?;
    let display: Display<Uwc> = Display::new()?;
    let mut state = Uwc::new(display, event_loop.handle(), event_loop.get_signal(), cfg, path)?;
    let handle = event_loop.handle();

    state.config_file.error = Some(wrong.join("\n")).filter(|e| !e.is_empty());
    state.apply_input_config(None);

    let nested = std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some();
    let kind = args.backend.unwrap_or(if nested { BackendKind::Winit } else { BackendKind::Udev });
    match kind {
        BackendKind::Headless(sizes) => backend::headless::init(&mut state, &handle, &sizes)?,
        BackendKind::Winit => backend::winit::init(&mut state, &handle)?,
        BackendKind::Udev => backend::udev::init(&mut state, &handle)?,
    }
    tracing::info!("backend: {}", state.backend.name());
    if state.config.xwayland && !matches!(state.backend, backend::Backend::Headless(_)) {
        if let Err(e) = state.start_xwayland() {
            tracing::error!("xwayland: {e}");
        }
    }
    state.session_load();

    // SIGINT/SIGTERM end the session cleanly (the socket file is removed on drop).
    let signal = event_loop.get_signal();
    handle
        .insert_source(Signals::new(&[Signal::SIGINT, Signal::SIGTERM])?, move |_, _, _| signal.stop())
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    // Config reload: poll the mtime of the config and its includes twice a second.
    let mut stamp = config_stamp(&state.config.files);
    let mut last = std::time::Instant::now();
    handle
        .insert_source(Timer::from_duration(Duration::from_millis(500)), move |_, _, state| {
            let now = config_stamp(&state.config.files);
            if now != stamp {
                stamp = now;
                if state.reload_config().is_ok() {
                    tracing::info!("config reloaded");
                    stamp = config_stamp(&state.config.files);
                }
            }
            state.watchers_check();
            state.unused_check(std::mem::replace(&mut last, std::time::Instant::now()).elapsed().as_secs_f64());
            TimeoutAction::ToDuration(Duration::from_millis(500))
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    std::env::set_var("WAYLAND_DISPLAY", &state.socket_name);
    // Without Xwayland a nested uwc leaves the X server it runs in to its programs.
    if let Some(d) = &state.x11.display {
        std::env::set_var("DISPLAY", d);
    }
    std::env::set_var("UWC_SOCKET", &state.ipc.path);
    std::env::set_var("XDG_CURRENT_DESKTOP", "uwc");
    std::env::set_var("XDG_SESSION_TYPE", "wayland");
    std::env::set_var("XCURSOR_SIZE", state.config.cursor_size.to_string());
    if !state.config.cursor_theme.is_empty() {
        std::env::set_var("XCURSOR_THEME", &state.config.cursor_theme);
    }
    tracing::info!(
        "listening on WAYLAND_DISPLAY={} control socket {}",
        state.socket_name.to_string_lossy(),
        state.ipc.path.display()
    );

    state.run_startup();
    let startup = args.startup.as_ref().map(|cmd| {
        let mut c = state.command("sh");
        c.args(["-c", cmd]);
        hooks::Startup::run(c)
    });

    // The session is written every few seconds when it changed, so a crash loses little.
    handle
        .insert_source(Timer::from_duration(Duration::from_secs(5)), |_, _, state| {
            if let Err(e) = state.session_save(false) {
                tracing::warn!("saving the session: {e:#}");
            }
            TimeoutAction::ToDuration(Duration::from_secs(5))
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    set_panic_hook();
    let served = serve(&mut event_loop, &mut state);
    if let Err(e) = state.session_save(true) {
        tracing::warn!("saving the session: {e:#}");
    }
    if let Some(s) = startup {
        s.end();
    }
    served
}

/// A panic is logged with its backtrace (the default hook would print only to stderr, and only a
/// backtrace when RUST_BACKTRACE is set), so `~/.local/state/uwc.log` says what happened.
fn set_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let bt = std::backtrace::Backtrace::force_capture();
        tracing::error!("panic: {info}\n{bt}");
    }));
}

/// Run the event loop, and survive a bug: a panic in an IPC, input, timer or drawing callback is logged,
/// the transient state (drags, gestures, hint mode) is dropped and the loop carries on, so one bad
/// request does not take every window with it. That includes a panic inside a Wayland protocol handler:
/// uwc uses wayland-backend's pure Rust server (smithay without `use_system_lib`), which dispatches handlers in
/// plain Rust, so the panic unwinds out of `dispatch_clients` to here. The client whose request it was may be
/// left with a half-made object; it is not known which, so it is left to notice or be closed by the user.
/// Three panics within ten seconds, or a backend left taken (a panic while drawing), mean the state cannot be
/// trusted: the session is saved and uwc exits.
fn serve(event_loop: &mut EventLoop<Uwc>, state: &mut Uwc) -> Result<()> {
    let mut recent: Vec<std::time::Instant> = Vec::new();
    loop {
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            event_loop.run(None, &mut *state, |state| {
                state.vrr_update();
                state.tearing_update();
                state.hdr_update();
                state.icc_update();
                state.udev_render();
                state.winit_wake();
                let started = std::time::Instant::now();
                if state.turn_changed() {
                    state.tabs_sync();
                    state.sync_scales();
                    state.color_refresh();
                    state.x11_sync();
                    state.workspace_refresh();
                    state.toplevels_refresh();
                    state.idle_update();
                }
                // Titles are in the IPC state too, so what changes this list marks that.
                if state.ipc.dirty {
                    state.ext_toplevels_refresh();
                }
                state.screencopy_flush();
                state.ext_capture_flush();
                state.history_note();
                state.ipc_flush();
                state.timing.turn.since(started);
                let _ = state.display_handle.flush_clients();
            })
        }));
        let payload = match ran {
            Ok(r) => return r.map_err(Into::into),
            Err(p) => p,
        };
        let what = payload
            .downcast_ref::<&str>()
            .map(ToString::to_string)
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic".into());
        recent.retain(|t| t.elapsed() < Duration::from_secs(10));
        recent.push(std::time::Instant::now());
        if let Err(e) = state.session_save(true) {
            tracing::warn!("saving the session: {e:#}");
        }
        if matches!(state.backend, backend::Backend::None) || recent.len() >= 3 {
            bail!("giving up after a panic the state cannot be trusted after: {what}");
        }
        tracing::error!("recovered from a panic ({what}); {} in the last 10 s", recent.len());
        state.recover_after_panic();
    }
}

/// `uwc msg`: send one command to the running compositor and print the reply (one JSON line; `-p`
/// pretty). `subscribe` keeps printing. An error reply goes to stderr with exit status 1.
fn msg(args: &[String]) -> Result<()> {
    use std::io::{BufRead, BufReader, Write};
    let (pretty, args) = match args.first().map(String::as_str) {
        Some("-p" | "--pretty") => (true, &args[1..]),
        _ => (false, args),
    };
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        println!("usage: uwc msg [-p] COMMAND...\n\ncommands:");
        for (c, what) in protocol::COMMANDS {
            println!("  {c:<36} {what}");
        }
        return Ok(());
    }
    let line = args.join(" ");
    // One command per call: a newline in an argument (say, a window title a script passed on) would
    // otherwise become a second command, such as `quit`.
    if line.contains(['\n', '\r']) {
        bail!("a command cannot contain a newline");
    }
    // Check it here so a typo is reported without a round trip.
    let req = protocol::Request::parse(&line).map_err(|e| anyhow::anyhow!(e))?;
    let path = match std::env::var_os("UWC_SOCKET") {
        Some(p) => PathBuf::from(p),
        None => {
            // The newest uwc socket in the runtime dir.
            let dir = ipc::socket_dir()?;
            std::fs::read_dir(&dir)?
                .filter_map(Result::ok)
                .filter(|e| {
                    let n = e.file_name().to_string_lossy().into_owned();
                    n.starts_with("uwc-") && n.ends_with(".sock")
                })
                .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
                .map(|e| e.path())
                .context("no running uwc found (UWC_SOCKET is not set and there is no uwc-*.sock)")?
        }
    };
    let mut s = std::os::unix::net::UnixStream::connect(&path).with_context(|| format!("{}", path.display()))?;
    writeln!(s, "{line}")?;
    let mut lines = BufReader::new(s).lines();
    loop {
        let Some(l) = lines.next() else {
            if req == protocol::Request::Wait {
                return Ok(());
            }
            bail!("uwc closed the connection");
        };
        let v: serde_json::Value = serde_json::from_str(&l?)?;
        if let Some(e) = v.get("error").and_then(|e| e.as_str()) {
            bail!("{e}");
        }
        let out = if pretty { serde_json::to_string_pretty(&v)? } else { v.to_string() };
        let mut stdout = std::io::stdout().lock();
        // A closed pipe (`uwc msg subscribe | head`) ends quietly.
        if writeln!(stdout, "{out}").and_then(|_| stdout.flush()).is_err() {
            return Ok(());
        }
        if req != protocol::Request::Subscribe {
            return Ok(());
        }
    }
}

/// Keeps the last `[GL]` compiler message smithay logs (see `deco::GL_LOG`).
struct GlLog;

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for GlLog {
    fn on_event(&self, e: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        struct Message(Option<String>);
        impl tracing::field::Visit for Message {
            fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                if f.name() == "message" {
                    self.0 = Some(format!("{v:?}"));
                }
            }
        }
        if !e.metadata().target().starts_with("smithay::backend::renderer::gles") {
            return;
        }
        let mut m = Message(None);
        e.record(&mut m);
        if let Some(msg) = m.0.filter(|m| m.starts_with("[GL]")) {
            if let Ok(mut log) = deco::GL_LOG.lock() {
                *log = Some(msg.trim_start_matches("[GL]").trim().to_string());
            }
        }
    }
}

/// Modification times of the config files; a change means reload.
fn config_stamp(files: &[PathBuf]) -> Vec<Option<config::Stamp>> {
    files.iter().map(|f| config::stamp(f)).collect()
}
