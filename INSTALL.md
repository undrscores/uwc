# Installing uwc

uwc is a Wayland compositor: you start it from a display manager or a TTY. Run inside another Wayland or X11
session it opens as a window, which is for trying it out. There is a package for [NixOS](#nixos); everywhere else,
for now, [build it from source](#build-from-source).

Afterwards: [first start](#first-start), [config and startup](#config-and-startup),
[screen sharing](#screen-sharing), [troubleshooting](#troubleshooting).

> **Status.** The real-hardware backend (`--backend udev`, what a session uses) has been run on NVIDIA hardware by its
> author, but on little else. Expect rough edges on other setups, and keep another way to log in (a second TTY, or your
> current session) until you have seen it work. "Troubleshooting" says what to send when it fails.

## NixOS

This repository has a package and a module. `programs.uwc.enable` installs uwc and puts it in the list of your login
screen, with what a session needs: graphics, sound, Xwayland, screen sharing, a PAM service for swaylock, and the
programs that the default key binds start (`programs.uwc.extraPackages`: foot, grim, playerctl, brightnessctl).

With flakes:

```nix
# flake.nix
{
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";
  inputs.uwc.url = "github:undrscores/uwc";
  inputs.uwc.inputs.nixpkgs.follows = "nixpkgs";

  outputs = { nixpkgs, uwc, ... }: {
    nixosConfigurations.HOSTNAME = nixpkgs.lib.nixosSystem {
      modules = [ ./configuration.nix uwc.nixosModules.default { programs.uwc.enable = true; } ];
    };
  };
}
```

Without them, in `configuration.nix`:

```nix
{ config, pkgs, ... }:
let
  uwc = builtins.fetchGit { url = "https://github.com/undrscores/uwc"; ref = "main"; };
in
{
  imports = [ ./hardware-configuration.nix (import "${uwc}/nix/module.nix" uwc) ];
  programs.uwc.enable = true;
}
```

uwc alone is a canvas and windows. A bar, launcher, notifications, lock screen and login screen for it are in
[oblong](https://github.com/undrscores/oblong#nixos), which has a module too, and brings the uwc it was tested with.

Your config can be in there as well, instead of in your home directory or under it (what you have in
`~/.config/uwc/config.kdl` goes over it). A mistake in it stops the build, and a uwc that runs takes it over at once:

```nix
programs.uwc.config = ''
  monitor "DP-1" { mode 3440 1440 175; }
  binds defaults=true { Mod+T { spawn "kitty"; } }
'';
```

Then `sudo nixos-rebuild switch`, which builds uwc (a few minutes), and log in again. To update:

```sh
nix flake update uwc && sudo nixos-rebuild switch --flake .    # with flakes, where your flake.nix is
sudo nixos-rebuild switch --option tarball-ttl 0               # without (else Nix may use what it fetched an hour ago)
```

The uwc that runs is the old one until you log out and in: `uwc --version` is the installed one,
`uwc msg state | grep -o '"version":"[^"]*"'` the one that runs.

NVIDIA needs `hardware.nvidia.modesetting.enable = true;`; see [docs/NVIDIA.md](docs/NVIDIA.md). `nix run
github:undrscores/uwc` tries uwc as a window in the session you are in; on another distro than NixOS that needs
[nixGL](https://github.com/nix-community/nixGL), as Nix programs do not find the video driver there.

## Build from source

You need:

- **Rust 1.88 or newer** (`rustup` is the easy way: <https://rustup.rs>; distro packages are often older).
- **A C toolchain and `pkg-config`.**
- **Development packages** for libxkbcommon, libinput, libudev, libgbm (Mesa), libseat, libEGL, libGLES and libdrm.
  EGL and GLES are opened at run time, so the *runtime* Mesa (or vendor GL) packages must be installed too.
- Optional: `Xwayland` (X11 apps), `xdg-desktop-portal-wlr` and `xdg-desktop-portal-gtk` (screen sharing), a bar and a
  notification daemon.

Package names (Debian/Ubuntu is what the author builds with; the others are the same libraries under their usual
names and were **not tried**):

```sh
# Debian / Ubuntu
sudo apt install build-essential pkg-config libwayland-dev libxkbcommon-dev libxkbcommon-x11-0 libinput-dev \
    libudev-dev libgbm-dev libseat-dev libegl-dev libgles-dev libdrm-dev

# Fedora
sudo dnf install gcc pkgconf-pkg-config wayland-devel libxkbcommon-devel libinput-devel systemd-devel \
    mesa-libgbm-devel libseat-devel mesa-libEGL-devel mesa-libGLES-devel libdrm-devel

# Arch
sudo pacman -S --needed base-devel pkgconf wayland libxkbcommon libinput systemd-libs mesa libdrm seatd

# openSUSE
sudo zypper install gcc pkgconf-pkg-config wayland-devel libxkbcommon-devel libinput-devel libudev-devel \
    Mesa-libgbm-devel libseat-devel Mesa-libEGL-devel Mesa-libGLESv2-devel libdrm-devel

# Void
sudo xbps-install base-devel pkg-config wayland-devel libxkbcommon-devel libinput-devel eudev-devel \
    MesaLib-devel seatd-devel libdrm-devel
```

Build and install. The Makefile builds with cargo and installs the binary, the session script, the display-manager
entry, the portal config, completions for bash, zsh and fish, and `config.def.kdl`, the themes and the example
shaders under `share/uwc`:

```sh
git clone https://github.com/undrscores/uwc
cd uwc
make                         # cargo build --release, as your user
sudo make install PREFIX=/usr
```

`PREFIX` defaults to `/usr/local`, but many display managers only read `/usr/share/wayland-sessions`, so use
`PREFIX=/usr` (or copy `uwc.desktop` there by hand). `sudo make uninstall PREFIX=/usr` removes what `install` put down.

You do not have to install to try it:

- Inside a Wayland or X11 session: `cargo run -- -s foot` starts uwc as a window and runs `foot` in it.
- On a TTY: `target/release/uwc --backend udev` starts a real session. `uwc-session` (the installed script) also
  logs to `~/.local/state/uwc.log` and runs your startup script.

Seat access: logind (systemd or elogind) hands it to a login session on a TTY or from a display manager. With seatd,
run `seatd` and be in its group (`seat` or `_seatd`, depending on the distro).

## First start

Before the first real session, run `uwc doctor`. It checks the seat, the GPU and driver (including the NVIDIA
settings), input devices, the libraries uwc opens, Xwayland and the portals, and says what to do about each problem;
it exits non-zero if something would stop a session from starting.

1. Switch to a free TTY (Ctrl+Alt+F3), log in and run `uwc-session`, or choose "uwc" in your display manager.
2. You get an empty canvas with no bar. Mod is the Super key; Mod+Return (or Mod+T) opens a terminal: the one $TERMINAL
   names, or the first of the usual ones that is installed. Without any, uwc says so on the screen. Mod+F1 shows the other binds; they are in `config.def.kdl` (installed as
   `share/uwc/config.def.kdl`, e.g. in `/usr`, on NixOS in `/run/current-system/sw`). Ctrl+Alt+Backspace quits,
   Ctrl+Alt+F1..F12 switch VTs.
3. If the screen stays black or it exits at once, the reason is in `~/.local/state/uwc.log` (the run before is in
   `uwc.log.old`).

## Config and startup

- `~/.config/uwc/config.kdl` is read when present and reloaded when you save it; a file only needs what it changes.
  `config.def.kdl` is the built-in default and documents every option. `uwc -t` checks a config and exits. One for
  everybody who uses the computer goes in `/etc/xdg/uwc/config.kdl` (or another of `$XDG_CONFIG_DIRS`): yours goes over it.
- Your own keys go in `binds defaults=true { Mod+T { spawn "kitty"; } }`: the keys it names change, the other default
  binds stay (`Mod+G { none; }` takes one away). A plain `binds { ... }` **replaces** them all.
- `~/.config/uwc/startup`, if executable, runs once the compositor is up: start your bar, notification daemon,
  wallpaper and idle daemon from it. For example:

  ```sh
  #!/bin/sh
  waybar &
  mako &
  exec foot
  ```

  What it left running is ended when you log out, unless it went its own way with `setsid` or systemd.
  [oblong](https://github.com/undrscores/oblong), the shell made for uwc, is all of those in one program.

  A `startup { spawn "waybar" }` section in the config does the same, and `environment { }` sets variables for the
  programs uwc starts.

- `uwc msg state`, `uwc msg subscribe` and `uwc msg --help` talk to the running compositor.

## Screen sharing

Browsers, OBS and video-call apps share the screen through xdg-desktop-portal. Install `xdg-desktop-portal`,
`xdg-desktop-portal-wlr` and `xdg-desktop-portal-gtk`; `uwc-portals.conf` (installed with uwc, to
`share/xdg-desktop-portal/`) selects the wlr backend for ScreenCast and Screenshot. The session script imports
`WAYLAND_DISPLAY` and `XDG_CURRENT_DESKTOP=uwc` into D-Bus and systemd so the portals see the session, and starts
`uwc-session.service`, without which newer portals do not start (services you enabled for `graphical-session.target`
start with it too: leave those out of your startup script). `grim` works with no portal.

The portal has other programs ask which monitor or window it is to be: `slurp` for a monitor, or, when a window is
possible too, a menu program (`wmenu`, `wofi`, `rofi`, `bemenu`, `mew` or `fuzzel`). **When it finds none, nothing is
shared.** `chooser_type` and `chooser_cmd` in `~/.config/xdg-desktop-portal-wlr/config` name another one (`man 5
xdg-desktop-portal-wlr`); [oblong](https://github.com/undrscores/oblong) has a list of its own for it. On NixOS
`programs.uwc.enable` sets this up: click on the monitor to share, or choose from oblong's list if that is there.

Sharing goes through shared memory: fine for a window or one monitor, heavier at high resolutions.
`capture-dmabuf true` lets the pictures stay on the GPU instead; that is not the default because nobody has tried it on
a real one. (With xdg-desktop-portal-wlr before 0.8 it is offered anyway, as that shares nothing without.)

## Shortcuts for programs in the background

Push-to-talk in a call, or the record key of OBS while you play: `global-shortcut` and `send-key` in `config.def.kdl`.
Programs that ask for global shortcuts through the portal (Chromium, Electron) need `xdg-desktop-portal-hyprland`
installed too; the only portal for wlroots-style compositors that has them. `uwc-portals.conf` uses it for that and
nothing else. Start the program, let it ask for its shortcuts, and look with `uwc msg shortcuts` for what to bind.

## Troubleshooting

- **Whatever it is:** start with `uwc doctor`.
- **Black screen or exits at once:** read `~/.local/state/uwc.log`; `RUST_LOG=debug uwc-session` logs more.
- **Cannot open a session or seat:** you are not on a logind or seatd session. Log in on a real TTY (not over ssh) and,
  with seatd, join its group.
- **NVIDIA:** the driver needs `nvidia_drm.modeset=1`; uwc refuses to start without it and says how to fix it. Driver 560
  or newer for explicit sync. docs/NVIDIA.md has the details.
- **A monitor on another video card stays black or is slow:** `render-device` in the config chooses the card that
  draws: take the one your main monitor is on. For drivers that go wrong sharing a picture, `UWC_GPU_COPY=memory` in
  uwc's environment sends it through main memory.
- **Reporting a failure:** attach what `uwc --version` and `uwc doctor` say, `~/.local/state/uwc.log` and `uwc.log.old`, your GPU and
  driver, and whether it was started from a TTY or a display manager.
