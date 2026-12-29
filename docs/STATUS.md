# Status

What works, what is untested, and what is next. Back to the [README](../README.md).

## What works

`cargo test` covers it, `tests/nested.py` the drawing (nested under Xvfb, pixels read back) and `tests/real.py` real
programs, and `tests/vm.py` a real session (DRM, libinput, seatd) in a virtual machine with two monitors. The author has
run the udev backend, NVIDIA and input devices on real hardware; where a row says less than "done", that part is not
proven.

### The canvas and the view

| What | State |
|---|---|
| Canvas, viewport, zoom (about the pointer), pan, overview, fit/center; views and windows stay within 100 million px of the middle | done |
| Eased view moves: pan keys, zoom (scroll, keys, reset, IPC `zoom`; about the pointer or the given point), center/fit, reveal, bookmarks, `home` and IPC `pan`/`panto` glide to their target over `view-ms` (0 = jump), built on frame callbacks with exponential smoothing so a new target mid-move just bends the path; dragging stays instant; IPC reports the target and `view_moving` | done |
| Sharp zoom: windows are asked (fractional-scale-v1, viewporter, wl_surface v6 preferred buffer scale) to render at output scale x zoom once the zoom settles, so zooming in shows real detail; bounded by `zoom-render-scale-min`/`-max` | done |
| Gestures (`gestures { }` in the config, uwm's defaults): a three-finger swipe pans the view (coasting on release), a four-finger swipe focuses the neighbouring window in its direction, a two-finger pinch zooms; a pinch reported with a swipe-bound finger count is treated as that swipe (libinput does this on the Magic Trackpad); unbound gestures are forwarded to the client under the pointer (zwp-pointer-gestures-v1, e.g. a browser's pinch) | done |
| Momentum: let go of a three-finger swipe or a touch drag while moving and the view glides on (`pan-momentum-ms`, IPC `fling VX VY`) | done |
| Edge pan: dragging a window against a screen edge pans the view that way with the window under the pointer (`edge-pan-size`, `edge-pan-speed`) | done |
| Viewport bookmarks: 9 per tag, `bookmark-save` / `bookmark-goto` (Mod+Alt+[Shift+]1..9), IPC `bookmark save\|goto N`, listed per tag in the snapshot | done |
| Back and forward through the views and tags you had (history.rs): `view-back`, `view-forward` (Mod+[ and ], Mod with the side buttons of a mouse), IPC `back`, `forward`; only views that were still for `view-history-ms` count | done |
| Marks at the edges of the screen for windows outside it (marks.rs, `offscreen-marks`): where each would come in, in its border color, fainter with the distance; windows that want attention always at full strength | done |
| Titles over windows when zoomed out further than `title-below-zoom` (titles.rs), in letters that do not shrink along (`title-scale`), in the middle of what is on the screen | done |
| A picture on the canvas (picture.rs): `background-image` (PNG, JPEG), global or per tag, tiled over the canvas, once, or filling the monitor; `background-image-scale`, `background-image-parallax`; read in a thread, smooth when zoomed out, another one fades over, reloaded when the file changes | done |
| Hot zones: `hot-zones { top-left { action; } ... left { } }` runs any bind action when the pointer rests (`hot-zone-delay-ms`) in a screen corner or edge (`hot-zone-size` deep, once per visit, not during a drag or lock) | done |

### Tags and monitors

