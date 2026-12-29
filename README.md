# uwc

**uwc** is a Wayland compositor with an infinite 2D canvas, written in Rust on [smithay](https://github.com/Smithay/smithay).
Windows float at any position on an unbounded canvas, the screen is a camera you pan and zoom, and dwm-style tags give
each of nine workspaces its own canvas and view. It is built to be configured: looks and behaviour live in a KDL
config file, not in code.

It is the Rust rewrite of [uwm](https://github.com/undrscores/uwm) (C, wlroots), with the same ideas, config syntax and
IPC, improved where uwm was awkward.

> **Early software.** Tested with headless and nested runs and on real NVIDIA hardware by its author, not yet widely.
> Screen capture into GPU memory (`capture-dmabuf`), drawing tablets, several monitors and several video cards work in a
> virtual machine but are untried on real hardware; keep another way to log in.
> See [docs/STATUS.md](docs/STATUS.md).

## Features

- **Infinite canvas.** Pan, zoom about the pointer, overview, fit/center, viewport bookmarks, back and forward through
  the views you had. Zoom is sharp: clients re-render at the zoomed size instead of being stretched. Panning never
  resizes or refocuses a window.
- **Tags, not just workspaces.** Nine tags, each with its own canvas, viewport and zoom, and a name, layout, colour and
  wallpaper shader or a picture on the canvas if you like; view, toggle and send windows to any combination.
- **Everything floats.** Windows open in the nearest free spot, snap to the edges and centres of their neighbours with
  guide lines, and move in groups. They can have their own scale on the canvas, be pinned to the screen, kept above the
  others, maximized, minimized to a scratchpad, or go fullscreen (also inside their own window). Tiling is opt-in per
  tag (master-stack, dwindle, spiral, columns, an endless row, monocle), or a one-off "tidy up".
- **Find any window.** `Mod+/` labels every window and jumps to the one you type; `Alt+Tab` goes through the ones you
  used last, with live previews; zoomed out, windows show their titles in readable letters; marks at the screen edges
  point to what is outside; one key can start a program, bring its window to you or hide it (`toggle-app`); `uwc msg
  jump firefox` fuzzy-finds by app-id and title on any tag, and `examples/uwc-jump` does it from a launcher.
- **Rice it.** Rounded corners, gradient borders, shadows, focus glow, background blur, opacity and dimming, animations
  (open, close, move, tag switch, eased pan and zoom, bars and launchers, touchpad momentum, a spring if you want it),
  and your own GLSL for borders and the background. Rules for windows, bars and launchers, `include`, `vars`, themes
  and live reload; mistakes in the config are shown on the screen, and what is right is used. No client-side decorations
  and no built-in bar: bring your own.
- **Input.** Keyboard (key modes, binds on release or on a tap of Super alone, `Mod+F1` lists them all), mouse
  (Mod+drag move, resize and pan, wheel and side-button binds), touchpad gestures (configurable in `gestures { }`:
  3-finger swipe pans with momentum, 4-finger swipe focuses a neighbour, 2-finger pinch zooms; the rest go to the app),
  touchscreens, drawing tablets (pressure and tilt), XKB layouts and libinput settings per device; pointer constraints
  for games; input methods (fcitx5 and friends); global shortcuts (push-to-talk in a call while you play).
- **Multiple monitors** on one shared canvas, with a view per monitor, output management (wdisplays, kanshi), mirroring
  (a projector that shows the laptop's screen), variable refresh rate, tearing for games that ask for it, HDR,
  colour management (ICC profiles too), and night lights (gammastep, wlsunset).
- **Plays well with the rest of the desktop.** layer-shell bars and launchers, foreign-toplevel and ext-workspace for
  taskbars, Quickshell window previews, screen capture and portal screen sharing (a rule keeps a window out of it),
  session lock, idle notify and inhibit, clipboard managers, virtual keyboard and pointer, torn-off browser tabs, X11
  windows on the canvas like any other.
- **ushell.** The Quickshell desktop shell made for uwc (bar, launcher, notifications, lock, display settings, canvas
  map): it reads uwc's IPC, follows its views and tiling, drives its display commands (`mode`, `scale`, `dpms`) and
  paints uwc's window colours from its own theme. Start it from `examples/startup-ushell`.
- **Hot corners.** Any action when the pointer rests in a screen corner or edge.
- **Scriptable.** A control socket (`uwc msg`, with completions for bash, zsh and fish) speaks one JSON object per line:
  state, subscribe, get/set options, move and focus windows, pan and zoom, and `action` for anything a key bind can do.
  `hooks { }` runs a command on window open, close, focus, tag change, urgency, a closed lid or tablet mode.
- **Doesn't fall over.** `uwc doctor` checks your seat, GPU and libraries before the first run; a bug in the IPC, input or
  drawing code is logged and survived instead of taking every window down.
- **Session restore.** Window positions, sizes, tags and views come back when the apps do.

## Installation

On NixOS this repository is a flake with a module (`programs.uwc.enable`); on other distros uwc is built from source.
**[INSTALL.md](INSTALL.md)** has both, the dependencies for each distro, first-start steps and troubleshooting. In
short, from a checkout:

```sh
make && sudo make install PREFIX=/usr
```

Then pick "uwc" in your display manager, or run `uwc-session` on a TTY. uwc needs seat access (logind, or seatd with
your user in its group). To try it without logging out, run `cargo run -- -s foot` inside an existing Wayland or X11
session: uwc opens as a window.

## Quick start

`Mod` is the Super key. `uwc` ships a default config and a terminal is the first thing you want:

| Keys | Action |
|---|---|
| `Mod+Return`, `Mod+T` | open `foot` |
| `Mod+Q` | close window |
| `Mod+H/J/K/L` | focus left/down/up/right |
| `Mod+Shift+H/J/K/L` | move the window; `Mod+Ctrl+H/J/K/L` resize it |
| `Mod+Alt+H/J/K/L` | pan the view |
| `Mod+O` | overview: fit every window on the screen |
| `Mod+/` | jump: label every window, type a label to go there |
| `Mod+minus`, `Mod+equal`, `Mod+Shift+0` | zoom out, zoom in, reset zoom |
| `Mod+1..9` | view tag; `Mod+Shift+1..9` send the window to a tag; `Mod+Ctrl+1..9` toggle a tag |
| `Mod+E`, `Mod+Shift+Space` | fullscreen, pin to the screen |
| `Mod+drag` | move (left button), pan (middle), resize (right); drag empty canvas to pan |
| `Mod+scroll` | zoom |
| `Ctrl+Alt+Backspace` | quit |

Every bind is in [`config.def.kdl`](config.def.kdl), which is also the documentation of every option.

## Configuration

uwc reads `~/.config/uwc/config.kdl` (or `-c FILE`, or `$UWC_CONFIG`) and reloads it when you save. The file only
needs what you change:

```kdl
options {
    corner-radius 10
    focus-gradient "#7aa2f7" "#bb9af7"
    shadow-size 24
}

rule {
    match app-id="mpv"
    open { fullscreen }
}
```

- Themes ship in [`themes/`](themes): `include "/usr/share/uwc/themes/nord.kdl"` before your own options.
- Your own shaders are documented in `config.def.kdl`, with examples in [`shaders/`](shaders).
- Start your bar, notification daemon and wallpaper from an executable `~/.config/uwc/startup`.
- `uwc -t` checks a config. `uwc msg` talks to the running compositor: `uwc msg state`, `uwc msg subscribe`,
  `uwc msg set focus-color "#ff8800"`; `uwc msg --help` lists every command.

## Documentation

- [INSTALL.md](INSTALL.md): installing, first start, startup script, screen sharing, troubleshooting
- [docs/STATUS.md](docs/STATUS.md): what works, what is untested, the roadmap
- [docs/NVIDIA.md](docs/NVIDIA.md): kernel and driver requirements
- [docs/SECURITY.md](docs/SECURITY.md): what uwc trusts and what it defends against
- [docs/HACKING.md](docs/HACKING.md): building and testing, source layout, coming from uwm
- [config.def.kdl](config.def.kdl): the default config and every option

## Contributing

`cargo build` and `cargo clippy --all-targets` stay warning-free, `cargo fmt` is run, and `cargo test` passes (it starts
a headless uwc and real Wayland clients). Read [docs/HACKING.md](docs/HACKING.md) and [CLAUDE.md](CLAUDE.md) first.
Bug reports: include `~/.local/state/uwc.log`, your GPU and driver.

## License

MIT.
