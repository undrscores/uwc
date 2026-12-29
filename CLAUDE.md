# CLAUDE.md

## What this is

uwc: the Rust/smithay rewrite of uwm (`undrscores/uwm`, C and wlroots). An infinite 2D canvas with dwm-style tags, each
with its own canvas, viewport and zoom; everything floats; meant to be ricked out through
configuration. Start from uwm's config syntax, action names and IPC schema, but improve on them where
uwm is awkward (the user said it need not be 1:1); `docs/STATUS.md` has the status table and the roadmap. Not goals:
client-side decorations, a built-in bar.

## Build and test

- `cargo build` must stay warning-free (`cargo clippy --all-targets` too; Cargo.toml turns on extra lints). `cargo fmt`
  (rustfmt.toml: width 120). `make check-all` does what CI does.
- `cargo test` runs the unit tests (canvas maths, KDL parser, config) and `tests/headless/` (a file per subject): each
  test spawns `uwc --headless` in its own `XDG_RUNTIME_DIR`, connects real Wayland clients (wayland-client) and reads
  state through the IPC socket. Add a check when fixing a bug. Never `pkill` by name; kill test processes by PID.
- Tests must not touch the user's files: headless tests and `tests/nested.py` point `XDG_RUNTIME_DIR` and
  `XDG_STATE_HOME` (the session file) at temp dirs, and `tests/vm.py` shares the file system read-only; keep it that
  way for anything new that writes state.
- `tests/nested.py` checks drawing and real pointer input: uwc nested in Xvfb with software GL, `examples/paint`
  clients, `xdotool` moving the X pointer, pixels read from Xvfb's framebuffer file, focus read over IPC
  (needs Xvfb, xdotool, python3-pil, and Xwayland for the `x11` section, which is skipped without). Run it after
  touching rendering, stacking or hit-testing, and extend it rather than looking at screenshots by hand. Sample
  pixels away from paint's 10 px lighter frame. Sections are independent (own Xvfb and uwc) and run in parallel;
  `nested.py blur drag` runs only those. Never sleep for something to happen (slow CI runners broke that): `check`
  with a function polls; `settle` is only for checking that something did not happen.
- `tests/real.py` does the same with real programs (it runs on nested.py's helpers; sections whose programs are missing
  are skipped, the apt line is at its top). Our own test clients only do what we think programs do: Chromium could not
  even start while every other test passed. Run it after touching focus, the lock screen, layers or the vendored
  smithay.
- `tests/vm.py` runs uwc as a real session in QEMU (udev backend, two monitors, two cards, seatd, uinput devices);
  without `/dev/kvm` too, about eight minutes in all (name sections to run only those). It needs a kernel
  (`--kernel DIR`; how to get one is at its top). Run it after touching `src/backend/udev.rs`, `across.rs`, monitors, input
  devices or VT switching: its first run found four bugs.
- `tests/speed.py` measures (it is no test) what a frame costs uwc itself with many windows. Run it before and after
  touching what is done for every window in every frame; `uwc msg timing` tells the same of a running uwc.
- Windows have a placement (`Uwc::place`): canvas windows follow the viewport and zoom; pinned and fullscreen
  windows are fixed to the screen at zoom 1. Drawing, hit-testing (`window_under`), the pointer location given to
  the seat and drags all go through it; never compute a window's screen position from the viewport directly.
- `nix/package.nix` names the files uwc is built from and the libraries it needs: a new directory or library that the
  build uses goes there too (CI's `nix` job fails otherwise).
- System libs: see INSTALL.md. The sandbox needs `libxkbcommon-x11-0` for winit's X11 path.
- A sandbox has no GPU and no seat: the udev backend runs only in `tests/vm.py` there, which has no NVIDIA, no real
  monitor, no gamma, no VRR and no visible hardware cursor. Say what is unproven when changing those, and keep
  backend-independent logic (input, cursor, rendering, frame callbacks) out of it so the nested and headless runs
  exercise it.
- `Uwc.backend` is taken out with `std::mem::take` when its renderer and the state are needed together. Check the
  variant *before* taking it (`matches!`), or a mismatch silently leaves `Backend::None` behind; `tests/headless/`
  checks `"backend"` in the IPC state for this.

## Conventions

- One crate, small modules (see the layout in docs/HACKING.md; a test checks that every one is in it). `Uwc` (state.rs)
  owns everything; protocol handlers, input and IPC are `impl Uwc` blocks in their own files.
- State belongs to its subject, not to `Uwc` itself: a struct in the subject's module (`Uwc.drag`, `.x11`, `.kb`,
  `.captures`...), with fields only that module uses private. A new field directly in `Uwc` is for what everything uses.
