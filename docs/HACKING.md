# Hacking on uwc

Build, test and where things live: this is the file for people. [CLAUDE.md](../CLAUDE.md) has the conventions that every change
follows, as short rules (for how to add an option, an IPC command, an action), and what is easy to get wrong.

## Build and run

Needs a Rust toolchain (edition 2021) and the system libraries smithay links: `libwayland`, `libxkbcommon`,
`libinput`, `libudev`, `libgbm`, `libseat`, `libegl`/`libgles`, `libdrm`.

```sh
# Debian/Ubuntu
apt install libwayland-dev libxkbcommon-dev libxkbcommon-x11-0 libinput-dev libudev-dev libgbm-dev \
    libseat-dev libegl-dev libgles-dev libdrm-dev

cargo build
cargo run -- -s foot                 # nested (winit) when WAYLAND_DISPLAY/DISPLAY is set; -s runs a command once up
cargo run -- --headless 1280x720     # no display, for tests
cargo run -- -t                      # validate the config and exit
cargo test                           # unit tests + end-to-end tests against a headless uwc
python3 tests/nested.py              # drawing and real pointer input, nested in Xvfb; what it needs is at its top
python3 tests/real.py                # the same with real programs; one that is not installed is skipped
python3 tests/speed.py               # no test: what a frame costs with 10, 50 and 200 windows
python3 tests/vm.py                  # a real session in a virtual machine (DRM, libinput, seatd); see its top
make check-all                       # all of it, as CI does
nix build .#checks.x86_64-linux.session -L           # the Nix package, and NixOS with uwc in a virtual machine
cargo run --example paint -- "red" 400 300 d03030    # a test client that draws a solid window
cargo run --example paint -- --bar 32 30a0d0         # ... or a layer-shell bar
```

## Layout

The heart

```
src/main.rs         CLI, event loop, signals, config watching
src/state.rs        `Uwc`, which owns everything; the window list: closing, moving, resizing, pinning, minimizing
src/globals.rs      smithay's state for the protocols it speaks for us
src/handlers.rs     wayland protocol handlers
src/canvas.rs       Viewport maths (pure, unit-tested), tag constants
src/backend/        udev (real session; across.rs: monitors on another video card), winit (nested), headless (tests)
src/completions.rs  `uwc completions`, and "did you mean"
src/doctor.rs       `uwc doctor`
src/actions.rs      what each action does (binds, gestures, hot zones, `startup`, `uwc msg action`)
```

Config and IPC

```
src/config/      the config: reading a file and its includes (mod.rs), actions, binds, gestures, devices and monitors,
                 which `monitor` section is whose (screens.rs), and what tells that it changed (watch.rs)
src/kdl.rs       the KDL subset parser (a port of uwm's kdl.h)
src/options.rs   every option once: name, field, range -> parsing, set, get
src/rules.rs     window rules and the per-window decoration settings (`Deco`)
src/bindlist.rs  the binds as people read them (show-binds, `uwc msg binds`)
src/hooks.rs     `hooks { }`: commands run on events, lid and tablet-mode switches
src/hotzones.rs  actions in the corners and at the edges of the screen
src/protocol.rs  the IPC protocol, typed: Request (parsed from a line), the snapshot and events (serde)
src/describe.rs  `uwc msg describe`: every option, what it can be and what config.def.kdl says about it
src/ipc.rs       control socket: connections, subscriptions, running requests
src/pick.rs      `uwc msg pick-window`
src/session.rs   session restore (serde, JSON in XDG_STATE_HOME)
```

Input

```
src/input.rs            pointer/drag handling and touchpad gestures (`gestures { }` in the config), backend-independent
src/held.rs             what a pressed button, pen or finger holds, and where the pointer is for it
src/keys.rs             key binds, their repeat while held, key modes
src/shortcuts.rs        keys for programs in the background: hyprland-global-shortcuts-v1, `send-key`
src/kblayout.rs         the keyboard layout in use, Caps Lock and Num Lock, the config's keyboard settings
src/wheel.rs            scrolling that uwc keeps: wheel binds, zooming with Mod held
src/drag.rs             what is being dragged, and the view that goes along at the edge of the screen (edge-pan-size)
src/resize.rs           resizing by dragging a corner or edge; the pointer's look during uwc's own drags
src/snap.rs             snapping while dragging, with guide lines
src/group.rs            moving windows that lie together (drag-move-group, move-group)
src/coast.rs            the view gliding on after a pan that was let go (pan-momentum-ms)
src/touch.rs            touchscreen input and its pan/pinch gesture maths
src/tablet.rs           drawing tablets: when a pen talks to a client (tablet-v2) and when it is a mouse
src/virtual_pointer.rs  wlr-virtual-pointer
src/constraints.rs      pointer constraints: confined and locked pointers
src/pointer_warp.rs     wp-pointer-warp-v1
src/cursor.rs           the pointer image (xcursor theme, animated cursors, client surfaces, fallback arrow)
src/ime.rs              input methods: their popup and where it goes
src/extras.rs           small protocols: cursor-shape, data-control, virtual keyboard, shortcuts inhibit, xdg-foreign, ...
```

