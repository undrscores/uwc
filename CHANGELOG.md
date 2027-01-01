# Changes

## 0.1.0-alpha (not released yet)

The first release: a Wayland compositor with an infinite canvas, for people who like to try things and can log in
another way when it fails.

### What it is

- **A canvas instead of a screen.** Every tag has its own endless plane. You pan with a trackpad, the mouse or keys,
  zoom out to see everything, and programs are drawn sharp at the zoom you stop at. Zones and bookmarks bring you back
  to places.
- **A pinch for the program** where you want it: `client-pinch true` in a window rule lets a viewer or browser zoom
  what it shows, while the pinch zooms the canvas everywhere else.
- **Windows float**, and lie together when you want: tiling layouts per tag, snapping, groups that move and resize as
  one, tabs, pinned windows, dialogs over their window.
- **Everything is configurable** in one KDL file, read again when it is saved: keys, gestures, rules per window,
  borders, shadows, blur, shaders, pictures on the canvas. A mistake says where it is, and what ran before stays.
- **Scriptable**: `uwc msg` sends commands and follows the state, one JSON line at a time.
- **For games**: direct scan-out, variable refresh rate, tearing, HDR, pointer lock, Xwayland.
- **For NixOS** a flake with a package and a module; elsewhere it is built with cargo. [INSTALL.md](INSTALL.md) has
  both.

[oblong](https://github.com/undrscores/oblong) is the shell that belongs with it: a bar, launcher, notifications, lock
screen and settings window. Waybar, fuzzel, mako, swaylock and other programs for wlroots compositors work too.

### Known limits

What it was not tried on. All of this passes its tests, in a virtual machine or with simulated input:

- **It has been in daily use on one computer**: NVIDIA, one monitor, NixOS. AMD, Intel, aarch64 and a laptop have not
  been tried.
- **Several real monitors, several real video cards and mirroring** have not been tried.
- **HDR, ICC profiles, variable refresh rate and night light** have only been measured with programs, not seen on a
  monitor. A game that **tears**, or that goes **straight to the monitor**, has not been seen either.
- **Touchscreens and drawing tablets** have only been simulated.
- **Real programs**: a list of them is tested or was tried by hand ([docs/STATUS.md](docs/STATUS.md)), nested in
  another display. Steam and its games, Discord and Quickshell are not among them, and no app from Flathub was tried.

What it does not do, or not well:

- **Sharing the screen goes through main memory** unless `capture-dmabuf true` is set, which costs work at high
  resolutions and refresh rates. If the driver refuses the faster way, uwc goes on in the old one.
- **On NVIDIA**: driver 560 or newer and kernel modesetting are needed ([docs/NVIDIA.md](docs/NVIDIA.md)). Tearing
  needs Linux 6.8.
- **An update of uwc counts after the next login**: it cannot be replaced while it runs. Windows come back to their
  places, but programs are not started again.
- **X11 programs** see each other's windows and keys, as always, and Xwayland is on unless you turn it off.
- **Any program that is not in a sandbox can do anything uwc offers**, taking pictures of the screen included.
  [docs/SECURITY.md](docs/SECURITY.md) has the details.
- **No title bars** with buttons, no bar or launcher of its own.
- **The config and the IPC may change** before 1.0. `protocol` in the state goes up when the IPC does; it is 9 now.

### If it fails

Ctrl+Alt+F3 gives another console, also when the screen is locked. `uwc doctor` says what is missing on your computer,
`~/.local/state/uwc.log` what went wrong. [CONTRIBUTING.md](CONTRIBUTING.md) says what to put in a report.