- Canvas px are what clients are told and IPC reports (`Client.canvas`). Screen px = `Viewport::canvas_to_screen`.
  The seat's pointer location is in the space of what is under it (canvas px for canvas windows, screen px for
  pinned/fullscreen windows and layer surfaces); `Uwc.cursor` is screen px.
- While something is pressed, its surface keeps the events (`held.rs`): work out where the pointer is for it with
  `held_at`, not from what `under` finds now, which may be in the other space.
- Input no test backend produces is simulated over IPC (`swipe-*`, `pinch-*`; `key`, `pen`, `touch` only with
  `UWC_DEBUG_INPUT=1`, since they could type into a terminal), through the same functions the libinput events end in.
- Panning only changes the viewport; it never reconfigures clients and never changes keyboard focus. Keyboard/IPC focus
  changes reveal (`reveal`/`focus_and_reveal`); mouse clicks and sloppy focus do not.
- Anything that needs a new frame calls `damage()` (sets `redraw`, marks IPC dirty). IPC subscribers get at most one
  snapshot per 15 ms (`ipc_flush`). Work that goes through every window belongs behind `turn_changed()` in main.rs, not
  in every turn of the event loop: a mouse moves a thousand times a second.
- Adding an option: a field (in `rules::Deco` if it is about how a window looks, else `Config`) and one line in a
  table in `options.rs` (name, field, range); that gives parsing, range checks, `set` and `get`. Then document it in
  `config.def.kdl` (a test fails until you do). A new value type implements `OptValue`.
- Adding an IPC command: a `Request` variant, its parsing in `Request::parse`, a line in `COMMANDS` (a test checks),
  `Request::window` if it is about a window, and its arm in `Uwc::ipc_exec`. Replies are `protocol` types, never
  hand-built JSON.
- Adding an action: `Action`, `parse_action` and `ACTIONS` (a test checks), `run_action`, a default bind if sensible.
- Animations are stepped from the frame handler, never timers: set `animating` while drawing a frame that needs a
  next one (the border spin does), and the backend asks for it.
- Riceable is a goal: new visual features are an option in `config.def.kdl` (documented there, uwm's name if uwm has
  it), settable with IPC `set`, reported by `get`, and tested. A per-window look goes in `rules::Deco` (then rules can
  set it too, and `get-window` reports it); draw from `Uwc::deco_for(client)`, never from the global options.
- uwm compatibility is a starting point, not a rule: where uwm's design is awkward, do better and say so in the docs
  (window rules are the first example: globs, explicit `open { }`, live state matchers).
- Shader elements (`deco.rs`) keep a stable `Id` per window and role and take `deco_commit`; bump it when their look
  changes without their geometry changing.
- GLSL must compile on NVIDIA too: GLSL ES 1.00, float literals (`1.0`, not `1`), no implicit int/float mixing, no
  names that shadow builtins, constant loop bounds, `highp` only under `GL_FRAGMENT_PRECISION_HIGH`.

## Workflow

- Develop on the branch the task names; commit when it builds warning-free and tests pass. Commit message: short
  imperative subject, body says what was and was not tested.
- No co-author lines, session links or "generated by" footers in commits, PRs or comments.
- Git identity is not configured: `-c user.name=undrscores -c user.email=264885796+undrscores@users.noreply.github.com`.
- Force pushes, other repos and releases need a confirmation first.