Windows and the view

```
src/client.rs         a window: its kind, its place on the canvas, how it is drawn right now
src/stack.rs          which windows are in view, what lies over what, where each is drawn (`place`)
src/zones.rs          named places on a tag's canvas: saved, gone to, drawn when zoomed out
src/view.rs           panning, zooming, the overview, fitting windows, bookmarks; the animations a frame steps
src/tags.rs           tags: which are in view, going from one to another
src/focus.rs          the keyboard: which window has it, going to the next; its X11 window (which needs X input focus too)
src/placement.rs      where new windows open
src/fullscreen.rs     a window that covers its monitor
src/activation.rs     xdg-activation: who may take the focus
src/maximize.rs       maximizing: filling the view, and going back
src/windowed.rs       fullscreen inside the window
src/layout.rs         tiling layouts as pure maths (area + count + gaps -> rects; unit-tested)
src/tiling.rs         per-tag tiling: when windows are re-placed, floating, the `tile` actions
src/summon.rs         bringing a window here (summon) or starting and hiding it with one key (toggle-app)
src/swallow.rs        a program takes the place of the terminal it was started from
src/widgets.rs        windows that are part of the canvas (`open { widget }`)
src/switcher.rs       going to another window by when it was used (Alt+Tab), with previews
src/hints.rs          jump-hints and `jump`: labels on every window, fuzzy search
src/history.rs        the views you had, for view-back and view-forward
src/dnd.rs            the drag-and-drop icon
src/toplevel_drag.rs  xdg-toplevel-drag: torn-off browser tabs
src/icon.rs           xdg-toplevel-icon
src/xwayland.rs       Xwayland: X11 windows as clients, their menus, where they are told to be, clipboard/primary bridging
```

Drawing

```
src/render.rs             the canvas as a list of render elements (zoom = RescaleRenderElement)
src/deco.rs               decoration shaders: rounded box/ring with gradients, shadow, rounded window content
src/color.rs              what the numbers of a picture mean, and turning them into those of a monitor (unit-tested)
src/icc.rs                ICC profiles of monitors and pictures, as tables for the GPU (unit-tested)
src/color_management.rs   wp-color-management-v1: programs that say what theirs mean
src/backdrop.rs           behind the canvas: the grid on it, and the user's background shader
src/blur.rs               background blur: a pre-pass draws what is behind a window, dual Kawase filter, element under the window
src/background_effect.rs  ext-background-effect: the parts that ask for blur
src/picture.rs            `background-image`: a picture on the canvas
src/ghosts.rs             closed windows and layer surfaces fading out (close-ms)
src/menus.rs              menus of windows and bars, and their looks
src/marks.rs              bars at the edges of the screen for windows outside it
src/tabs.rs               several windows in one frame, with tabs above it
src/titles.rs             titles over windows when zoomed far out
src/notice.rs             messages on the screen: config errors, the key mode
src/text.rs               the font uwc draws its own text with: 5x7 dots, drawn as strokes
src/scale.rs              sharp zoom: preferred render scale per window (fractional scale)
src/frames.rs             which windows are in view, and so get to draw and to keep the screen on
src/timing.rs             how long uwc's own work takes (`uwc msg timing`, slow frames in the log)
src/presentation.rs       frame pacing: presentation-time, fifo, commit-timing
src/sync.rs               explicit sync and dmabuf readiness (commits wait for the GPU)
```

Monitors, bars and captures

