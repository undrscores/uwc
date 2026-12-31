# uwc

<img src="uwc.svg" width="96" alt="">

A configurable Wayland compositor with an infinite 2D canvas, written in Rust on
[Smithay](https://github.com/Smithay/smithay).

![A canvas at 79% with two named zones and terminals in them; the bar is oblong](docs/uwc.png)

uwc combines floating window placement with dwm-style tags. Each tag has its own canvas, viewport, zoom, layout and
appearance. The Rust implementation is a rewrite of [uwm](https://github.com/undrscores/uwm), with a compatible starting
point for configuration and IPC rather than an exact compatibility requirement.

> [!WARNING]
> uwc is early software. Test unfamiliar systems in a nested session or keep another way to log in. The support status
> and hardware caveats are recorded in [docs/STATUS.md](docs/STATUS.md).

## Highlights

- **Infinite canvas:** pan and zoom freely, inspect the whole view with overview mode, and keep separate viewport state
  for every tag.
- **Flexible windows:** everything floats by default, with optional tiling layouts, snapping, groups, pins,
  scratchpads, maximize and fullscreen.
- **Desktop protocols:** Wayland clients, XWayland, layer-shell, screen capture and portal sharing, input methods,
  virtual pointers and keyboards, foreign toplevels and workspace protocols.
- **Per-window and per-tag rules:** match applications, set window behavior and decoration, and switch layouts or
  appearances independently.
- **Configurable rendering:** rounded corners, borders, shadows, gradients, blur, opacity, animations and custom GLSL
  shaders.
- **Modern input:** keyboard modes, mouse and touchpad gestures, touchscreens, drawing tablets, XKB layouts, libinput
  settings and pointer constraints.
- **Multiple monitors:** independent output modes and scales, shared-canvas views, mirroring, HDR, ICC color profiles,
  variable refresh rate and tearing support.
- **Scriptable desktop:** JSON-line IPC through `uwc msg`, state subscriptions, shell completions, window actions,
  hooks and session restore.

The built-in key bindings are in [`config.def.kdl`](config.def.kdl), including the default Super-key bindings and
window-navigation commands.

## oblong

[oblong](https://github.com/undrscores/oblong) is the desktop shell made for uwc: a bar with a small map of the canvas,
a launcher that also finds windows and zones, wallpapers for every tag or for one, notifications, screenshots, a lock
and a login screen, and a settings window for both. It is optional: uwc runs without it.

## Status

Check [docs/STATUS.md](docs/STATUS.md) before relying on uwc for a real session. It distinguishes tested behavior
from unverified hardware and tracks the roadmap.

Real sessions use the udev backend and require access to a seat, graphics devices and the system input stack.
[docs/NVIDIA.md](docs/NVIDIA.md) covers NVIDIA-specific kernel and driver requirements.

What to know before you start:

- [CHANGELOG.md](CHANGELOG.md) has all known limits in one place. The main ones:
- It has been a daily session on one NVIDIA computer with one monitor. AMD and Intel cards, several real monitors, drawing
  tablets and touchscreens are tested in a virtual machine or with simulated input only.
- HDR and ICC profiles are new, and measured with a program, not on a monitor.
- OBS and portals share the screen through main memory by default (`capture-dmabuf "auto"`), which is heavier at high
  resolutions.
- There is no bar, launcher or lock screen in uwc itself: [oblong](https://github.com/undrscores/oblong) is the shell made for
  it, and Waybar, fuzzel, swaylock and the like work too.
- No client-side decorations: windows get uwc's border, not a title bar with buttons of their own.

### Coming from uwm

uwm's config loads as it is, with the same names for options and actions, and the state over IPC has the same shape. What
is different: window rules (`rule { match ...; open { ... } }`, with patterns and the state of the window), binds on top of
the default ones (`binds defaults=true`), sharp zoom, tiling layouts that you turn on for a tag, `UWC_CONFIG` and
`UWC_SOCKET` instead of `UWM_...`. [docs/HACKING.md](docs/HACKING.md#differences-from-uwm) has the reasons.

## Install

The complete, distro-specific instructions are in [INSTALL.md](INSTALL.md).

### NixOS

This repository is a Nix flake and includes a NixOS module:

```nix
inputs.uwc.url = "github:undrscores/uwc";
inputs.uwc.inputs.nixpkgs.follows = "nixpkgs";

# Add uwc.nixosModules.default to your NixOS modules, then:
programs.uwc.enable = true;
```

Build or try the package directly:

```sh
nix build
nix run github:undrscores/uwc
```

### Build from source

Install the native build dependencies, then build and install:

```sh
make
sudo make install PREFIX=/usr
```

For a dependency list and distro package names, see [INSTALL.md](INSTALL.md).

You can try uwc as a window inside an existing Wayland or X11 session:

```sh
cargo run -- -s foot
```

On a TTY, start the real-session backend through the installed session script:

```sh
uwc-session
```

## Quick start

`Mod` means the Super key:

| Binding | Action |
| --- | --- |
| `Mod+Return` or `Mod+T` | open the default terminal |
| `Mod+Q` | close the focused window |
| `Mod+H/J/K/L` | focus left/down/up/right |
| `Mod+Shift+H/J/K/L` | move the focused window |
| `Mod+Ctrl+H/J/K/L` | resize the focused window |
| `Mod+Alt+H/J/K/L` | pan the viewport |
| `Mod+O` | overview |
| `Mod+/` | label and jump to a window |
| `Mod+minus` / `Mod+equal` | zoom out / in |
| `Mod+Z` | turn zooming off, so everything stays at 100%, or on again |
| `Mod+1` through `Mod+9` | view a tag |
| `Mod+Shift+1` through `Mod+Shift+9` | send the focused window to a tag |
| `Mod+E` | fullscreen |
| `Mod+Shift+Space` | pin to the screen |
| `Ctrl+Alt+Backspace` | quit |

## Configuration

uwc reads `~/.config/uwc/config.kdl`, or a file selected with `-c` or `$UWC_CONFIG`. Saving the file reloads the
configuration.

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

Check a configuration without starting a compositor:

```sh
uwc -t -c ~/.config/uwc/config.kdl
```

Useful configuration and integration locations:

- [`config.def.kdl`](config.def.kdl): default configuration and complete option reference
- [`examples/configs/`](examples/configs): three to start from: only the canvas, tiling, and everything that shines
- [`themes/`](themes): built-in themes
- [`shaders/`](shaders): example border and background shaders
- `~/.config/uwc/startup`: executable startup script for bars, portals, wallpapers and applications
- [`examples/`](examples): test clients and scripts

Control a running session through IPC:

```sh
uwc msg state
uwc msg subscribe
uwc msg set focus-color "#ff8800"
uwc msg --help
```

## Documentation

- [INSTALL.md](INSTALL.md): installation, first start and troubleshooting
- [docs/STATUS.md](docs/STATUS.md): supported features and known gaps
- [CHANGELOG.md](CHANGELOG.md): what is in a release, and its known limits
- [docs/NVIDIA.md](docs/NVIDIA.md): NVIDIA requirements
- [docs/HACKING.md](docs/HACKING.md): development, testing and project layout
- [docs/SECURITY.md](docs/SECURITY.md): trust boundaries and security model
- [CONTRIBUTING.md](CONTRIBUTING.md): reporting bugs and sending changes

## Development

Run the warning-free build and focused test suite with:

```sh
cargo fmt --all -- --check
cargo build
cargo clippy --all-targets
cargo test
make check-all
```

Read [docs/HACKING.md](docs/HACKING.md) before changing rendering, input, backend or test code.

## License

[MIT](LICENSE)