| What | State |
|---|---|
| Tags: view / toggle / send-to, per-tag viewport, previous | done |
| Tags of your own: `tag N { name "web"; layout "row"; root-color "#..."; background-shader "file.glsl" }` gives a tag a name (bars get it through ext-workspace, scripts in `tags[].name`), the layout it starts with when its first window opens, its own colour behind the canvas and its own background shader (watched for changes like the others) | done |
| Multiple monitors (monitors.rs): each where its `position` (config, IPC `position OUTPUT X Y`, wdisplays and friends) puts it, else in a row to the right; overlapping ones are pushed apart, the pointer steps over gaps and stays on the screens, hot zones and edge pan only act where no other monitor lies beyond; a monitor that comes back (hotplug, off and on, a new mode) has its views again; bars go on the monitor they ask for; one shared canvas and tagset, a viewport and bookmarks per monitor per tag; the pointer's monitor is where view actions, new windows and pins land; a window is drawn on every monitor whose view shows it, fullscreen covers the monitor it is on | done; hotplug, modes, scale and turning also with two monitors in a virtual machine: **several real ones are untried** |
| Several video cards: one draws everything (`render-device`, or else the first with a monitor), and monitors on the others get their picture from it, in a buffer that both cards use or else by way of main memory; a card without a monitor is not opened, so that it can sleep; cards can come and go | done, compared pixel by pixel in a virtual machine; **untried on real cards** |
| Mirroring (mirror.rs): `monitor { mirror "NAME" }`, IPC `mirror OUTPUT OTHER` and the action `mirror-monitors` (the "project" key of laptops, XF86Display: all others show the current monitor, or are their own again). The picture is drawn once more, pointer included, and put on the other monitor as large as it fits, also turned or on another video card. Programs do not see such an output, except that those that arrange monitors have it as one that is off; when the monitor it mirrors goes away it is a monitor of its own. `mirrors` per monitor in the state | done, compared with the original in a virtual machine; **untried on real monitors** |
| zwlr-output-management-v1 (wdisplays, wlr-randr, Quickshell's OutputManager): heads with modes, enabled, transform, scale and position; outputs that are off are listed too, so they can be turned on again; an apply does what a config reload does, and only sets up the outputs that change; only a real session can change modes | done |
| zwlr-output-power-management-v1 (swayidle's DPMS): `on`/`off` per output; one that is off gets no signal (its light goes out; nested it is blank) and draws nothing. Input turns the monitors on when all are off (`wake-on-input`); action `power-off-monitors` (Mod+Shift+P) | done; the signal part only seen in a virtual machine |
| Variable refresh rate (vrr.rs): `monitor { vrr "off"/"on"/"fullscreen" }`, IPC `vrr OUTPUT ...`, and output-management's adaptive sync; `vrr` and `vrr_active` per monitor in the state | done; the hardware part unproven |
| Tearing (wp-tearing-control-v1, tearing.rs): with `tearing "asked"` (a rule for games) the frames of a fullscreen window that asks for it go to the monitor at once instead of at its next refresh, `"on"` also without asking; `tearing` per monitor in the state. Only while nothing but the picture changes (a moving pointer or window over the game waits for the refresh), and it stops trying when the driver keeps refusing | when it applies is tested, and in a virtual machine that a driver that refuses does no harm; **a frame that tears has not been seen yet**: that needs a real card and Linux 6.8 |
| zwlr-gamma-control-v1 (gamma.rs): night lights (gammastep, wlsunset) set an output's color ramps; restored when they go, after a VT switch and when the output is set up again; `white_point` per monitor in the state. Not nested (no such hardware), hidden from sandboxed clients | done; the hardware part unproven |

### Windows

| What | State |
|---|---|
| New windows open in the free spot nearest to the middle of the view (placement.rs), on the screen when one is big enough, else right outside it, and the view goes there; `new-window-placement "center"` is uwm's way (the middle, cascading) | done |
| Dialogs: a toplevel with an xdg parent (or X11 transient-for) opens centred over its parent, on its tags and scale, pinned where the parent is pinned, instead of somewhere in the middle of the view | done |
| Pinned windows (screen-fixed, unzoomed, on every tag), minimize/restore (the scratchpad, newest first, comes back on your tag), fullscreen (unscaled, undecorated, over bars and `fullscreen-bg`, size restored after; client requests too; a window focused after it, and its dialogs, show over it, with the bars, until it has the focus again); actions `toggle-pin`, `minimize-window`, `restore-window`, `toggle-fullscreen`; IPC `pin`/`unpin`, `minimize`/`restore`, `fullscreen`/`unfullscreen` ID | done |
| Maximizing (maximize.rs): `toggle-maximize` (Mod+Shift+M), IPC `maximize ID`, an app's own button, taskbars and X11: the window fills what the screen shows of the canvas at that moment, minus bars and `maximize-gap`, and goes back afterwards. It stays on the canvas, follows a bar that comes or goes while the view is still there, comes loose when dragged, and is remembered over a restart. Rules: `open { maximized }` (or `maximized false` to refuse an app's wish) and `match maximized=true` | done |
| Windowed fullscreen (windowed.rs): the program thinks it is fullscreen, its window keeps its place and size: Mod+Shift+E, IPC `windowed-fullscreen ID`, or the rule `windowed-fullscreen true` for whenever the program asks (videos in a browser) | done |
| Keep above: `toggle-above` (Mod+A), IPC `above ID` / `unabove ID`, `open { above }` in a rule: the window and its dialogs stay over the others, whichever is used; under a fullscreen window like the rest. `match above=true` gives such windows a look of their own | done |
| Per-window scale: a window can be smaller or larger on the canvas than its size (a sticky note), still usable and sharp; `scale-window F` / `scale-window-reset` (Mod+Ctrl+minus/equal/0), Mod+Ctrl+scroll on a window, IPC `window-scale ID S`, rule `open { scale }`; pinned windows keep theirs | done |
| Widgets (widgets.rs): `open { widget }` in a rule makes a window part of the canvas: it lies under the others, the keyboard never goes to it, and it is not in taskbars, layouts, the switcher or the marks; the mouse works on it; `match widget=true` | done |
| Tiling (opt-in; everything still floats by default): `tile master-stack\|dwindle\|spiral\|columns\|row\|monocle` (Mod+G cycles, ending in off; `row` is an endless strip the view goes along) lays the tag in use out over what the screen shows now and keeps it laid out as windows open, close, are minimized, pinned, fullscreened or sent away; the tile area is fixed on the canvas, so panning moves nothing (run `tile` again to re-anchor). `tile-once` arranges one time and leaves the windows floating | done |
| Tiling, by hand: a window leaves the layout with `toggle-float` (Mod+Shift+G), IPC `float ID`, a rule's `open { float }`, or being moved or resized over IPC; the keys swap it with its neighbours (`move-window`), make it the master (`tile-promote`, Mod+Shift+Return) or move the split (`resize-window`); dialogs, pinned, fullscreen, minimized and fixed-size windows are never tiled; with the mouse a tile is lifted: dropped on another tile the two swap, inside its area it goes back, elsewhere it floats; resizing one moves the main split | done |
| Tiling, sizes: new windows go straight to their slot; a window that cannot get as small as its slot (an announced minimum, or drawing bigger than told) is given the room it needs; `tile-gap`, `tile-inner-gap` (exact gaps), `tile-ratio`, `tile-masters` and per-tag `tile-ratio` / `tile-masters` actions; IPC `tile ...` and `float\|unfloat ID`, each tag's layout and each window's `floating` in the snapshot; the session saves each tag's layout, split, tile area and window order, and which windows were floated: tiles come back to their places whatever order the apps start in | done |
| Groups (group.rs): `drag-move-group` (Mod+Shift+drag) and `move-group` move a window with everything next to it, and next to that (`group-gap`): a block made by `tile-once`, snapping or free-spot placement moves as one | done |
| Snapping: dragging a window snaps its edges and centre lines to other windows within `snap-distance` screen px (Ctrl drags freely), optionally to a grid (`snap-grid`, canvas px), with guide lines in `snap-color` | done |
| Focus: sloppy focus, click to focus, directional and cyclic keys, pan-to-reveal for keyboard focus only | done |
| Mouse: Mod+drag move / resize / pan, empty-canvas drag pans, Mod+scroll zooms | done |
| Resizing (resize.rs): Mod+right-drag resizes by the corner nearest to the pointer, a client's own edges by the one it names; the opposite side stays where it is whatever size the client draws at, and the client is told a resize is going on | done |
| Jump to a window: `jump-hints` (Mod+Slash) zooms out, labels every window from the home row (`hint-keys`, `hint-scale`; pixel-font badges, no font stack) and glides to the one you type at the zoom you came from; IPC `jump QUERY` fuzzy-matches app-id and title on any tag (`#ID` for an id), restoring minimized windows; `examples/uwc-jump` feeds it from fuzzel, wofi, rofi or bemenu | done |
| Window switcher (switcher.rs): `switch-windows` (Alt+Tab) goes to the window used before this one, `switch-windows-back` the other way round; held, it shows live previews of the windows on every tag, last used first (`switcher-windows`, `switcher-delay-ms`, `switcher-preview-size`), and the view and focus only move when the modifier is let go; arrow keys, Return, a click and Escape work too; `switcher` in the IPC state | done, pixel-checked nested |
| One key for one program (summon.rs): `toggle-app "APP-ID" COMMAND...` starts it, brings its window to where you are (this tag, this monitor, in view), or hides it when it has the keyboard; Mod+grave is a drop-down terminal. IPC `summon ID` brings any window here, `send ID TAG` puts one on a tag | done |
| Terminal swallowing (swallow.rs): `swallow true` in a rule for a terminal lets the programs started from it take its place, also its slot in a layout; `open { swallow false }` for the ones that should not. X11 programs go by their `_NET_WM_PID` (not tested) | done |
| Window rules (uwc's own design, not uwm's): `rule { match ...; exclude ...; open { ... }; <decoration> }`; exact or glob app-id/title, state matchers (`focused`, `tag`, `pinned`, `fullscreen`, `urgent`) that decoration follows live; `open { tag size position pinned fullscreen minimized float focus }` applied once (size and fullscreen in the first configure); IPC `rule { ... }` / `rule clear` / `rules`, `get-window ID` (a window's resolved decoration). Bars, menus and notifications have rules too (`match namespace="waybar"`, `match layer="top"`): opacity, corners, border, shadow, backdrop, blur, `hide-from-capture` | done |
| `uwc msg pick-window` (pick.rs): click a window, a bar or a menu; answers with its details and what to `match` it with in a rule. Escape or another button gives up | done |
| Session restore: views, bookmarks and every window's layout (position or pinned spot, size, tags, scale, minimized, fullscreen) saved to `~/.local/state/uwc/session.json` on quit and every few seconds; windows go back when their apps open again (app-id + title, else app-id); `session-restore`, IPC `session save\|forget` | done |

### Looks

| What | State |
|---|---|
| Decoration (uwm's options and names): `corner-radius`, gradient borders (`border-` / `focus-gradient`, `border-spin-ms`), shadows and the focus glow (`shadow-*`, `focus-shadow-*`), `backdrop-color`, `opacity` / `inactive-opacity`, `inactive-dim`; all scale with zoom; GLES shaders, square solid borders if they fail to compile | done |
| Background blur (blur.rs): `blur-radius` (per window through rules, or global): what is behind a window is drawn into a texture, blurred with a dual Kawase filter and shown through its translucent parts, clipped to the rounded corners; windows stacked on each other blur through each other; a closing window's ghost is blurred while it fades; scales with zoom. Windows, menus and bars can ask for the same blur over ext-background-effect-v1 (`requested-blur-radius`; only in the region the client gives, applied with its commit; a window with a `blur-radius` is blurred all over). `blur-brightness` / `blur-saturation` / `blur-noise` tweak the light behind (per window through rules). A blur whose backdrop did not change is cached, not recomputed every frame; menus have a look of their own (menus.rs): `menu-opacity`, `menu-blur-radius`, `menu-corner-radius`, per window through rules | done, pixel-checked nested under software GL (sharp without, smooth with, right way up; the regions a bar, a window and a menu ask for) |
| Your own shaders: `border-shader` (per window through rules) and `background-shader` GLSL files, a small documented contract (`border(p, size, time, color, focused)`, `background(p, size, time, view, zoom)`); reloaded on save, redrawn every frame only if they use time, built-in fallback with the GLSL compiler's own message (line numbers into your file) in the log and the IPC state (`shader_errors`); examples in `shaders/` (neon border, canvas dot grid, aurora) | done |
| Window animations: a new window fades and grows in (`open-ms`, `open-scale`), moves by key or IPC glide (`move-ms`; dragging stays instant), windows that come into view with a tag switch fade in (`tag-ms`), and a closing window's last frame — captured when the close is asked for, before the client destroys its surface — fades out and shrinks (`close-ms`), border, shadow and dim fading with it; visual only (`Client.fx`, applied in `place`; ghosts are never hit-tested, focused, saved or reported), so IPC positions are the resting ones and `animating` says when everything has settled; `0` turns each off; `bounce` lets windows that glide or open swing past their place, as on a spring; bars, launchers, notifications and wallpapers fade in, and out when their program takes them away before it quits (`layer-ms`; never in a screenshot) | done |
| Pointer drawn by uwc: xcursor theme (`cursor-theme`, `cursor-size`), client cursor surfaces, built-in fallback arrow; animated cursors cycle their frames (redraws keep coming while one is shown); moving, resizing and panning show their own shapes; hidden by touch, while typing (`cursor-hide-typing`) and when it is not used (`cursor-hide-ms`), and shapes are found under their older X names too; the IPC state says which one is shown (`cursor.shape`) | done |
| Messages on the screen (notice.rs, in uwc's own pixel font): what is wrong with the config or a shader, until it is fixed or clicked away (`show-config-errors`), and the key mode in use (`show-key-mode`). uwc starts with a config that has mistakes: the wrong lines are left out and shown, a file that is not KDL gives the defaults; on a reload the old config stays | done |
| Themes: `themes/` ships Tokyo Night, Gruvbox dark, Catppuccin Mocha and Nord as ordinary config files (colours, focus gradient, snap colour); `include` one before your own options (installed under `share/uwc/themes`) | done |

### Input

| What | State |
|---|---|
| Key binds (keys.rs): a held key repeats panning, zooming, moving, resizing and scaling at the keyboard's repeat rate (`repeat=true\|false` per bind); `allow-when-locked=true` lets spawn binds run on a locked screen (the default volume, player and brightness keys); key modes: `enter-mode "NAME"` takes plain keys as the commands of `mode "NAME" { }` until Escape (default: Mod+R, then HJKL resizes), reported as `key_mode`; `Mod { ... }` runs on a tap of the modifier alone and `on-release=true` when any key is let go (push to talk). A client is told of the release of every key it saw pressed, and of no other | done, tested with simulated keys (IPC `key`) |
| Wheel binds (wheel.rs): `Mod+Shift+WheelUp { ... }` runs any action once per notch, also on a touchpad and through virtual pointers; `cycle-tag "next"\|"previous" ["used"]` | done |
| List of binds (bindlist.rs): `show-binds` (Mod+F1) shows every key and mouse bind (or those of the key mode in use) until the next key or click, in as many columns as needed, the keys for tags and directions on one line; `title="..."` on a bind names it; `uwc msg binds` gives them to a launcher | done, checked nested |
| Keyboard layout: the snapshot reports the active layout (`keyboard_layout`: index, name, count) for bars; `next-layout` (Mod+Space) and IPC `layout next\|N` switch it, XKB layout-toggle options are noticed too; `per-window-layout` remembers one per window | done |
| `input { keyboard / touchpad / mouse }` (XKB layout, repeat, libinput settings), `monitor "NAME" { mode scale transform off }` | done |
| Input settings per device: `input { device "Apple*Trackpad*" { accel-speed 0.3; scroll-factor 0.7 } }`, over what `touchpad` / `mouse` say; `uwc msg inputs` lists the names. `scroll-factor` also works per kind. `keyboard { numlock }` turns Num Lock on at the start; the state reports Num Lock and Caps Lock (`keyboard_layout.num_lock`, `.caps_lock`) for bars, and the lights on the keyboard follow them. A reload that leaves the keyboard section alone leaves the keyboard alone (layout, held keys) | done; lights, `inputs` and device names only build here (udev) |
| Touchscreens: a touch on a window or layer surface goes to its client (and focuses it like a click); on empty canvas one finger drags the view, two pan and pinch-zoom it. A touchscreen covers one monitor (the built-in one, or the one its `output` names) and turns along with it | done, tested with simulated fingers (IPC `touch`) |
| Drawing tablets (tablet.rs, tablet-v2): a pen over a client that knows pens talks to it directly, with pressure, tilt, distance, rotation, slider, wheel, its own buttons and its own cursor; a stroke that leaves the window goes on in it. Everywhere else a pen is a mouse: over other clients, on empty canvas, for binds, moving windows and focus (tip = left button, pen buttons = right, middle, back). The mouse takes over when it is used while the pen lies on the tablet. The tablet covers all monitors together, or the one that `input { device "NAME" { output "DP-1" } }` names, and then turns along with it. Drag-and-drop with a pen works only where the pen is a mouse | done, tested with a simulated pen (IPC `pen`); **no real tablet has been tried** |
| IME: zwp-text-input-v3 (clients) + zwp-input-method-v2 (fcitx5 and friends): text input enters and leaves with the keyboard focus; while an input method holds the keyboard grab every key that is no bind of uwc's goes to it first, and it answers through text input; its popups (candidate lists) are drawn on top, under the text cursor when the program says where that is, and take the pointer | done, tried with fcitx5 |
| zwp-pointer-constraints-v1 + zwp-relative-pointer-manager-v1 (games, 3D apps): a confined pointer is kept inside the window (or the region it names), a locked one holds the cursor still (uwc's cursor is not drawn) and hands the motion to the client as relative deltas; constraints activate when the pointer is on the surface and deactivate when it leaves | done |
| wp-pointer-warp-v1 (pointer_warp.rs): a program may put the pointer elsewhere on its own window while it has it (Blender, CAD) | done |
| keyboard-shortcuts-inhibit (VMs, remote desktop): an inhibitor on the focused surface takes every key; `Mod+Shift+Escape` (`toggle-shortcuts-inhibit`) takes them back and is the one bind that still runs | done |

### Config and scripts

| What | State |
|---|---|
| Config: KDL (uwm's parser, ported), `include` (`optional=true`: fine if the file is not there), `vars`, validation as a whole, live reload; `binds defaults=true { }` goes over the default binds (`none` takes one away), a plain `binds { }` replaces them | done |
| IPC: `state` (also `work_area`, `layers`, `keyboard_focus`, `backend`), `subscribe`, `get`, `set` (any option but `mod-key`, live until the next reload), and commands for windows, views, tags and monitors (`uwc msg --help` has them all); `action NAME ...` does what a key bind can, except starting programs; `uwc completions bash\|zsh\|fish` | done |
| Event hooks: `hooks { window-open, window-close, focus, tag-change, urgent }` run a command through `sh -c` with `UWC_EVENT`, `UWC_WINDOW_ID`, `UWC_APP_ID`, `UWC_TITLE`, `UWC_TAGS` and `UWC_TAGSET` in its environment; unknown hook names are config errors | done |
| `startup { }` runs actions once at the start; `environment { }` sets variables for the programs uwc starts; hooks for the laptop lid and tablet mode (`lid-close`, `lid-open`, `tablet-mode-on`, `tablet-mode-off`; never run with a real lid) | done |
| Overview strip data for shells: IPC `minimap` answers with, per tag, the canvas bounds of its windows and each window (id for the previews, rect, title, app-id, icon, state), and per monitor each tag's view; `focus-ms` crossfades the focus look (border, shadow, dim) between the old and the new window | done |
| IPC for shells: `dpms on\|off [OUTPUT]`, `mode OUTPUT W H [HZ]`, `scale OUTPUT S` and `position OUTPUT X Y` (through the output-management apply path; `mode` needs a real session), and each monitor in the snapshot reports `powered` and its `modes` (Hz, `current`, `preferred`); what ushell's Display settings and idle blanking use | done |
| uwm config compat: uwm's `grid` option is accepted (in `options` or at the top level) and ignored, so uwm themes load as a whole; the canvas grid is drawn with `background-shader` (see `shaders/`) and snapped to with `snap-grid` | done |
| `uwc doctor`: checks the runtime dir, seat access (logind, elogind or seatd), GPUs and drivers, the NVIDIA modesetting and driver version, input devices, the libraries uwc loads, Xwayland, portals and that the config's spawn binds exist; prints what to fix; exit status 1 on a failure | done |

### Protocols

| What | State |
|---|---|
| xdg-shell toplevels and popups (with grabs: a click outside a menu closes it, and is not also a focus change or a drag), xdg-decoration (server side), shm, linux-dmabuf, seat, data device, output | done |
| xdg-activation (apps ask for focus: a token that comes from your own key or click focuses the window and reveals it, any other request marks it `urgent`, answered by focusing; `focus-on-activation` changes that), ext-idle-notify + zwp-idle-inhibit (idle daemons; video players keep the screen on while they are in view, and so do windows with the rule `inhibit-idle`; `idle_inhibited` over IPC; real input resets the timers) | done |
| ext-session-lock-v1 (swaylock, waylock, Quickshell's lock screen): the lock surface covers every output and takes all input; nothing else is drawn, key bindings do not run, screencopy and window previews fail while locked; a lock client that dies without unlocking leaves the screen blank (locked), and another one can take over. What is held at that moment (a drag, an open menu, a finger) is let go (tried with swaylock) | done |
| wlr-layer-shell: bars, docks, launchers, notifications, wallpapers; exclusive zones shrink the work area (where windows open and what reveal/center/fit use); exclusive and on-demand keyboard interactivity; layer popups | done |
| wlr-foreign-toplevel-management: the window list for taskbars and shells (Quickshell's ToplevelManager, Waybar): title, app-id, output, activated/minimized/fullscreen; activate (restores and reveals), close, minimize, fullscreen | done |
| ext-workspace-v1: the tags as workspaces "1".."9" (ids `uwc-tag-N`, 1-D coordinates, active/urgent) for bars that speak it; activate/deactivate applied per commit (only activations = view those tags, with a deactivation = toggle) | done |
| Drag-and-drop between clients, with the client's icon under the pointer or finger (dnd.rs) | done |
| xdg-toplevel-drag-v1 (toplevel_drag.rs): a browser tab that is torn off is a window under the pointer right away, and can be dropped into another window; it pans at the edges, snaps and drops into a layout like any dragged window | done (tried with Chromium; with the pointer only, not by touch) |
| Everyday protocols: cursor-shape-v1 (GTK/Qt cursors), data-control (wlr and ext: wl-clipboard, clipboard managers), virtual-keyboard-v1 (wtype, on-screen keyboards), wlr-virtual-pointer (wayvnc, wlrctl, input sharing), single-pixel-buffer, xdg-foreign, xdg-dialog, content-type, xdg-system-bell | done |
| wp-alpha-modifier-v1: a client multiplies its surface's alpha (rendering picks it up automatically), so e.g. a video can fade itself | done |
| xdg-toplevel-icon-v1: a client sets its toplevel's icon, a stock name and/or pixel buffers; the name is on the window in the IPC state (`icon_name`), the largest shm buffer is written to `$XDG_CACHE_HOME/uwc/icons/<id>.pam` (RGBA, premultiplied) and reported as the window's `icon` | done for shm icons; dmabuf icon buffers are not decoded |
| Xwayland (`xwayland true`, needs the Xwayland binary; a real session or nested): X11 windows are windows like any other: on the canvas, in a free spot, with the rules, layouts, hooks, uwc's decoration and the IPC. Their menus and tooltips (override-redirect windows) keep to their window: they move and zoom with it. A program is told where its window is on the screen whenever the view comes to rest, so that it keeps menus on the screen; a spot the user gave (`-geometry`) is honoured; the clipboard and primary selection are bridged both ways (an X selection is re-published to wayland clients, a wayland one is offered to X clients). Programs uwc starts get its `DISPLAY`, which the IPC state has as `x11_display`. If Xwayland stops, its windows go and a new one starts, on the same display. Tested nested: drawing, menus (also zoomed), clicks, keys, rules, resizing, maximizing, titles, urgency. With real programs: the clipboard both ways (xterm, xclip), Java (Swing), Firefox, Blender | done |
| Sandboxed apps (sandbox.rs): `wp_security_context_v1` (Flatpak and others get a restricted socket); a client that came in through one is not shown the privileged globals (layer shell, screen/window capture, virtual keyboard and pointer, input methods, data control, session lock, output management, workspaces, toplevel lists), see docs/SECURITY.md | done, tested with a hand-made socket, not with a real Flatpak |

### Captures

| What | State |
|---|---|
| Output capture: wlr-screencopy (grim, screen recorders, Quickshell's monitor `ScreencopyView`): the whole output or a region, pointer optional, `copy_with_damage` answered on the next drawn frame | done |
| Window previews: hyprland-toplevel-export-v1 (what Quickshell's `ScreencopyView` uses for a `ToplevelManager` toplevel; also by uwc window id): the window alone at the output scale, no decoration or zoom, into an shm buffer; damage-waiting copies are answered on the window's next commit, so live previews follow the app's frame rate | done |
| Screen capture for portals: ext-foreign-toplevel-list, ext-image-capture-source, ext-image-copy-capture (outputs and windows, `paint_cursors`); with wlr-screencopy this is what xdg-desktop-portal-wlr, OBS and browsers' screen sharing use. `uwc-portals.conf` (installed by `make install`) picks the wlr portal for ScreenCast and Screenshot | done; tested with xdg-desktop-portal, xdg-desktop-portal-wlr 0.7 and 0.8 and PipeWire, from `Start` to the picture; dmabufs with `capture-dmabuf` (below) |
| Captures into dmabufs (`capture-dmabuf`: `"auto"`, true or false; udev only): wlr-screencopy (`linux_dmabuf`), ext-image-copy-capture (`dmabuf_device`, `dmabuf_format`) and hyprland-toplevel-export, for outputs, regions and windows; a client's dmabuf (checked for size and format) is rendered into directly and waited for. By default only screencopy offers them: xdg-desktop-portal-wlr before 0.8 refuses to share a screen otherwise | in a virtual machine the pictures are the same as in shared memory, also of a turned monitor; **not on a real GPU yet**, which is why it is not on for all |
| Secret windows (`hide-from-capture`, for a rule): a black box in screenshots, recordings, shared screens and window previews (screencopy, both image-capture families); menus and the closing fade are left out. Titles still show in window lists | done |

### Underneath

| What | State |
|---|---|
| Speed: windows, borders and blurs that are out of view cost next to nothing, and what rules make of a window is worked out once per frame. With 200 windows uwc needs about 1 ms of processor time for a frame, besides having it drawn (`tests/speed.py`); `uwc msg timing` tells how long frames take on your machine | done; **not measured with a video card** |
| Backends: `udev` (real session), `winit` (nested), `headless` (tests) | done, see below |
| Buffer sync: explicit sync (`linux-drm-syncobj-v1`) on udev; commits wait for a dmabuf's acquire point or implicit fences (all backends) | done |
| Frame pacing (presentation.rs): presentation-time (`wp_presentation`, CLOCK_MONOTONIC: answered with the kernel's flip time and sequence at the vblank on udev, at once on winit/headless; superseded commits are `discarded`), `wp_fifo_v1` (every presented frame signals the barriers of the windows on that monitor, so a client waiting on one runs at the refresh rate) and `wp_commit_timing_v1` (a timed commit is applied by the first frame at or after its time; a timer wakes the loop when nothing is drawn). A window draws at the pace of the fastest monitor it is in view on; one that is in view nowhere (scrolled away, another tag, under a fullscreen window, locked, monitor off) draws once a second, unless somebody captures it (frames.rs) | done |
| NVIDIA: modesetting check with the fix in the error, `hardware-cursor` / `direct-scanout` / `explicit-sync` switches | done |
| Panic recovery: a panic in the IPC, input, timers or the drawing loop is logged with its backtrace, the half-done state (drags, gestures, hint mode, touches) is dropped and the session carries on; the session file is saved at once, and three panics in ten seconds (or one while drawing) save it and exit. A panic inside a Wayland protocol handler is survived the same way (uwc builds smithay without `use_system_lib`, so wayland-backend's pure Rust server dispatches the handlers and the panic unwinds; the client whose request it was may be left with a half-made object). The session file is still written every 5 s | done |

## Real hardware and real programs

**The udev backend has been run on real NVIDIA hardware** (libseat session with VT switching, KMS through smithay's
`DrmOutputManager`, hardware cursor plane when available, connector hotplug, libinput, linux-dmabuf with feedback).
Not covered by that run: the dmabuf capture path (`capture-dmabuf`), a real Flatpak sandbox, tablets, more than
one monitor, and the connector handling as rewritten since for monitor positions (an output is only set up again when
its mode, scale or transform changes).

**In a virtual machine** (`tests/vm.py`) the same backend runs on a virtual card with two monitors: plugging them in
and out (also while another terminal is in front), modes, scale, turning, blanking, mirroring, a card that goes away
and comes back, a second card with a monitor of its own, Ctrl+Alt+F3, and libinput with a trackpad that looks like
Apple's to Linux, a touchscreen, a pen, a second keyboard with its lights and a lid. Not there: gamma, variable
refresh rate, tearing, the hardware cursor (it cannot be seen), NVIDIA, and two cards that can share a buffer (one
card stands in for both).

Multiple outputs are scanned out per connector, each with its own view of the shared canvas.

**Real programs** (`tests/real.py`, nested in Xvfb): foot, waybar, swaylock, fuzzel, mako, grim, slurp, wf-recorder,
wl-clipboard, xterm and xclip through Xwayland, mpv, swayidle, wlr-randr (also turning the monitor), kanshi, swaybg,
the GTK 3 and 4 demos, a Java (Swing) window, fcitx5 with zenity, and Chromium do what they should. Tried by hand, also
nested: Firefox (Wayland and X11), LibreOffice, GIMP, Blender (X11), Nautilus, Thunar, Epiphany, kitty (Wayland and X11),
Alacritty, two Qt programs (FeatherPad, QTerminal), Chocolate Doom and Neverball: opening, menus, maximizing, fullscreen,
resizing, zooming and closing. Not tried: Blender on Wayland (pointer warp), waylock and Quickshell's lock screen.

## Roadmap

Not yet (roughly in the order to do them):

1. **Dmabuf captures on a real GPU**: `capture-dmabuf true` with OBS, wf-recorder and a portal screen share, fix what
   it turns up and make it the default.
2. **Real hardware for what only simulations have tested**: several monitors (positions, hotplug, one with another
   scale), several video cards (`src/backend/across.rs`) and a drawing tablet.