```
src/monitors.rs           where the monitors sit, adding and removing them, keeping the pointer on them (maths unit-tested)
src/output_management.rs  zwlr-output-management-v1: heads and apply
src/output_power.rs       zwlr-output-power-management-v1: turning monitors off and on
src/hdr.rs                monitors in HDR mode: what they can, what they are told, and the picture in their numbers
src/backend/signal.rs     telling a monitor so (connector properties)
src/gamma.rs              zwlr-gamma-control-v1: the color ramps night lights set
src/vrr.rs                when a monitor has a variable refresh rate
src/mirror.rs             a monitor that shows what another one shows (projectors)
src/direct.rs             fullscreen pictures that go straight to the monitor (direct scan-out)
src/tearing.rs            wp-tearing-control-v1: when the frames of a game do not wait for the monitor
src/layer.rs              wlr-layer-shell: hit-testing, keyboard interactivity, work area, drawing
src/workspace.rs          ext-workspace-v1 (hand-written: smithay has none)
src/toplevels.rs          wlr-foreign-toplevel-management (the window list for taskbars and shells)
src/sessionlock.rs        ext-session-lock: the lock screen
src/idle.rs               when the screen may go off: inhibitors and activity
src/sandbox.rs            security-context: sandboxed clients and the globals hidden from them
src/capture.rs            drawing into a client's buffer (offscreen render, read back into shm)
src/screencopy.rs         wlr-screencopy: output captures
src/export.rs             hyprland-toplevel-export-v1: window previews
src/watchers.rs           who keeps looking at the screen (`watched` in the state)
src/ext_capture.rs        ext-foreign-toplevel-list and ext-image-copy-capture (portal screen sharing)
src/protocols.rs          protocols no crate has, generated from protocols/*.xml
```

Tests and examples

```
tests/headless/    end-to-end, a file per subject: spawn uwc --headless, connect real wayland clients, drive over IPC
                   (server.rs is the uwc under test, client.rs the client, events.rs what the client hears)
tests/nested.py    drawing and real pointer input: uwc nested in Xvfb, pixels read back
tests/real.py      the same with real programs
tests/share.py     shares the screen through a portal and PipeWire, for the two others
tests/speed.py     how long uwc's own work takes with many windows; compare two builds with --uwc
vendor/smithay/    smithay with a few changes; vendor/README.md says which and why
tests/vm.py        uwc as a real session in QEMU: monitors, input devices, virtual terminals, the video card
examples/          test clients (paint, xpaint, capture), a script for `uwc msg jump`, and configs to start from
shaders/ themes/   shaders and colours for users
flake.nix nix/     the Nix package, the NixOS module (`programs.uwc`) and a test that logs in to a machine with it
```

## The control socket

`$UWC_SOCKET` (`$XDG_RUNTIME_DIR/uwc-<wayland display>.sock`) takes a command per line and answers with one JSON object
per line (`src/protocol.rs`), so `socat - UNIX-CONNECT:$UWC_SOCKET` works as well as `uwc msg`. `uwc msg -p` prints it
to be read.

## Window previews in a shell

uwc speaks the protocols Quickshell uses for live window thumbnails, so an overview, minimap or alt-tab
switcher can show real window contents (the canvas data itself is in `uwc msg state`):

```qml
import Quickshell.Wayland
Repeater {
    model: ToplevelManager.toplevels
    ScreencopyView { required property var modelData; captureSource: modelData; live: true; width: 240; height: 150 }
}
```

`cargo run --example capture -- --title TITLE out.ppm` grabs one window from the command line,
`--output out.ppm` or `--region X Y W H out.ppm` the screen (so does `grim`).

## Differences from uwm

- Ricing goes past fixed effects: borders and the background can be your own GLSL.
- Windows can have their own scale on the canvas, on top of the view's zoom.
- Zoom is sharp: clients re-render at output scale x zoom with fractional scale (uwm stretches, or asks for an
  integer scale), and the renderer draws the bigger buffer at its logical size.
- Zoom is free: smithay draws a list of elements, so a window is a `RescaleRenderElement` around its surface tree.
  uwm needs `zoomtree()` to rewrite every scene node every frame.
- The pointer is kept in canvas coordinates as far as clients are concerned (the seat's location is canvas px, the
  focus origin is the surface's canvas position), so zoom needs no special casing in surface hit-testing.
- The `kdl` crate was tried and dropped: it rejects `vars { accent "#fff" }` (no `;` before the brace), which uwm
  configs use. `src/kdl.rs` accepts what uwm's parser does, and more nodes on a line after a `}`.
- The environment variables are called `UWC_CONFIG` and `UWC_SOCKET`.
