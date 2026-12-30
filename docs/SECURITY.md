# Security model

uwc is a single-user desktop compositor. This page says what it trusts, what it defends against, and what it
does not. Report problems privately to the repository owner rather than in a public issue.

## Trust boundaries

- **Wayland clients on the normal socket are not sandboxed from each other.** Any program that can connect to the
  Wayland socket (it lives in your private `$XDG_RUNTIME_DIR`) can use every protocol uwc offers, including the
  privileged ones: screen and window capture (wlr-screencopy, ext-image-copy-capture, hyprland-toplevel-export),
  reading and setting the clipboard (data-control), typing and clicking for you (virtual keyboard and pointer),
  becoming the input method, locking the session (ext-session-lock), changing outputs (output-management, power
  management), and taking the keyboard with a layer surface or a shortcuts inhibitor. This matches the other
  wlroots-style compositors. Treat "can reach the socket" as "is you".
- **`hide-from-capture` is against accidents, not against programs.** It keeps a window out of what every capture
  protocol hands out, so it is black in a shared screen or a recording. A program on the normal socket can still read
  the clipboard, the window's title, or turn the option off over the control socket.
- **Sandboxed apps get a restricted socket** (`wp_security_context_v1`: Flatpak, bubblewrap setups, anything that
  speaks it). A client that connected through one is not shown the privileged globals at all: layer shell, screencopy,
  both image-capture families and the toplevel lists and export, virtual keyboard and pointer, input methods, data
  control, global shortcuts, session lock, output, power and gamma management, workspaces, and security-context itself.
  It keeps what an ordinary app needs (xdg-shell, seat, clipboard and drag and drop through the data device, dmabuf,
  ...). `tests/headless/` checks the list. A **new privileged global must hide itself from sandboxed clients** (a
  smithay filter, or `can_view` on the `GlobalDispatch`, with `sandbox::is_sandboxed`). Not hidden, because
  they are not dangerous enough to break apps for: idle-notify, xdg-activation, pointer constraints, shortcuts
  inhibit. Screen sharing for a sandboxed app goes through the portal, which runs outside the sandbox.
- **The control socket** (`$XDG_RUNTIME_DIR/uwc-*.sock`, mode 0600 in a private directory) can move, resize and
  close windows and change options. It cannot run programs: hooks and key binds come from the config file only,
  `action` refuses the ones that start something or send a key to a window, and the commands that simulate a pen, a
  finger or a key need `UWC_DEBUG_INPUT=1` in uwc's environment. Anything that can write your config can run commands
  as you, as with any compositor.
- **Xwayland** is started through smithay with no extra authority setup, so the X server's own defaults apply (I have
  not verified what they allow other local users). X11 clients can read each other's windows and keystrokes, as
  always under X. Turn it off (`xwayland false`) if you do not need X11 apps.
- **Window titles and app-ids belong to the apps.** They reach scripts through the IPC and the hook environment.
  Quote them (`"$UWC_TITLE"`), never `eval` them. `uwc msg` refuses newlines in its arguments so a title cannot
  smuggle in a second command.

## What uwc defends against

- A client that sends hostile numbers (huge sizes, margins, offsets, strides) must not crash or corrupt uwc.
  Layer surface numbers are clamped; capture buffers are checked with overflow-safe arithmetic; X11 requests are
  clamped; IPC numbers are bounded; IPC lines are capped; configs nest at most 32 blocks deep. `tests/headless/`
  runs hostile clients and IPC input, and every test fails if uwc logged a panic.
- A lock screen cannot trap you: VT switching (Ctrl+Alt+F1..F12) works while the session is locked and while a
  client holds the shortcuts; every other bind is off.
- Files that name your windows (the session file, the log written by `uwc-session`) are created for you alone.

## Known limits

- A panic inside a Wayland protocol handler is caught like any other (see docs/STATUS.md); three in ten seconds end
  the session, with the session file saved.
- `cargo audit` runs by itself every week and when Cargo.lock changes; run it before a release too. (December 2026:
  nothing known to be vulnerable; `cgmath`, which smithay uses, is no longer maintained and has an unsound
  `swap_columns`, which nothing here calls.)
- Flatpak gives its apps the restricted socket since 1.16 only; before that (Ubuntu 24.04 has 1.14) they are on the
  ordinary one. An app that uses X11 (`--socket=x11`) is on Xwayland's, where programs can read each other.
  `tests/real.py flatpak` checks a real sandbox, with an app of our own: no app of Flathub was tried.
