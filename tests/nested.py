#!/usr/bin/env python3
"""Nested end-to-end check with real rendering and real pointer input.

Runs uwc's winit backend inside Xvfb with Mesa's software renderer, opens windows and layer surfaces with
examples/paint, moves the X pointer with xdotool (winit delivers it as real input) and reads what was drawn
from screenshots. Covers what tests/headless/ cannot: drawing, zoom, pinned windows, fullscreen stacking,
and pointer hit-testing (sloppy focus shows what is under the pointer).

    cargo build --examples --bins
    python3 tests/nested.py              # every section, as many at once as there are cores (at most 4)
    python3 tests/nested.py blur drag    # only these
    python3 tests/nested.py -j1          # one at a time

Each section is a function with its own Xvfb, uwc and temp dirs, so sections neither share state nor wait for
each other. Never sleep for something to happen: `check` with a function polls until it holds, `wait` does the
same for a precondition. `settle` is for the opposite, giving something that must NOT happen the time to.

Needs: Xvfb, xdotool, python3-pil, and Xwayland for the section `x11` (skipped without). Run from the repo root.
"""
import atexit, contextlib, glob, json, os, shutil, signal, socket, struct, subprocess, sys, tempfile, threading, time
from concurrent.futures import ThreadPoolExecutor
from PIL import Image

TIMEOUT = float(os.environ.get("UWC_TEST_TIMEOUT", 15))   # for one condition; only a failure ever waits this long
SECTION_TIMEOUT = 180   # for a whole section
SCRIPT = __file__   # real.py has sections of its own
ROOT, BAR = (32, 32, 32), (0x24, 0x28, 0x3b)
UWC = "./target/debug/uwc"
PAINT, XPAINT, CAPTURE = (f"./target/debug/examples/{e}" for e in ["paint", "xpaint", "capture"])

# ---- the session a section runs in ---------------------------------------------------------

SP = env = wenv = ipc = ipc_file = uwc_proc = None
pids = []
failed = 0


def wait(fn, timeout=TIMEOUT):
    """Poll until fn() is truthy; its last value either way."""
    end = time.monotonic() + timeout
    while not (v := fn()) and time.monotonic() < end:
        time.sleep(0.03)
    return v


def need(what, fn, timeout=TIMEOUT):
    """A precondition: without it the rest of the section means nothing."""
    v = wait(fn, timeout)
    if not v:
        sys.exit(f"FAIL gave up waiting for {what}")
    return v


def settle(seconds=0.3):
    time.sleep(seconds)


def check(name, got, want=True):
    """`got` is a value, or a function polled until it gives `want`."""
    global failed
    if callable(got):
        fn, end = got, time.monotonic() + TIMEOUT
        while (got := fn()) != want and time.monotonic() < end:
            time.sleep(0.03)
    good = got == want
    failed += not good
    print("PASS" if good else "FAIL", name, got, "" if good else f"(want {want})", flush=True)


def spawn(args, **kw):
    kw = {"env": wenv, "stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL, **kw}
    p = subprocess.Popen(args, **kw)
    pids.append(p)
    return p


def cleanup():
    if uwc_proc is not None and (failed or uwc_proc.poll() is not None):
        print("uwc exit status:", uwc_proc.poll())
        print(open(SP + "/uwc.log").read()[-1500:])
    for p in reversed(pids):
        p.kill()
        p.wait()
    # What those started in turn, like the services of a D-Bus session, and what these had mounted.
    end = time.monotonic() + 5
    while time.monotonic() < end and (descendants(SP) or os.path.exists(SP)):
        for pid in descendants(SP):
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)
        shutil.rmtree(SP, ignore_errors=True)
        time.sleep(0.02)


def share(window):
    """Share the screen (share.py) while a window moves about: the picture that arrives, or what went wrong."""
    # (python3-gi is for the python3 of the system.)
    python = next((p for p in ["/usr/bin/python3.12", "/usr/bin/python3"] if os.path.exists(p)), "python3")
    out, x = SP + "/shared.png", 0
    with open(SP + "/share.log", "w") as log:
        p = spawn([python, "tests/share.py", out], stdout=log, stderr=log)
        end = time.monotonic() + 90
        while p.poll() is None and time.monotonic() < end:
            x = (x + 5) % 100
            cmd(f"move {window} {x} 100")
            time.sleep(0.05)
    return out if p.poll() == 0 else open(SP + "/share.log").read()[-3000:]


def descendants(directory):
    """The programs that have this directory in their environment."""
    found = []
    for path in glob.glob("/proc/[0-9]*/environ"):
        with contextlib.suppress(OSError):   # it is gone, or someone else's
            with open(path, "rb") as f, open(path.replace("environ", "comm")) as name:
                # (fusermount3 unmounts when the program it is for ends, and then ends itself.)
                if directory.encode() in f.read() and name.read().strip() != "fusermount3":
                    found.append(int(path.split("/")[2]))
    return [pid for pid in found if pid != os.getpid()]


def start(config=""):
    """Xvfb on a free display and uwc in it, both up when this returns."""
    global SP, env, wenv, ipc, ipc_file, uwc_proc
    SP = tempfile.mkdtemp(prefix="uwc-nested-")
    atexit.register(cleanup)  # also when a check crashes
    run = SP + "/run"
    os.mkdir(run, 0o700)
    # Xvfb picks the display itself and says so once it takes connections.
    r, w = os.pipe()
    spawn(["Xvfb", "-displayfd", str(w), "-screen", "0", "1280x720x24", "-fbdir", SP], env=dict(os.environ), pass_fds=[w])
    os.close(w)
    display = os.fdopen(r).readline().strip()
    if not display:
        sys.exit("FAIL Xvfb did not start")
    # The session file and the icon cache must not touch the user's. One llvmpipe thread per section: the
    # sections already keep the cores busy.
    env = dict(os.environ, DISPLAY=":" + display, XDG_RUNTIME_DIR=run, XDG_STATE_HOME=SP + "/state",
               XDG_CACHE_HOME=SP + "/cache", LIBGL_ALWAYS_SOFTWARE="1", UWC_DEBUG_INPUT="1", LP_NUM_THREADS="1", RUST_LOG=os.environ.get("UWC_TEST_LOG", "error"))
    env.pop("WAYLAND_DISPLAY", None)
    with open(SP + "/scen.kdl", "w") as f:
        f.write('tag 2 { root-color "#003366" }\noptions { mod-key "Alt"\n border-width 0\n corner-radius 0\n'
                f' shadow-size 0\n warp-cursor false\n root-color "#202020"\n{config}\n}}\n')
    log = open(SP + "/uwc.log", "w")
    uwc_proc = spawn([UWC, "-c", SP + "/scen.kdl"], env=env, stdout=log, stderr=log)
    sock = need("uwc's socket", lambda: uwc_proc.poll() is not None or glob.glob(run + "/uwc-*.sock"))
    if sock is True:
        sys.exit("FAIL uwc did not start")
    wenv = dict(env, WAYLAND_DISPLAY=os.path.basename(sock[0])[len("uwc-"):-len(".sock")])
    ipc = socket.socket(socket.AF_UNIX)

    def connected():   # the socket is there a moment before it listens
        return ipc.connect_ex(sock[0]) == 0
    need("uwc to listen", connected)
    ipc_file = ipc.makefile()
    need("the first frame", lambda: px(640, 400) != (0, 0, 0))


# ---- asking uwc, looking at the screen, moving the pointer -----------------------------------


def cmd(c):
    ipc.sendall(c.encode() + b"\n")
    return json.loads(ipc_file.readline())


def mon():
    return cmd("state")["monitors"][0]


def view():
    return mon()["viewport"]


def find(title):
    return next((w for w in cmd("state")["windows"] if w["title"] == title), None)


def win(title):
    return need(f"window {title}", lambda: find(title))


def settled():
    """Wait for window and view animations to end."""
    need("the animations to end", lambda: not (m := mon())["animating"] and not m["view_moving"])


def paint(title, w, h, color, *flags):
    """A window of examples/paint, mapped and settled; its id."""
    spawn([PAINT, *flags, title, str(w), str(h), *([color] if color else [])])
    i = win(title)["id"]
    settled()
    return i


def bar():
    spawn([PAINT, "--bar", "32", "24283b"])
    need("the bar", lambda: px(600, 10) == BAR)


def shot():
    """The screen: Xvfb's framebuffer, which it keeps in an XWD file (32-bit big-endian header fields)."""
    with open(SP + "/Xvfb_screen0", "rb") as f:
        data = f.read()
    h = struct.unpack(">25I", data[:100])
    header, width, height, stride, colors = h[0], h[4], h[5], h[12], h[19]
    return Image.frombytes("RGB", (width, height), data[header + 12 * colors:], "raw", "BGRX", stride)


def px(x, y):
    return shot().getpixel((x, y))


def color(p):
    r, g, b = p
    return ("red" if r > g + 80 and r > b + 80 else "blue" if b > r + 80 and b > g + 50 else "bar" if p == BAR
            else "black" if max(p) < 10 else "root" if p == ROOT else str(p))


def at(x, y):
    """For `check`: the named colour there, now."""
    return lambda: color(px(x, y))


def xdo(*args):
    subprocess.run(["xdotool", *map(str, args)], env=env, check=True)


def arrived(x, y):
    """The pointer is at x, y in uwc's eyes (so is every key and button sent before); the state then."""
    def there():
        st = cmd("state")
        return st if (st["cursor"]["x"], st["cursor"]["y"]) == (x, y) else None
    return need(f"the pointer at {x},{y}", there)


def move(x, y):
    """Move the pointer; the keyboard focus after it."""
    xdo("mousemove", x, y)
    return arrived(x, y)["keyboard_focus"]


def focus_x_window():
    """winit's X window gets the keyboard (there is no window manager to give it)."""
    out = subprocess.run(["xdotool", "search", "--onlyvisible", "--name", ""], env=env, capture_output=True, text=True)
    xdo("windowfocus", "--sync", out.stdout.split()[-1])


def write(name, text):
    with open(f"{SP}/{name}", "w") as f:
        f.write(text)
    return f"{SP}/{name}"


# ---- the sections ------------------------------------------------------------------------------


def basics():
    """Zoom, pinning, hit-testing, fullscreen stacking, eased view moves."""
    start()
    bar()
    A, B = paint("A", 400, 300, "d03030"), paint("B", 300, 200, "3050d0")
    m = mon()
    print("monitor", m["width"], m["height"], "work area", m["work_area"])
    cmd(f"move {A} 100 100"); cmd(f"move {B} 700 100"); cmd(f"pin {B}"); cmd("zoom 0.5 0 0")
    settled()
    # zoom 0.5 from the origin: A (canvas 100,100 400x300) is drawn at 50,50 200x150; pinned B stays 700,100 300x200
    check("zoomed A inside", at(240, 190), "red")
    check("zoomed A is half size", at(260, 210), "root")
    check("pinned B unzoomed (far corner)", at(990, 290), "blue")
    kf = move(900, 250)
    check("pointer reaches uwc", True)
    check("hover pinned B focuses it", kf, {"window": B})
    check("hover zoomed A focuses it", move(150, 120), {"window": A})
    check("empty canvas keeps focus", move(260, 210), {"window": A})
    move(900, 250)
    check("over the bar: focus stays", move(600, 10), {"window": B})
    cmd(f"fullscreen {A}"); settled()
    # (paint keeps its own size, so it is in the middle of the screen.)
    check("fullscreen A covers the bar", lambda: (color(px(5, 10)), color(px(640, 400))), ("black", "red"))
    check("fullscreen-bg behind it", at(1000, 600), "black")
    check("hover fullscreen A", move(100, 100), {"window": A})
    check("pinned B hidden under fullscreen takes no pointer", move(900, 250), {"window": A})
    cmd("view 2"); settled()
    check("a fullscreen window is on its own tag only", lambda: px(1000, 600), (0x00, 0x33, 0x66))
    cmd("view 1"); settled()
    cmd(f"unfullscreen {A}"); settled()
    check("bar back on top", at(600, 10), "bar")
    # Eased view moves: IPC reports the target at once, the drawn view gets there over view-ms through the
    # real frame loop. A (canvas 100,100) is drawn at 50,50 at zoom 0.5; after pan 200 it is at -50.
    cmd("set view-ms 800")
    cmd("pan 200 0")
    check("eased pan starts moving", mon()["view_moving"], True)
    check("and settles", lambda: mon()["view_moving"], False)
    check("A drawn at its panned spot", lambda: (color(px(100, 100)), color(px(240, 190))), ("red", "root"))
    cmd("pan -200 0"); settled()
    check("pan back: A where it was", at(240, 190), "red")


def zoom():
    """Sharp zoom, per-window scale, user shaders, per-tag looks."""
    start()
    B = paint("B", 300, 200, "3050d0")
    cmd(f"move {B} 700 100"); cmd(f"pin {B}")
    # Sharp zoom: a client that re-renders at its fractional scale shows 1 px stripes at 1 screen px when
    # zoomed 2x, once the zoom settled (stretched, they would be 2 px wide: half the transitions).
    S = paint("S", 300, 200, None, "--stripes")
    cmd(f"move {S} 50 50"); cmd("zoom 2 0 0"); settled()

    def flips():
        im = shot().convert("L")
        row = [im.getpixel((x, 300)) < 128 for x in range(200, 240)]
        return sum(a != b for a, b in zip(row, row[1:]))
    check("zoomed 2x stripes stay 1 px (sharp)", lambda: flips() >= 35)

    # Sharp at any zoom: the stripes are drawn 1:1 when every pixel is black or white; stretched even by one pixel,
    # nearly none are. (The share of such pixels inside S, away from its edges.)
    def crisp():
        w, v = find("S"), view()
        x0, y0 = int((w["x"] - v["x"]) * v["zoom"]) + 4, int((w["y"] - v["y"]) * v["zoom"]) + 4
        x1, y1 = min(1279, x0 + int(w["width"] * v["zoom"]) - 8), min(719, y0 + int(w["height"] * v["zoom"]) - 8)
        im = shot().convert("L")
        vals = [im.getpixel((x, y)) for y in range(y0, y1, 9) for x in range(x0, x1)]
        return sum(p < 8 or p > 247 for p in vals) / max(1, len(vals))
    # A zoom between two of the 1/120 steps windows render at becomes one of them once it has settled.
    for z in [1.1625, 2.004, 1.0625]:
        cmd(f"zoom {z} 0 0"); settled()
        check(f"zoom {z} settles on a render step", lambda: round(view()["zoom"] * 120, 6) % 1, 0)
        check(f"and is sharp there", lambda: crisp() > 0.95)
    # Zoomed out, windows render smaller instead of being shrunk if zoom-render-scale-min allows it.
    cmd("set zoom-render-scale-min 0.25")
    for z in [0.5, 0.8]:
        cmd(f"zoom {z} 0 0"); settled()
        check(f"zoomed out to {z}: sharp", lambda: crisp() > 0.95)
    cmd("set zoom-render-scale-min 1")
    # A pinch rarely ends at exactly zoom 1: near it (zoom-snap), it goes there.
    cmd("zoom 1 0 0"); settled()
    cmd("pinch-begin 2")
    for s in [1.05, 1.1, 1.04, 0.985]:
        cmd(f"pinch-update 0 0 {s}")
    cmd("pinch-end"); settled()
    check("a pinch ending near zoom 1 snaps to it", lambda: view()["zoom"], 1.0)
    check("and is sharp there", lambda: crisp() > 0.95)
    cmd("pinch-begin 2"); cmd("pinch-update 0 0 0.85"); cmd("pinch-end"); settled()
    check("one ending farther off stays where it ends (on a step)", lambda: view()["zoom"], 102 / 120)
    cmd("home"); settled()   # (the pinches zoomed about the pointer)
    # `monitor "winit" { scale }` in the config: read when it is saved, and back to 1 without it.
    scen = open(SP + "/scen.kdl").read()
    write("scen.kdl", scen + 'monitor "winit" { scale 2; }\n')
    check("a scale from the config", lambda: mon()["scale"], 2)
    write("scen.kdl", scen)
    check("and without it", lambda: mon()["scale"], 1)
    # Per-window scale: S (canvas 50,50 300x200) at half size around its centre (200,150) covers
    # 125..275 x 100..200 on screen, and the pointer hits it there and only there.
    cmd(f"window-scale {S} 0.5"); settled()
    check("and not beyond it", at(290, 190), "root")
    check("scaled window drawn inside its footprint", color(px(200, 150)) != "root")
    check("hover the scaled window", move(260, 190), {"window": S})
    check("just outside it keeps focus", move(290, 190), {"window": S})
    cmd(f"focus {B}")
    check("outside the footprint does not focus it", move(291, 191), {"window": B})
    # User shaders: a background and a border from GLSL files, a broken one falling back with the
    # compiler's message over IPC, the bundled examples compiling, and an animated one animating.
    bg = "vec4 background(vec2 p, vec2 size, float time, vec2 view, float zoom) {"
    green = write("green.glsl", bg + " return vec4(0.1, 0.8, 0.2, 1.0); }\n")
    broken = write("broken.glsl", bg + "\n  return vec4(oops);\n}\n")
    magenta = write("magenta.glsl", "vec4 border(vec2 p, vec2 size, float time, vec4 color, float focused) "
                                    "{ return vec4(1.0, 0.0, 1.0, 1.0); }\n")
    cmd(f'set background-shader "{green}"')
    check("background shader fills empty canvas", lambda: (p := px(1200, 650))[1] > 150 and p[0] < 80 and p[2] < 100)
    cmd("set border-width 8"); cmd("set corner-radius 0"); cmd(f'set border-shader "{magenta}"')
    # S: footprint 125..275 x 100..200 at scale 0.5, so its border is 4 px outside: x 121..125.
    check("border shader draws the ring", lambda: (p := px(123, 150))[0] > 200 and p[1] < 60 and p[2] > 200)
    cmd(f'set background-shader "{broken}"')
    msg = wait(lambda: cmd("state")["shader_errors"].get(broken, ""))
    check("broken shader reported with the compiler's message", "oops" in msg or "undeclared" in msg.lower())
    print("   (compiler said:", msg.strip()[:100] + ")")
    check("broken shader falls back to root-color", at(1200, 650), "root")
    # Drawing something else than the look before means it was compiled and used, so its errors are in.
    for name in ["dots", "aurora"]:
        before = px(1200, 650)
        cmd(f'set background-shader "{os.getcwd()}/shaders/{name}.glsl"')
        check(f"bundled {name}.glsl is drawn", lambda: px(1200, 650) != before)
        check(f"bundled {name}.glsl compiles", cmd("state")["shader_errors"], {})
    cmd(f'set border-shader "{os.getcwd()}/shaders/neon.glsl"')
    check("bundled neon.glsl is drawn", lambda: px(123, 150) != (255, 0, 255))
    check("bundled neon.glsl compiles", cmd("state")["shader_errors"], {})
    a = px(123, 150)
    check("an animated border keeps moving", lambda: px(123, 150) != a)
    # Per-tag looks: tag 2 has its own colour behind the canvas.
    cmd('set background-shader ""')
    cmd("view 2")
    check("tag 2 has its own root colour", lambda: px(640, 400), (0, 0x33, 0x66))
    cmd("view 1")
    check("and tag 1 has the global one again", lambda: px(1270, 700), ROOT)
    # Where the view is to be, in one; and a bookmark that is said, on a tag that does not show.
    looks = lambda: (v := mon()["viewport"], (v["x"], v["y"], v["zoom"]))[1]
    cmd("panto 300 -200 0.5")
    check("panto with a zoom", looks, (300, -200, 0.5))
    settled()
    cmd("bookmark set 2 4 1000 2000 1.5"); cmd("view 2")
    check("it is told", lambda: mon()["tags"][1]["bookmarks"], [{"n": 4, "x": 1000, "y": 2000, "zoom": 1.5}])
    cmd("bookmark goto 4")
    check("and gone to", looks, (1000, 2000, 1.5))
    cmd("view 1")
    check("the other tag is where it was", looks, (300, -200, 0.5))


def borders():
    """A border is as wide on every side, and there at every zoom."""
    start("open-ms 0\n close-ms 0\n move-ms 0\n view-ms 0\n focus-ms 0\n title-below-zoom 0")
    cmd("set border-width 1"); cmd('set focus-color "#00aa00"')
    W = paint("W", 301, 201, "d03030")
    green = (0, 0xaa, 0)

    def sides():
        """How many px of border there are left of, above, right of and below the window."""
        w, v = find("W"), view()
        x = int((w["x"] + 150 - v["x"]) * v["zoom"])
        y = int((w["y"] + 100 - v["y"]) * v["zoom"])
        now = shot()
        across, down = [now.getpixel((i, y)) for i in range(1280)], [now.getpixel((x, i)) for i in range(720)]
        return [sum(p == green for p in part) for part in (across[:x], down[:y], across[x:], down[y:])]
    for zoom, wide in [("1", 1), ("0.7", 1), ("0.33", 1), ("0.15", 1), ("1.37", 1), ("2", 2)]:
        for at in [100, 101, 103]:
            cmd(f"move {W} {at} {at + 1}"); cmd(f"zoom {zoom} 0 0"); cmd("panto 0 0")
            check(f"zoom {zoom}, at {at}", sides, [wide] * 4)


def capture():
    """What the capture protocols hand out: windows, the output, regions."""
    # Decorated and animated around the windows, none of which may show in a window's own capture.
    start(f'border-width 8\n border-shader "{os.getcwd()}/shaders/neon.glsl"\n'
          f' background-shader "{os.getcwd()}/shaders/aurora.glsl"')
    bar()
    B, S = paint("B", 300, 200, "3050d0"), paint("S", 300, 200, None, "--stripes")
    cmd(f"move {B} 700 100"); cmd(f"pin {B}"); cmd(f"move {S} 50 50"); cmd(f"window-scale {S} 0.5")
    settled()
    blue, strip = (0x30, 0x50, 0xd0), (0xee, 0xee, 0xee)
    need("B on screen", lambda: px(850, 200) == blue)

    def grab(*args):
        """Exit status, size printed, picture (None if it failed)."""
        out = SP + "/cap.ppm"
        if os.path.exists(out):
            os.remove(out)
        r = subprocess.run([CAPTURE, *map(str, args), out], env=wenv, capture_output=True, text=True, timeout=30)
        return (r.returncode, r.stdout.strip()), Image.open(out).convert("RGB") if os.path.exists(out) else None

    def light_blue(p):
        return p[0] > 90 and p[2] > 200 and p[1] > 100
    # Window previews (hyprland-toplevel-export, as Quickshell's ScreencopyView asks): the window alone,
    # at its own size, without uwc's border, shadow or zoom.
    res, im = grab("--title", "B")
    check("capture by toplevel handle", res, (0, "300x200"))
    check("the window's own pixels", im.getpixel((150, 100)), blue)
    check("its own frame at the corner, not uwc's border", light_blue(im.getpixel((2, 2))))
    check("the right way up: title strip at the top", (im.getpixel((150, 20)), im.getpixel((150, 190))[2] > 200),
          (strip, True))
    check("capture by uwc window id", grab("--id", B)[0], (0, "300x200"))
    check("an unknown window fails", grab("--id", 9999)[0][0], 2)
    # A copy that waits for damage is answered when the window has new content, not at once: S redraws
    # when its render scale changes, so a zoom releases it (zoom again in case it was not waiting yet).
    p = spawn([CAPTURE, "--title", "S", SP + "/cap2.ppm", "--again"], stdout=subprocess.PIPE, text=True)
    settle(1.0)
    check("a second copy waits for new content", p.poll(), None)
    for z in [3, 2] * 4:
        cmd(f"zoom {z} 0 0")
        if wait(lambda: p.poll() is not None, 2):
            break
    check("and comes once the window redraws", p.poll() is not None and "again after" in p.stdout.read())
    cmd("zoom 1 0 0"); settled()
    # Output capture (wlr-screencopy, what grim and Quickshell's monitor capture use).
    m = mon()
    whole = (0, f'{m["width"]}x{m["height"]}')
    res, im = grab("--output")
    check("screencopy of the whole output", res, whole)
    check("the bar where it is on screen", im.getpixel((600, 10)), BAR)
    check("pinned B where it is on screen", im.getpixel((850, 200)), blue)
    # The same through ext-image-copy-capture (what xdg-desktop-portal screen sharing uses): a window
    # through the toplevel list, and the whole output.
    res, im = grab("--ext-title", "B")
    check("ext capture of a window by toplevel handle", res, (0, "300x200"))
    check("ext window pixels", im.getpixel((150, 100)), blue)
    check("ext window the right way up", im.getpixel((150, 20)), strip)
    res, im = grab("--ext-output")
    check("ext capture of the whole output", res, whole)
    check("ext output: the bar where it is on screen", im.getpixel((600, 10)), BAR)
    check("ext output: pinned B where it is on screen", im.getpixel((850, 200)), blue)
    # A region exactly over B (pinned at 700,100, 300x200): B's own picture, top-left included, so the
    # region is taken from the right place (not mirrored vertically).
    res, im = grab("--region", 700, 100, 300, 200)
    check("screencopy of a region", res, (0, "300x200"))
    check("region centre is B", im.getpixel((150, 100)), blue)
    check("region top-left is B's light frame", light_blue(im.getpixel((3, 3))))
    check("region the right way up: B's title strip at its top", im.getpixel((150, 20)), strip)
    res, im = grab("--region", 0, 0, 100, 60)
    check("a region over the bar has the bar in its top rows", im.getpixel((50, 5)) != im.getpixel((50, 55)))
    check("a region off the output fails", grab("--region", 5000, 5000, 10, 10)[0][0], 2)
    # A window kept out of captures is black in them, by itself and on the screen, which goes on showing it.
    cmd('rule { match title="B"; hide-from-capture true }')
    for what, args, at in [("window", ["--title", "B"], (150, 100)), ("ext window", ["--ext-title", "B"], (150, 20)),
                           ("output", ["--output"], (850, 200)), ("ext output", ["--ext-output"], (715, 115))]:
        res, im = grab(*args)
        check(f"a secret window in a capture of the {what}", (res[0], im.getpixel(at)), (0, (0, 0, 0)))
    check("what is around it is there", im.getpixel((600, 10)), BAR)
    settle(0.3)
    check("the screen still shows it", px(850, 200), blue)
    cmd('rule { match namespace="bar"; hide-from-capture true }')
    res, im = grab("--output")
    check("a secret bar is not there at all", (res[0], BAR in [im.getpixel((x, 10)) for x in range(1280)]), (0, False))
    check("the screen shows that too", lambda: px(600, 10), BAR)
    # A shell that is started again says it again: that is one rule, and the last one counts.
    many = lambda: cmd("rules")["ipc"]
    was = many()
    cmd('rule { match namespace="bar"; hide-from-capture false }')
    cmd('rule { match namespace="bar"; hide-from-capture true }')
    check("the same rule again is not another one", many(), was + 1)
    res, im = grab("--output")
    check("the one said last counts", (res[0], BAR in [im.getpixel((x, 10)) for x in range(1280)]), (0, False))


def animations():
    """Open and close animations through the real frame loop, slow enough here for a screenshot to catch them."""
    start(f'border-width 8\n border-shader "{os.getcwd()}/shaders/neon.glsl"\n open-ms 3000\n close-ms 3000')
    yellow = (0xd0, 0xd0, 0x30)
    # A new window fades in over open-ms and ends up exactly its own colour; its reported position never moves.
    spawn([PAINT, "F", "300", "200", "d0d030"])
    w, vp = win("F"), view()
    x = int((w["x"] - vp["x"] + w["width"] / 2) * vp["zoom"])
    y = int((w["y"] - vp["y"] + w["height"] / 2) * vp["zoom"])

    def fading():
        p = px(x, y)  # before asking, so that "animating" was still true when it was taken
        return mon()["animating"] and p not in (ROOT, yellow)
    check("a new window is still fading in", fading)
    check("fade finished: animating off", lambda: mon()["animating"], False)
    check("and the window is fully its colour", lambda: px(x, y), yellow)
    # The window goes at once but its last frame stays, fading out over close-ms, shrunk about its centre,
    # until the canvas is empty.
    cmd(f"close {w['id']}")
    check("a closing window is gone from the state at once", lambda: find("F"), None)
    check("but its last frame is still fading", fading)
    check("close fade finished: animating off", lambda: mon()["animating"], False)
    check("and the canvas is empty where it was", lambda: px(x, y), ROOT)


def jump():
    """Hint mode (jump-hints, Mod+slash): the view zooms out and every window is labelled; every key goes to
    it; typing a label focuses that window and glides back to the zoom we came from; Escape puts it back."""
    start('open-ms 0\n close-ms 0\n move-ms 0\n view-ms 150\n focus-color "#00ff66"')
    A, B, E = paint("A", 400, 300, "d03030"), paint("B", 300, 200, "3050d0"), paint("E", 300, 200, "30d0d0")
    cmd(f"move {B} 700 100"); cmd(f"pin {B}"); cmd(f"move {E} 100 150"); cmd(f"move {A} 1800 1200")
    cmd("zoom 1 0 0"); settled()
    focus_x_window()
    z0 = view()["zoom"]

    def badges():
        """Labels are badges in the focus colour (borders are off, and nothing else has it)."""
        return sum(n for n, c in shot().getcolors(1 << 24) if c == (0, 255, 102))

    def hints():
        st = cmd("state")
        return st["hints"], st["monitors"][0]["viewport"]["zoom"]
    check("no badges before", badges(), 0)
    xdo("keydown", "Alt_L", "key", "slash", "keyup", "Alt_L")
    check("hint mode is up and the view zoomed out to show every window",
          lambda: (h := hints())[0] and h[1] < z0)
    check("hint labels are drawn as badges in the focus colour", lambda: badges() > 600)
    # Keys go to hint mode: 'q' is no label (ignored), and nothing reaches a client or a bind.
    xdo("key", "q"); settle()
    check("a key that is no label is ignored", hints()[0])
    xdo("key", "Escape")
    check("Escape puts the view back", hints, (False, z0))
    settled()
    xdo("keydown", "Alt_L", "key", "slash", "keyup", "Alt_L")
    need("hint mode again", lambda: hints()[0])
    xdo("key", "d")
    check("typing a label jumps: hint mode is over", lambda: hints()[0], False)
    check("and focuses one of the windows", cmd("state")["keyboard_focus"] is not None)
    check("the view is back at the zoom it came from", lambda: view()["zoom"], z0)


def blur():
    """A half-transparent black window (K) straddles the corner of a red one (W). Without blur the corner is
    sharp through it; with blur-radius it is smooth, and the right way up (the red is above the edge, so the
    pixel above the edge is the redder one). K's 10 px frame and its white strip are avoided, and W's own
    frame makes the red side lighter, so the checks are relative."""
    start("open-ms 0\n move-ms 0\n view-ms 0")
    W, K = paint("W", 400, 300, "d03030"), paint("K", 300, 300, "000000")
    vp = view()
    kx, ky = 200 + 400 - 75, 150 + 300 - 120  # W is 400x300 at 200,150: its right edge is a quarter into K, its bottom 0.4
    cmd(f"move {W} {vp['x'] + 200} {vp['y'] + 150}")
    cmd(f"move {K} {vp['x'] + kx} {vp['y'] + ky}")
    cmd('rule { match title="K"; opacity 0.5; corner-radius 0; shadow-size 0; border-width 0 }')
    settled()
    ex, ey = kx + 75, ky + 120  # the corner of W, in screen px at zoom 1

    def around():
        im = shot()
        return tuple(im.getpixel(p)[0] for p in [(ex - 8, ky + 45), (ex + 8, ky + 45), (kx + 30, ey - 8), (kx + 30, ey + 8)])

    def sharp():
        l, r, t, b = around()
        return l > 100, r < 20, t > 100, b < 20
    check("without blur the edge is sharp (red side, root side; right edge)", lambda: sharp()[:2], (True, True))
    check("without blur the edge is sharp (red side, root side; bottom edge)", lambda: sharp()[2:], (True, True))
    settle()
    l0, r0, t0, b0 = before = around()
    cmd('rule { match title="K"; blur-radius 30 }')
    wait(lambda: around() != before)
    settle()
    l, r, t, b = around()
    check("blur: the red side gets less red and the root side lighter (right edge)", (l < l0 - 10, r > r0 + 10), (True, True))
    check("blur: and the red side is still the redder one", l > r + 6)
    check("blur is the right way up (red above the edge, not below)", (t < t0 - 10, b > b0 + 10, t > b + 6), (True, True, True))
    cmd('rule { match title="K"; blur-radius 0 }')
    check("blur-radius 0 turns it off again", around, before)


def edges():
    """What is out of view is not drawn, but what sticks into view of it is, and it is all there when it comes back."""
    start("open-ms 0\n move-ms 0\n view-ms 0\n border-color \"#00ff00\"\n focus-color \"#00ff00\"\n offscreen-marks \"off\"")
    vp = view()
    W = paint("W", 400, 300, "d03030")
    place = lambda i, x, y: (cmd(f"move {i} {vp['x'] + x} {vp['y'] + y}"), settled())
    cmd("set border-width 20")
    place(W, -410, 200)
    check("only the border is in view", lambda: (px(4, 350), px(20, 350)), ((0, 255, 0), ROOT))
    cmd("set border-width 0"); cmd('set shadow-color "#000000ff"'); cmd("set shadow-size 60")
    check("only the shadow is", lambda: px(1, 350)[0] < ROOT[0] - 8 and px(100, 350) == ROOT)
    cmd("set shadow-size 0"); cmd("set shadow-offset-x 0")

    # A gradient that turns needs every frame, but not when nobody can see it.
    cmd("set border-width 4"); cmd('set border-gradient "#ff0000" "#0000ff"'); cmd('set focus-gradient "#ff0000" "#0000ff"')
    cmd("set border-spin-ms 1000")

    def frames():
        cmd("timing")
        settle(0.5)
        return cmd("timing")["scene"]["count"]
    place(W, 300, 200)
    check("a border that turns is drawn all the time", lambda: frames() > 5)
    place(W, -2000, 200)
    check("but not out of view", lambda: frames() < 3)
    place(W, 300, 200)
    check("and goes on when it is back", lambda: frames() > 5)
    cmd("set border-spin-ms 0"); cmd("set border-width 0")

    # The blur of a window that was away.
    K = paint("K", 300, 300, "000000")
    cmd('rule { match title="K"; opacity 0.5; blur-radius 30 }')
    place(W, 200, 150); place(K, 525, 330)
    edge = lambda: tuple(shot().getpixel((600 + d, 375))[0] for d in (-8, 8))
    need("a soft edge", lambda: (e := edge())[0] > e[1] + 6 and e[1] > 26)
    settle()
    before = edge()
    place(K, 5000, 330)
    check("the blurred window is gone", lambda: edge()[0] > 180)
    place(K, 525, 330)
    check("and blurs as before when it is back", edge, before)
    # Half out of view on the right: what is just beyond the edge counts for the blur.
    place(K, 1130, 330); place(W, 1290, 200)
    check("a blur takes in what is just out of view", lambda: px(1276, 420)[0] > px(1180, 420)[0] + 6)


def picture():
    """background-image: tiled, once and filling, panned and zoomed, faded in and read again when it changes."""
    start("open-ms 0\n move-ms 0\n view-ms 0\n layer-ms 0")
    R, B, G, Y = (200, 30, 30), (30, 30, 200), (30, 180, 30), (200, 200, 30)

    def four(name, *colors, size=40, **kw):
        im = Image.new("RGB", (size, size))
        for i, c in enumerate(colors):
            im.paste(c, (i % 2 * size // 2, i // 2 * size // 2, (i % 2 + 1) * size // 2, (i // 2 + 1) * size // 2))
        im.save(f"{SP}/{name}", **kw)
        return f"{SP}/{name}"

    def points(*ps):
        def look():
            im = shot()
            return [im.getpixel(p) for p in ps]
        return look

    a = four("a.png", R, B, G, Y)
    move(1200, 700)
    cmd(f'set background-image "{a}"')
    check("tiled", points((10, 10), (30, 10), (10, 30), (30, 30), (50, 50), (1210, 610)), [R, B, G, Y, R, R])
    check("without seams", points((0, 0), (39, 0), (40, 0), (79, 39), (80, 40)), [R, B, R, Y, R])
    cmd("panto 20 0")
    check("it pans", points((10, 10), (30, 10), (10, 30)), [B, R, Y])
    cmd("zoom 2"); cmd("panto -80000 40000")
    check("it zooms", points((10, 10), (50, 10), (10, 50), (50, 50), (90, 10)), [R, B, G, Y, R])
    # A tile of less than a pixel has no colours left but their average; without smaller copies it would be any of them.
    cmd("home"); cmd("set background-image-scale 0.02")
    grey = tuple(round(sum(c[i] for c in (R, B, G, Y)) / 4) for i in range(3))
    near = lambda p, q, by: all(abs(x - y) <= by for x, y in zip(p, q))
    check("tiny it is smooth", lambda: all(near(p, grey, 3) for p in points((300, 300), (301, 302), (307, 309))()))
    cmd("set background-image-scale 2")
    check("background-image-scale", points((10, 10), (50, 10), (90, 90)), [R, B, R])
    cmd("set background-image-scale 1"); cmd("set background-image-parallax 0.5"); cmd("panto 40 0")
    check("background-image-parallax", points((10, 10), (30, 10)), [B, R])
    cmd("set background-image-parallax 1"); cmd('set background-image-mode "once"'); cmd("panto -100 -100")
    check("once", points((110, 110), (130, 130), (150, 110), (90, 110)), [R, Y, ROOT, ROOT])
    cmd('set background-image-mode "fill"')
    # 1280x800 out of 1280x1280: the middle of it.
    check("fill", points((10, 10), (600, 360), (680, 360), (600, 440), (680, 440)), [R, R, B, G, Y])
    # A window is over it, a tag has its own, and a changed file is read again on a reload.
    W = paint("W", 400, 300, "ffffff")
    cmd(f"move {W} 0 0"); cmd("home")
    check("windows lie on it", points((200, 150), (700, 360)), [(255, 255, 255), B])
    cmd("view 2")
    check("on another tag too", points((200, 150)), [R])
    jpg = four("b.jpg", G, G, Y, Y, size=64, quality=95)
    with open(SP + "/scen.kdl", "a") as f:
        f.write(f'tag 2 {{ background-image "{jpg}" }}\noptions {{ background-image "{a}"; layer-ms 0; '
                'background-image-mode "fill" }\n')
    cmd("reload")
    check("a tag's own, a JPEG", lambda: near(px(200, 150), G, 6) and near(px(200, 700), Y, 6))
    cmd("view 1")
    check("the other tag's", points((700, 360)), [B])
    spaced = four("a b.png", Y, Y, Y, Y)
    cmd(f"tag-picture 1 {spaced}"); cmd(f"tag-picture 2 {spaced}")
    check("one for this tag over IPC", points((700, 360), (600, 500)), [Y, Y])
    cmd("reload")
    check("also after a reload", points((700, 360)), [Y])
    cmd("view 3")
    check("not for others", points((700, 360)), [B])
    cmd("view 2")
    check("the one in the config goes before it", lambda: near(px(200, 150), G, 6))
    cmd("view 1"); cmd("tag-picture 1 off")
    check("no longer", points((700, 360)), [B])
    four("a.png", R, G, B, Y)
    os.utime(a, (1, 1))
    check("read again when the file changes", points((700, 360), (600, 500)), [G, B])
    cmd('set background-image "nowhere.png"')
    check("a missing file is reported", lambda: any("nowhere.png" in f for f in cmd("state")["shader_errors"]))
    check("and shows nothing", points((700, 600)), [ROOT])
    # One fades over into the other: never through the colour behind them.
    white, near_white = four("w.png", *[(250, 250, 250)] * 4), four("v.png", *[(230, 230, 230)] * 4)
    cmd(f'set background-image "{white}"')
    check("white", points((700, 600)), [(250, 250, 250)])
    cmd("set layer-ms 400")
    cmd(f'set background-image "{near_white}"')
    seen = set()
    need("the other one", lambda: seen.add(p := px(700, 600)[0]) or p == 230)
    check("it fades over", (len(seen) > 2, min(seen) >= 230), (True, True))
    cmd('set background-image ""')
    check("and away", points((700, 600)), [ROOT])
    need("the end of it", lambda: not cmd("state")["monitors"][0]["animating"])


def backdrop():
    """What is on the canvas behind the windows: the grid, zones, a shader that does not move by itself."""
    start("open-ms 0\n close-ms 0\n move-ms 0\n view-ms 0")
    cmd('set root-color "#000000"')
    cmd("set background-grid-color \"#00ff00\""); cmd("set background-grid-size 100")
    cmd("panto -50 -50")
    black, green = (0, 0, 0), (0, 255, 0)
    # Points of the grid on the screen at 50, 150, 250...
    around = lambda: [px(*p) == green for p in ((150, 250), (153, 250), (150, 247), (200, 250), (150, 200), (200, 200))]
    check("no grid to begin with", around, [False] * 6)
    cmd("set background-grid \"dots\"")
    check("dots", around, [True] + [False] * 5)
    cmd("set background-grid \"crosses\"")
    check("crosses", around, [True, True, True, False, False, False])
    cmd("set background-grid \"lines\"")
    check("lines", around, [True] * 5 + [False])
    # It moves with the canvas and gets no denser than can be seen.
    cmd("pan 50 50")
    check("panned", lambda: (px(100, 200), px(150, 250)), (green, black))
    cmd("zoom 0.1 0 0"); cmd("panto 0 0")
    check("zoomed out", lambda: [px(x, 100 + 17) == green for x in (0, 10, 20, 40, 80, 81)],
          [True, False, False, True, True, False])
    cmd("zoom 1 0 0"); cmd("panto 100000 -100000")
    check("far away", lambda: (px(100, 200), px(150, 250)), (green, black))
    W = paint("W", 200, 200, "d03030")
    cmd(f"move {W} 100100 -99800"); settled()
    check("behind the windows", lambda: px(200, 300), (0xd0, 0x30, 0x30))
    cmd("set background-grid \"none\""); cmd(f"close {W}")

    # A shader without `time` shows the canvas where the view is now, not where it was.
    half = write("half.glsl", "vec4 background(vec2 p, vec2 size, float time, vec2 view, float zoom) "
                              "{ return vec4(0.0, 0.0, step(500.0, view.x + p.x / zoom), 1.0); }\n")
    cmd("panto 0 0"); cmd(f'set background-shader "{half}"')
    blue = (0, 0, 255)
    check("a shader", lambda: (px(400, 300), px(600, 300)), (black, blue))
    cmd("panto 200 0")
    check("a shader that is panned", lambda: (px(200, 300), px(400, 300), px(600, 300)), (black, blue, blue))
    cmd('set background-shader ""')

    # Zones show when zoomed out, behind the windows.
    cmd("panto 0 0"); cmd("set zone-color \"#ffff00\"")
    cmd("zone set 1 1000 1000 2000 1000 here")
    yellow = (255, 255, 0)
    outline = lambda: [px(*p) == yellow for p in ((300, 100), (100, 150), (299, 150), (200, 199), (200, 150), (98, 150))]
    check("not at zoom 1", outline, [False] * 6)
    cmd("zoom 0.1 0 0"); cmd("panto 0 0")
    check("the outline of a zone", outline, [False, True, True, True, False, False])
    name = lambda: sum(n for n, p in shot().crop((104, 104, 190, 125)).getcolors() if p == yellow)
    check("and its name", lambda: name() > 60)
    cmd("view 2"); cmd("zoom 0.1 0 0"); cmd("panto 0 0")
    check("not on another tag", outline, [False] * 6)
    cmd("view 1"); cmd("zone remove here")
    check("removed", outline, [False] * 6)


def titles():
    """Zoomed out far, windows say what they are."""
    start("open-ms 0\n move-ms 0\n view-ms 0\n title-below-zoom 0.4\n focus-color \"#00aa00\"")
    A, B = paint("Reading", 1600, 1000, "d03030"), paint("Writing", 1600, 1000, "3050d0")
    cmd(f"move {A} 0 0"); cmd(f"move {B} 2000 0"); cmd(f"focus {B}")
    move(1200, 700)
    cmd("home")

    def colors(x, y):
        """What is in the middle of a window: letters (white), the box behind them, the window."""
        im = shot().crop((x - 40, y - 12, x + 40, y + 12))
        got = {c for _, c in im.getcolors(80 * 24)}
        return ("letters" if (255, 255, 255) in got else "", "focused" if (0, 170, 0) in got else "")
    check("no titles close by", lambda: colors(640, 400), ("", ""))
    # (At home only A shows, which has the keyboard there.)
    cmd("zoom 0.25"); cmd(f"focus {B}"); cmd("zoom 0.25"); cmd("panto 0 0")
    # 400x250 each, at 0,0 and at 500,0.
    check("a title in the middle", lambda: colors(200, 125), ("letters", ""))
    check("the one in use stands out", lambda: colors(700, 125), ("letters", "focused"))
    check("the window is around it", at(100, 60), "red")
    cmd("panto 800 0")
    check("in the part that is on the screen", lambda: colors(100, 125), ("letters", ""))
    cmd("panto 0 0"); cmd(f"move {B} 400 200")
    check("under what covers it", lambda: colors(200, 125), ("", ""))
    cmd("set title-below-zoom 0")
    check("off", lambda: colors(300, 175), ("", ""))
    # Nothing happens now, so nothing is to be done. (Asking the host for frames all the time took a whole core.)
    def ticks():
        fields = open(f"/proc/{uwc_proc.pid}/stat").read().rsplit(")", 1)[1].split()
        return int(fields[11]) + int(fields[12])
    settled(); settle()
    before = ticks()
    time.sleep(1)
    check("at rest it uses no CPU", ticks() - before < 0.2 * os.sysconf("SC_CLK_TCK"), True)


def tabs():
    """Windows that share a frame: only one of them is drawn, with a strip above it for all."""
    start("open-ms 0\n close-ms 0\n move-ms 0\n view-ms 0\n focus-ms 0\n border-width 4\n focus-color \"#00aa00\"\n border-color \"#777777\"\n"
          " tab-height 24\n tab-color \"#202060\"\n urgent-color \"#ff8800\"\n")
    A, B = paint("Reading", 400, 300, "d03030"), paint("Writing", 400, 300, "3050d0")
    cmd(f"move {A} 100 100"); cmd(f"move {B} 700 400")
    move(1200, 700)
    strip = lambda: [px(*p) for p in ((110, 76), (490, 76), (300, 65))]
    green, blue, black = (0, 170, 0), (32, 32, 96), (32, 32, 32)
    check("no tabs over one window", strip, [black] * 3)
    cmd(f"tab-into {B} {A}")
    check("the other has the frame", at(300, 200), "blue")
    check("and its own place no more", lambda: px(800, 450), black)
    # From 96 (with the border) to 504, 24 high, above the border at 96: one half each.
    check("a tab each, the one that shows in the color of the border", strip, [blue, green, black])
    check("up to the border, and as wide", lambda: [px(100, 94), px(97, 80), px(502, 80), px(507, 80)], [blue, blue, green, black])
    white = lambda x: (255, 255, 255) in {c for _, c in shot().crop((x, 72, x + 200, 96)).getcolors(200 * 24)}
    check("with their titles", lambda: (white(97), white(302)), (True, True))
    # A click on the other one.
    move(150, 80); xdo("click", "1")
    check("a click shows it", at(300, 200), "red")
    check("the strip follows", strip, [green, blue, black])
    cmd(f"focus {B}")
    check("the keyboard too", at(300, 200), "blue")
    move(1200, 700); cmd(f"urgent {A}")
    check("it wants attention", strip, [(255, 136, 0), green, black])
    cmd(f"focus {A}"); cmd("zoom 0.5"); cmd("panto 0 0")
    check("zoomed along with the window", lambda: [px(55, 38), px(245, 38), px(55, 32)], [green, blue, black])
    cmd("home"); cmd("panto 0 0"); cmd(f"fullscreen {A}")
    check("none in fullscreen", lambda: {px(*p) for p in ((110, 76), (490, 76), (450, 185))} & {green, blue}, set())
    cmd(f"unfullscreen {A}")
    check("back", strip, [green, blue, black])
    cmd(f"tab-out {A}")
    check("gone with the last tab but one", lambda: px(490, 76) in (black, (208, 48, 48)))


def glass():
    """A bar that asks for blur behind parts of itself (ext-background-effect). It lies over the right edge of a
    red window: along that edge the picture is sharp where there is no blur and smooth where there is."""
    start("open-ms 0\n move-ms 0\n view-ms 0\n blur-radius 20")
    W = paint("W", 400, 600, "d03030")
    vp = view()
    cmd(f"move {W} {vp['x'] + 200} {vp['y'] - 60}")
    settled()
    before = px(400, 95)
    p = spawn([PAINT, "--glass", "100"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    need("the bar", lambda: px(400, 95) != before)

    def tell(*lines):
        for line in lines:
            print(line, file=p.stdin, flush=True)
            p.stdout.readline()

    def smooth(*ys):
        """Whether the edge at x 600 is smooth, at each of these heights."""
        im = shot()
        step = lambda y, d: im.getpixel((599 - d, y))[0] - im.getpixel((600 + d, y))[0]
        # Sharp: all of the step from red to root is between two pixels.
        return "".join("s" if step(y, 1) < 0.6 * step(y, 14) else "|" for y in ys)
    ys = (20, 45, 55, 65, 80, 130)
    check("a bar that asks for nothing gets no blur", lambda: smooth(*ys), "||||||")
    tell("region +0,0,700,100 +500,0,780,100 -0,40,1280,30")
    settle()
    check("a region waits for the surface's commit", smooth(*ys), "||||||")
    tell("commit")
    check("blur in the region, none in its hole", lambda: smooth(*ys), "s|||s|")
    tell("region +0,0,1280,100 -0,60,1280,10", "commit")
    check("another hole in the same box", lambda: smooth(*ys), "sss|s|")
    tell("region +-9,-9,2147483647,2147483647", "commit")
    check("all of the bar, and not beyond it", lambda: smooth(*ys), "sssss|")
    tell("region", "commit")
    check("and none again", lambda: smooth(*ys), "||||||")
    # A rule gives a bar what windows have: blur, corners, a border, a shadow, opacity.
    corner, below = px(1, 1), px(900, 103)
    cmd('rule { match namespace="gl*"; blur-radius 20 }')
    check("a rule blurs behind all of it", lambda: smooth(*ys), "sssss|")
    cmd('rule { match namespace="glass"; corner-radius 20 }')
    check("and rounds its corners", lambda: (px(1, 1) != corner, px(1, 1)), (True, ROOT))
    cmd('rule { match namespace="glass"; border-width 6; border-color "#20d020" }')
    check("a border", lambda: px(900, 103), (0x20, 0xd0, 0x20))
    cmd('rule { match namespace="glass"; border-width 0; corner-radius 0; shadow-size 30; shadow-color "#000000" }')
    check("a shadow", lambda: 0 < sum(below) - sum(px(900, 103)))
    cmd('rule { match namespace="glass"; opacity 0; shadow-size 0; blur-radius 0 }')
    check("opacity", lambda: px(900, 50), ROOT)
    cmd("rule clear")
    check("and it is as it was", lambda: (px(1, 1), px(900, 103), smooth(*ys)), (corner, below, "||||||"))
    p.kill()

    # A window that asks, with no blur-radius of its own: the same, in its own region, at any zoom.
    cmd("set blur-radius 0")
    p = spawn([PAINT, "--glass", "300", "window"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    G = need("the window", lambda: next((w["id"] for w in cmd("state")["windows"] if w["title"] == "glass"), None))
    cmd('rule { match title="glass"; corner-radius 0; shadow-size 0; border-width 0 }')
    cmd(f"move {G} {vp['x'] + 550} {vp['y'] + 100}"); settled()
    ys = (90, 120, 240, 260, 380, 410)
    check("a window that asks for nothing gets no blur", lambda: smooth(*ys), "||||||")
    tell("region +0,0,300,300 -0,150,300,20", "commit")
    check("a window's own region", lambda: smooth(*ys), "|ss|s|")
    tell("region +0,150,300,150", "commit")
    check("another one", lambda: smooth(*ys), "|||ss|")
    cmd("set requested-blur-radius 0")
    check("not when that is switched off", lambda: smooth(*ys), "||||||")
    cmd("set requested-blur-radius 12")
    # Its menu, over the window at its top left, asks for itself.
    tell("menu")
    check("a menu's own blur", lambda: smooth(*ys), "|s|ss|")
    # The menu and the window each let half of the light through; the menu is there once, not twice.
    im, light = shot(), lambda im, y: sum(im.getpixel((599 - x, y))[0] for x in (24, 25, 26)) / 3
    check("and is drawn once", 0.4 < light(im, 150) / light(im, 210) < 0.6)
    # What uwc makes of menus: see-through ones, all of them blurred, round corners.
    rule = lambda look: cmd('rule { match title="glass"; ' + look + " }")
    cmd("set requested-blur-radius 0")
    rule("menu-opacity 0; menu-blur-radius 12")
    check("menu-blur-radius and menu-opacity", lambda: (smooth(*ys), light(im := shot(), 150) / light(im, 210) > 0.8), ("|s||||", True))
    rule("menu-opacity 1; menu-blur-radius 0; menu-corner-radius 40")
    # The menu's corner, its top edge, and the window beside it.
    seen = lambda: [im.getpixel(p)[0] for im in [shot()] for p in ((553, 103), (584, 103), (553, 230))]
    check("menu-corner-radius", lambda: (c := seen()) and c[0] == c[2] and c[1] < 0.6 * c[2])
    rule("menu-corner-radius 0")
    cmd("set requested-blur-radius 12")
    cmd(f"zoom 0.5 {600} {250}"); settled()
    check("at zoom 0.5", lambda: smooth(170, 180, 220, 230, 245, 255, 320, 330), "|ss||ss|")


def fades():
    """Layer surfaces fade in and out (`layer-ms`); a gliding window swings past its place (`bounce`)."""
    start("open-ms 0\n close-ms 0\n move-ms 0\n view-ms 0\n layer-ms 1200")
    bright = lambda: px(600, 50)[0]
    spawn([PAINT, "--wallpaper", "f0f0f0"])
    check("a wallpaper fades in", lambda: 60 < bright() < 200)
    check("all the way", bright, 0xf0)
    p = spawn([PAINT, "--glass", "100"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    check("a bar as well", lambda: 130 < bright() < 220)
    check("until it is there", bright, 0x78)
    print("close", file=p.stdin, flush=True)
    check("and out", lambda: 140 < bright() < 220)
    check("until it is gone", bright, 0xf0)
    p.kill()
    cmd('rule { match layer="top"; layer-ms 0 }')
    p = spawn([PAINT, "--glass", "100"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    check("a rule: at once", bright, 0x78)
    print("close", file=p.stdin, flush=True)
    check("and gone", bright, 0xf0)
    p.kill()
    cmd("set layer-ms 0")

    W = paint("W", 200, 200, "d03030")
    cmd(f"move {W} 100 200"); settled()
    cmd("set move-ms 800"); cmd("set bounce 0.8")
    red = (0xd0, 0x30, 0x30)
    beyond = lambda: px(730, 300) == red
    cmd(f"move {W} 500 200")
    check("a bouncing window goes past its place", beyond)
    settled()
    check("and comes back to it", (beyond(), px(650, 300)), (False, red))
    # A window that is left alone fades to the background, without anything else happening.
    cmd("rule { match unused=2; inactive-dim 0.5 }")
    paint("U", 100, 100, "30d030")
    check("not yet", lambda: px(650, 300), red)
    check("a window that was not used for a while is darker", lambda: px(650, 300), (0x68, 0x18, 0x18))
    cmd(f"focus {W}")
    check("until it is used", lambda: px(650, 300), red)


def dnd():
    """A drag-and-drop between clients shows its icon at the pointer, over everything, until the drop."""
    start("open-ms 0\n close-ms 0\n move-ms 0\n view-ms 0")
    D, B = paint("D", 300, 200, "d03030", "--dragger"), paint("B", 300, 200, "3050d0")
    cmd(f"move {D} 100 100"); cmd(f"move {B} 700 100"); settled()
    green = (0x20, 0xd0, 0x20)
    # The icon is 60x40, 10 px right of and below the pointer; the cursor's own picture is up to 24 px.
    move(200, 200)
    xdo("mousedown", 1)
    check("the icon is at the pointer", lambda: (px(260, 240), px(275, 240)), (green, (0xd0, 0x30, 0x30)))
    move(800, 200)
    check("and follows it over another window", lambda: (px(860, 240), px(260, 240)), (green, (0xd0, 0x30, 0x30)))
    xdo("mouseup", 1)
    check("the drop takes it away", at(860, 240), "blue")
    # The windows are half as large and closer together; the icon is as it was.
    cmd("zoom 0.5 0 0"); settled()
    move(100, 100)
    xdo("mousedown", 1)
    check("zoomed out, the icon is at the pointer too", lambda: px(160, 140), green)
    move(400, 100)
    check("and over the other window", lambda: (px(460, 140), px(160, 140)), (green, (0xd0, 0x30, 0x30)))
    xdo("mouseup", 1)
    check("and gone after the drop", at(460, 140), "blue")


def aim():
    """A game of Xwayland (Proton's too) that looks around with the mouse, or only keeps it in its window."""
    if not shutil.which("Xwayland"):
        print("SKIP aim: no Xwayland here", flush=True)
        return
    start("open-ms 0\n close-ms 0\n move-ms 0\n view-ms 0")
    display = need("Xwayland", lambda: cmd("state")["x11_display"])
    app = spawn([XPAINT, "Game", "300", "200", "d03030"], env=dict(wenv, DISPLAY=display), stdin=subprocess.PIPE, text=True)
    win("Game")
    title = lambda: cmd("state")["windows"][0]["title"]
    cursor = lambda: tuple(round(cmd("state")["cursor"][k]) for k in "xy")

    def tell(line):
        print(line, file=app.stdin, flush=True)
    move(200, 180)
    # Only kept in the window: the pointer goes on moving, and the movement goes on where the pointer cannot.
    tell("hold")
    check("a game keeps the pointer in its window", title, "hold SUCCESS")
    xdo("mousemove", 230, 160)
    check("and hears how far the mouse moves", title, "moved 30,-20")
    check("the pointer goes along", cursor, (230, 160))
    xdo("mousemove", 600, 160)
    check("also at the edge", title, "moved 400,-20")
    check("where the pointer stays", cursor, (399, 160))
    xdo("mousemove", 640, 160)
    check("and on it goes", title, "moved 641,-20")
    tell("let-go")
    move(200, 180)
    # (Before it asks for more: heard of after that, it would be a movement of the next part.)
    check("and hears of the way back", title, "moved 442,0")
    # Looking around: the pointer is not shown and stays where it is.
    tell("aim")
    check("a game takes the pointer to look around", title, "aim SUCCESS")
    check("it is in the middle", cursor, (250, 200))
    # (All it moved since the start: also on the way back to 200,180.)
    xdo("mousemove", 290, 170)
    check("and hears how far the mouse moves", title, "moved 482,-30")
    check("the pointer is not shown", lambda: cmd("state")["cursor"]["hidden"], True)
    # (Its pointer, which X moves along, has come to the edge of the window by then.)
    for i in range(1, 5):
        was = title()
        xdo("mousemove", 700 + i, 170)
        # (One at a time: two that wait together are one movement.)
        need("the next movement", lambda: title() != was)
    check("however far", lambda: int(title().split()[1].split(",")[0]) > 1500, True)
    check("it still has the pointer", lambda: cmd("state")["cursor"].get("under"), f"window:{cmd('state')['windows'][0]['id']}")


def x11():
    """X11 windows (Xwayland): programs get DISPLAY, menus are on top, maximize, resizing by the top left corner."""
    if not shutil.which("Xwayland"):
        print("SKIP x11: no Xwayland here", flush=True)
        return
    start("open-ms 0\n close-ms 0\n move-ms 0\n view-ms 0\n}\n"
          "binds { F12 { send-key \"F9\" \"xpaint\"; } }\n"
          "hooks { tag-change \"echo $DISPLAY > $XDG_RUNTIME_DIR/display\"\n"
          "window-open \"echo $UWC_TITLE >> $XDG_RUNTIME_DIR/opened\"")
    display = need("Xwayland", lambda: cmd("state")["x11_display"])
    cmd("view 2"); cmd("view 1")
    said = SP + "/run/display"
    check("programs are told its display", lambda: os.path.exists(said) and open(said).read().strip(), display)
    app = spawn([XPAINT, "X", "300", "200", "d03030", "0"], env=dict(wenv, DISPLAY=display), stdin=subprocess.PIPE, text=True)

    def tell(line):
        print(line, file=app.stdin, flush=True)

    def rect():
        w = find("X")
        return round(w["x"]), round(w["y"]), w["width"], w["height"]

    X = win("X")["id"]
    check("it opens where it asked", rect, (100, 100, 300, 200))
    check("and is drawn", at(250, 250), "red")
    # Among tabs, with a Wayland window: each is drawn, clicked and as large as the frame in turn.
    P = paint("P", 300, 200, "50d050")
    cmd(f"move {P} 700 300"); cmd(f"tab-into {X} {P}")
    check("an X11 window has the frame", lambda: (rect(), color(px(850, 400))), ((700, 300, 300, 200), "red"))
    cmd(f"focus {P}")
    check("and another shows", lambda: (color(px(850, 400)), color(px(250, 250)) == "red"), (str((80, 208, 80)), False))
    cmd(f"focus {X}"); cmd(f"resize {X} 340 240"); cmd(f"move {X} 600 300")
    check("moved and resized there", lambda: (rect(), color(px(930, 530))), ((600, 300, 340, 240), "red"))
    move(700, 400)
    check("the pointer is on it", lambda: cmd("state")["cursor"].get("under"), f"window:{X}")
    cmd(f"tab-out {X}"); cmd(f"close {P}"); cmd(f"resize {X} 300 200"); cmd(f"move {X} 100 100")
    check("out again", rect, (100, 100, 300, 200))
    spawn([PAINT, "--wallpaper", "3050d0"])
    check("a wallpaper is behind it", lambda: (color(px(250, 250)), color(px(600, 600))), ("red", "blue"))
    tell("menu 350 250 200 100 20d020")
    check("its menu is drawn over it and past its edge", lambda: (px(375, 275), px(500, 325)), ((0x20, 0xd0, 0x20),) * 2)
    tell("close")
    check("and gone when it closes", at(375, 275), "red")

    # It lives on the canvas: it moves with the view and grows with it, and so do its menus.
    check("it is not pinned", find("X")["pinned"], False)
    green = (0x20, 0xd0, 0x20)
    tell("menu-at 280 150 100 100 20d020")
    check("a menu where the program meant it", lambda: (px(385, 255), px(475, 345)), (green, green))
    cmd("pan -200 0")
    check("moves along with the view", lambda: (px(585, 255), px(675, 345), color(px(385, 255))), (green, green, "red"))
    cmd("zoom 1.5 0 0"); cmd("panto 0 0")
    # The window is at 150,150 now and half as large again; the menu goes from 570,375 to 720,525.
    check("and is as large as its window", lambda: (px(575, 380), px(715, 520), color(px(565, 370)), color(px(725, 530))),
          (green, green, "red", "blue"))
    move(690, 420)
    xdo("click", 1)
    check("a press on it arrives at the right place", lambda: (px(685, 415), px(685, 400)), ((255, 255, 255), green))
    tell("close")
    check("the menu is gone", lambda: color(px(685, 415)), "blue")

    def told():
        tell("where")
        settle(0.05)
        return next((w["title"] for w in cmd("state")["windows"] if w["title"].startswith("at ")), "")
    check("it learns where it is on the screen now", told, "at 150,150")
    tell("title X")
    need("its title back", lambda: find("X"))
    cmd("zoom 1 0 0"); cmd("panto 0 0")

    # Rules, hooks and a free spot, like other windows.
    cmd('rule { match app-id="xpaint"; open { size 260 140; tag 1 3 } }')
    spawn([XPAINT, "Y", "300", "200", "30d030"], env=dict(wenv, DISPLAY=display, XPAINT_FREE="1"))
    Y = need("another", lambda: find("Y"))
    check("the rules count", (Y["width"], Y["height"], Y["tags"]), (260, 140, 5))
    check("it does not cover the first", Y["x"] >= 400 or Y["x"] + 260 <= 100 or Y["y"] >= 300 or Y["y"] + 140 <= 100)
    check("its hook ran", lambda: os.path.exists(SP + "/run/opened") and "Y" in open(SP + "/run/opened").read(), True)
    cmd(f"close {Y['id']}")
    need("it to close", lambda: find("Y") is None)
    cmd("panto 0 0")

    move(110, 110)
    xdo("mousedown", 1)
    # The app asks after the press; what the pointer does before uwc heard it is not part of the drag.
    need("the resize to begin", lambda: cmd("state")["cursor"].get("shape") == "nw-resize")
    move(60, 80)
    check("its top left corner follows the pointer", rect, (50, 70, 350, 230))
    xdo("mouseup", 1)
    check("drawn at its new size", lambda: (color(px(70, 110)), color(px(390, 290))), ("red", "red"))

    tell("maximize")
    check("its own button maximizes it", rect, (0, 0, 1280, 800))
    # (uwc's window is taller than the X screen it is in.)
    check("over the whole screen", lambda: (color(px(5, 5)), color(px(1270, 710))), ("red", "red"))
    tell("unmaximize")
    check("and puts it back", rect, (50, 70, 350, 230))
    check("drawn there", lambda: (color(px(70, 110)), color(px(1270, 710))), ("red", "blue"))
    focus_x_window()
    xdo("key", "a")
    check("what is typed reaches it", lambda: px(300, 200), (0x20, 0xd0, 0x20))
    # A key for a program that does not have the keyboard: the X server has to believe that it does.
    tell("hotkey 75")
    paint("Front", 900, 400, "30d030")
    front = win("Front")["id"]
    cmd(f"focus {front}")
    cmd("key down 88")
    check("a hotkey of an X11 program works in the background", lambda: find("down") is not None, True)
    cmd("key up 88")
    check("until it is let go", lambda: find("up") is not None, True)
    check("the focus did not move", find("Front")["focused"], True)
    tell("title X")
    cmd(f"close {front}")
    # Bars follow along through `subscribe`.
    news = SP + "/run/news"
    with open(news, "w") as f:
        spawn(["./target/debug/uwc", "msg", "subscribe"], stdout=f)
    hears = lambda text: text in open(news).read()
    check("a subscriber starts with the state", lambda: hears('"X"'), True)
    tell("title Renamed")
    check("a new title is news", lambda: hears('"Renamed"'), True)
    paint("W", 100, 100, "30d030")
    tell("urgent")
    check("so is wanting attention", lambda: find("Renamed")["urgent"], True)
    cmd(f"close {X}")
    check("it closes", lambda: find("Renamed"), None)

    # Xwayland falls over: its windows are gone, programs started after that work again.
    spawn([XPAINT, "Z", "300", "200", "d03030", "0"], env=dict(wenv, DISPLAY=display))
    win("Z")
    servers = lambda: [int(p) for p in subprocess.run(["pgrep", "-P", str(uwc_proc.pid), "Xwayland"], text=True,
                                                      capture_output=True).stdout.split()]
    first = servers()
    os.kill(first[0], signal.SIGKILL)
    check("the windows of an X server that died are gone", lambda: find("Z"), None)
    need("a new X server", lambda: servers() and servers() != first)
    check("it has the same display", lambda: cmd("state")["x11_display"], display)
    spawn([XPAINT, "V", "300", "200", "30d030"], env=dict(wenv, DISPLAY=display))
    check("and X11 programs work again", lambda: find("V") is not None, True)


def ime():
    """An input method's list of candidates is drawn over the windows, under the one that is typed into."""
    start("open-ms 0\n close-ms 0\n move-ms 0\n view-ms 0")
    B, A = paint("B", 400, 200, "3050d0"), paint("A", 300, 200, "d03030")
    cmd(f"move {A} 100 100"); cmd(f"move {B} 100 310"); settled()
    check("the other window is below it", at(150, 380), "blue")
    spawn([PAINT, "--ime"])
    check("the candidates cover it", lambda: (px(150, 340), px(450, 340)), ((0x20, 0xd0, 0x20), (0x30, 0x50, 0xd0)))
    # An app that says where its text cursor is (50,30, 2x20) gets them right under it, at any zoom, on the screen.
    T, green = paint("T", 300, 200, "d03030", "--typing"), (0x20, 0xd0, 0x20)
    cmd(f"move {T} 600 100")
    check("under the text cursor", lambda: (px(655, 155), px(655, 145), px(645, 155)), (green, (0xd0, 0x30, 0x30), (0xd0, 0x30, 0x30)))
    cmd("zoom 0.5 0 0")
    check("also when zoomed out", lambda: (px(330, 80), px(330, 70)), (green, (0xd0, 0x30, 0x30)))
    cmd("home"); cmd(f"move {T} 600 680")  # (uwc's window is 800 px high.)
    check("above it when there is no room below", lambda: (px(655, 620), px(655, 700), px(645, 715)), (green, green, (0xd0, 0x30, 0x30)))


def notice():
    """What is wrong with the config is on the screen until it is clicked away or fixed; so is the key mode."""
    start("nonsense 1\n}\nmode \"resize\" { Escape { leave-mode; } }\nbinds { Alt+R { enter-mode \"resize\"; } }\noptions {")
    # The box is at the top in the middle, 12 px down, with a red frame of 2 px.
    frame, bg = (230, 64, 77), lambda p: p[0] > p[1] + 15
    check("the error is shown", lambda: (px(640, 13), bg(px(640, 16))), (frame, True))
    move(640, 30)
    xdo("click", 1)
    check("a click hides it", at(640, 13), "root")
    with open(SP + "/scen.kdl") as f:
        good = f.read().replace("nonsense 1", "border-width 3")
    write("scen.kdl", good.replace("border-width 3", "rubbish 1"))
    check("another error is shown again", lambda: px(640, 13), frame)
    write("scen.kdl", good)
    check("and it goes when that is fixed", at(640, 13), "root")
    check("(the fixed config is in use)", lambda: cmd("get border-width")["value"], 3)
    focus_x_window()
    cmd("set message-scale 12")  # uwc's window is 800 px high, so only a big label is on the X screen
    xdo("key", "alt+r")
    need("the mode", lambda: cmd("state")["key_mode"] == "resize")
    check("the key mode is shown", lambda: px(640, 680) != ROOT or px(560, 690) != ROOT)
    xdo("key", "Escape")
    check("and gone when it is left", lambda: (px(640, 680), px(560, 690)), (ROOT, ROOT))


def cover():
    """What a fullscreen window covers: everything below it in the stack, bars too, until something is over it."""
    start("open-ms 0\n close-ms 0\n move-ms 0\n view-ms 0")
    bar()
    cover_kind = lambda x, y: (color(px(5, 10)), color(px(x, y)), color(px(640, 700)))
    A = paint("A", 400, 300, "d03030")
    bare = cover_kind(5, 200)[0]
    cmd(f"fullscreen {A}"); settled()
    check("fullscreen covers the bar", lambda: cover_kind(460, 300), ("black", "red", "black"))
    B = paint("B", 300, 200, "3050d0")
    cmd("panto 5000 5000"); cmd(f"move {B} 5500 5400"); settled()
    check("a new window is over it, and the bar is back", lambda: cover_kind(600, 450), (bare, "blue", "black"))
    check("its place takes the pointer", move(600, 450), {"window": B})
    check("and next to it the fullscreen one does", move(460, 300), {"window": A})
    xdo("click", 1)
    check("a click on it brings it back over everything", lambda: cover_kind(600, 450), ("black", "red", "black"))
    cmd(f"focus {B}"); settled()
    check("focus from the keyboard does the opposite", lambda: cover_kind(600, 450), (bare, "blue", "black"))
    cmd('rule { match title="C"; open { focus false; position 5100 5400 } }')
    cmd(f"focus {A}")
    C = paint("C", 300, 200, "30a030"); settled()
    check("a window that does not take the keyboard opens under it", lambda: cover_kind(200, 500), ("black", "black", "black"))
    cmd(f"close {A}")
    need("A gone", lambda: all(w["id"] != A for w in cmd("state")["windows"])); settled()
    check("and is there when that is gone", lambda: px(200, 500), (0x30, 0xa0, 0x30))
    # One kept above stays over the one in use, for the eye and for the pointer.
    cmd(f"above {B}"); cmd(f"focus {C}"); cmd(f"move {C} 5350 5350"); settled()
    check("a window kept above is over the one in use", lambda: (px(620, 450), px(400, 450)), ((0x30, 0x50, 0xd0), (0x30, 0xa0, 0x30)))
    check("and takes the pointer there", move(620, 450), {"window": B})
    cmd(f"unabove {B}")
    check("until it is not kept there", lambda: px(600, 480), (0x30, 0xa0, 0x30))


def scroll():
    """scroll-factor: what an app gets of the wheel."""
    start("open-ms 0\n view-ms 0 }\ninput { mouse { scroll-factor 0.5 }; device \"nothing*\" { scroll-factor 7 }")
    p = spawn([PAINT, "--mover", "S", "400", "300", "50d050"], stdout=subprocess.PIPE, text=True)
    S = win("S")["id"]; settled()
    check("over the window", move(640, 400), {"window": S})
    xdo("click", 5)
    check("half a notch", p.stdout.readline().strip(), "scroll 7.5")
    write("scen.kdl", 'options { view-ms 0; mod-key "Alt" }\ninput { mouse { scroll-factor 0.5 }; device "*" { scroll-factor 2 } }')
    cmd("reload")
    xdo("click", 4)
    # (Under Xvfb one click of the wheel comes in twice.)
    down = next(line for line in p.stdout if line != "scroll 7.5\n")
    check("a device's own factor, the other way", down, "scroll -30\n")


def binds():
    """The list of binds: up with show-binds, away with the next key or click."""
    start("message-scale 1\n show-key-mode false\n focus-color \"#30c050\" }\nbinds { Alt+F1 { show-binds; }\n Alt+A title=\"Pan\" { pan-view \"left\"; }\n Alt+R { enter-mode \"m\"; } }\n"
          "mode \"m\" { A { pan-view \"left\"; }")
    paint("A", 300, 200, "d03030")
    cmd("panto 9000 9000"); settled()
    # The frame of the list, in the middle of the screen (the window is 1280x800).
    def width():
        row = shot().crop((0, 400, 1280, 401)).convert("RGB").tobytes()
        row = [tuple(row[i:i + 3]) for i in range(0, len(row), 3)]
        at = [x for x, p in enumerate(row) if p == (0x30, 0xc0, 0x50)]
        return at[-1] - at[0] + 1 if at else 0
    tap = lambda code: (cmd(f"key down {code}"), cmd(f"key up {code}"))
    check("no list", width(), 0)
    cmd("key down 56"); tap(59); cmd("key up 56")
    # "Alt+F1", two spaces, "enter mode m": 20 characters of 6 px, less the last gap, and 9 px around it.
    check("three binds", width, 137)
    tap(45)
    check("a key puts it away", width, 0)
    cmd("key down 56"); tap(59); tap(59)
    check("the same key too", width, 0)
    x = cmd("state")["monitors"][0]["viewport"]["x"]
    tap(59); tap(30); cmd("key up 56")
    check("a bind still runs", lambda: (width(), cmd("state")["monitors"][0]["viewport"]["x"] < x), (0, True))
    cmd("key down 56"); tap(19); tap(59); cmd("key up 56")
    check("in a mode it lists that mode", width, (1 + 2 + 13) * 6 - 1 + 18)
    xdo("click", 1)
    check("a click puts it away", width, 0)


def switcher():
    """Alt+Tab: previews of the windows, live and in their colors, where the picked one has a frame."""
    start("switcher-delay-ms 0\n view-ms 0\n open-ms 0\n focus-color \"#30c050\" }\nbinds { Alt+Tab { switch-windows; }")
    A = paint("A", 1200, 600, "d03030")
    B = paint("B", 300, 200, "3050d0")
    cmd(f"focus {A}"); cmd("panto 9000 9000"); settled()
    check("neither is in view", lambda: (color(px(520, 380)), color(px(760, 380))), ("root", "root"))
    down = lambda key: cmd(f"key down {key}")
    up = lambda key: cmd(f"key up {key}")
    down(56); down(15); up(15)
    # Two cells of 264 wide: the last used first, A at the left, fitted in 240 x 150.
    check("previews of both", lambda: (color(px(508, 380)), color(px(772, 380))), ("red", "blue"))
    check("the big one is as wide as fits, no higher", (color(px(396, 380)), color(px(508, 320)) == "red"), ("red", False))
    green = lambda x, y: (lambda p: p[1] > 150 and p[0] < 80)(px(x, y))
    check("the frame is around the second", (green(642, 380), green(378, 380)), (True, False))
    down(15); up(15)
    check("and then the first", lambda: (green(642, 380), green(378, 380)), (False, True))
    paint("C", 300, 200, "d03030")  # not named as another: `paint` waits for the window by its title
    check("a new window does not disturb it", len(cmd("state")["switcher"]["windows"]), 2)
    move(772, 380); xdo("click", 1)
    now = lambda: (cmd("state")["switcher"], cmd("state")["keyboard_focus"])
    check("a click goes there", now, (None, {"window": B}))
    up(56)
    check("and letting go changes nothing", now(), (None, {"window": B}))


def marks():
    """Bars at the edges for windows outside the screen; the look of one that wants attention."""
    start("open-ms 0\n close-ms 0\n move-ms 0\n view-ms 0\n offscreen-mark-size 6\n"
          " border-color \"#00ff00\"\n focus-color \"#0000ff\"\n urgent-color \"#ff00ff\"")
    A, B = paint("A", 300, 200, "d03030"), paint("B", 300, 200, "3050d0")
    cmd(f"focus {A}"); cmd(f"move {A} 100 100"); cmd(f"move {B} 1300 300"); settled()
    kind = lambda p: "green" if p[1] > 2 * p[0] and p[1] > 2 * p[2] else "blue" if p[2] > 2 * p[0] else "root" if p == ROOT else str(p)
    # B is 20 px past the right edge.
    check("a bar where it would come in", lambda: [kind(px(1276, y)) for y in (290, 310, 490, 510)], ["root", "green", "green", "root"])
    check("6 px thick", lambda: (kind(px(1275, 400)), kind(px(1272, 400))), ("green", "root"))
    check("strong when it is near", lambda: px(1276, 400)[1] > 240)
    cmd(f"move {B} 5000 300")
    check("faint when it is far", lambda: 60 < px(1276, 400)[1] < 140)
    cmd(f"urgent {B}")
    check("one that wants attention always shows", lambda: px(1276, 400), (255, 0, 255))
    cmd("set offscreen-marks \"urgent\"")
    check("also when only those do", lambda: px(1276, 400), (255, 0, 255))
    cmd(f"not-urgent {B}")
    check("and then the others do not", at(1276, 400), "root")
    # (Only then a window out of view keeps the keyboard while another one shows.)
    cmd("set focus-in-view false")
    cmd("set offscreen-marks \"all\""); cmd(f"focus {B}"); settled(); cmd("home"); settled()
    check("the focused one has its own color", lambda: kind(px(1276, 400)), "blue")
    cmd("set offscreen-mark-color \"#ffff00\"")
    check("one color for them all", lambda: (p := px(1276, 400)) and (p[0] == p[1] > 2 * p[2], p[0] > 60), (True, True))
    cmd("set offscreen-mark-color \"\"")
    check("and each its own again", lambda: kind(px(1276, 400)), "blue")
    cmd("set border-width 4"); cmd(f"focus {A}"); cmd(f"move {B} 700 300"); cmd(f"urgent {B}")
    check("the border shows that it wants attention", lambda: px(698, 400), (255, 0, 255))


def drag():
    """Dragging with real pointer input: edge pan, client-requested moves, bare canvas; popup grabs."""
    start("open-ms 0\n close-ms 0\n move-ms 0\n view-ms 0")
    # Edge pan: Mod+dragging a window against the screen's edge carries the view along and the window
    # stays under the pointer (so it can be taken further than one screen away).
    E = paint("E", 300, 200, "30d0d0")
    cmd("zoom 1 0 0"); cmd(f"move {E} 100 150")
    focus_x_window()
    vp0, e0 = view(), win("E")
    ax, ay = int((e0["x"] - vp0["x"]) * vp0["zoom"] + 40), int((e0["y"] - vp0["y"]) * vp0["zoom"] + 40)
    xdo("keydown", "Alt_L", "mousemove", ax, ay, "mousedown", 1, "mousemove", 900, ay, "mousemove", 1279, ay)
    check("dragging a window to the edge pans the view", lambda: view()["x"] > vp0["x"] + 200)
    xdo("mouseup", 1, "keyup", "Alt_L")
    move(640, 600)
    check("and the window went with it", win("E")["x"] - e0["x"] > 200 + (1279 - ax) - 60)
    # A client that asks to be moved (what a CSD title bar does) is moved while the button is held and let go
    # on release; dragging bare canvas, with a wallpaper layer covering it, pans the view. Both on tag 5,
    # which is empty.
    cmd("view 5")
    spawn([PAINT, "--wallpaper", "202040"])
    need("the wallpaper", lambda: px(640, 400) == (0x20, 0x20, 0x40))
    M = paint("M", 300, 200, "50d050", "--mover")
    vp = view()
    cmd(f"move {M} {vp['x'] + 400} {vp['y'] + 200}"); settled()

    def pos():
        w = win("M")
        return w["x"], w["y"]
    m0 = pos()
    move(550, 300)
    xdo("mousedown", 1)
    # The client asks for the move when it sees the press: jog the pointer until the window comes along, and
    # measure from there.
    step = iter(range(1, 1000))
    need("the client to ask for the move", lambda: (move(550 + (n := next(step) % 20), 300 + n), pos() != m0)[1])
    move(560, 310)
    mx, my = pos()
    for k in range(1, 5):
        move(560 + 20 * k, 310 + 10 * k)
    m1 = pos()
    check("a client-requested move follows the pointer", (m1[0] - mx, m1[1] - my), (80, 40))
    xdo("mouseup", 1)
    move(800, 500)
    check("and ends on release: the window stays put", pos(), m1)
    move(200, 600)
    check("the wallpaper is under the pointer on empty canvas", cmd("state")["cursor"].get("under"), "layer:wallpaper")
    vp0 = view()
    xdo("mousedown", 1)
    for x in range(225, 301, 25):
        move(x, 600)
    xdo("mouseup", 1)
    move(320, 610)
    check("dragging empty canvas over a wallpaper pans the view", round(vp0["x"] - view()["x"]), 100)
    # Popup grabs: a menu (a grabbed popup) closes when a click lands outside it, and that click is not
    # also a drag or a focus change; a click on the popup itself keeps it open.
    cmd("view 6")
    p = spawn([PAINT, "--popup"], stdout=subprocess.PIPE, text=True)
    w, vp = win("P"), view()
    check("the menu window is up", w["title"], "P")
    # The popup (light grey, 100x50) sits at the window's top-left; its centre and a far corner of the canvas.
    x, y = int((w["x"] - vp["x"]) * vp["zoom"] + 50), int((w["y"] - vp["y"]) * vp["zoom"] + 25)
    need("the popup", lambda: min(px(x, y)) >= 0xd0)
    move(x, y)
    xdo("click", 1); settle()
    check("a click on the popup does not close it", p.poll(), None)
    move(900, 600)
    xdo("click", 1)
    check("a click outside closes the menu", bool(wait(lambda: p.poll() is not None)) and "popup done" in p.stdout.read())


def colors():
    """Pictures with other colors than those of an ordinary monitor, on one and on one in HDR mode."""
    os.environ["UWC_DEBUG_HDR"] = "1"   # what would go to the monitor is in the window then
    start("corner-radius 12")

    def pq(nits):
        """ST 2084: the number (0-1) for an amount of light."""
        p = (max(nits, 0) / 10000) ** 0.1593017578125
        return ((0.8359375 + 18.8515625 * p) / (1 + 18.6875 * p)) ** 78.84375

    def fit(light, room, peak=10000 / 203):
        """What is made of light (white is 1) where there is room for `room` times white."""
        knee, much = 0.6 * room, (peak - 0.6 * room) / (0.4 * room)
        t = (light - knee) / (0.4 * room)
        return light if t <= 0 else knee + 0.4 * room * t * (1 + t / much ** 2) / (1 + t)

    def sdr(*light):
        return tuple(round(255 * min(max(v, 0), 1) ** (1 / 2.2)) for v in light)

    def hdr(r, g, b, white=203):
        """The numbers for a monitor in HDR mode of light in sRGB's colors."""
        bt2020 = [(0.6274, 0.3293, 0.0433), (0.0691, 0.9195, 0.0114), (0.0164, 0.0880, 0.8956)]
        return tuple(round(255 * pq(white * (r * x + g * y + b * z))) for x, y, z in bt2020)

    def is_about(name, x, y, want, by=2):
        def near(p):
            return all(abs(a - b) <= by for a, b in zip(p, want))
        got = lambda: True if near(px(x, y)) else px(x, y)
        check(f"{name} is about {want}", got, True)

    def nits(v):
        """The other way round, from 0-255."""
        p = (v / 255) ** (1 / 78.84375)
        return 10000 * (max(p - 0.8359375, 0) / (18.8515625 - 18.6875 * p)) ** (1 / 0.1593017578125)

    # In PQ: what is about white (203 cd/m²), and something far above it. Then light by itself.
    white = round(255 * pq(203))
    for name, kind, v, (x, y) in [("page", "pq", white, (50, 50)), ("sun", "pq", 200, (400, 50)),
                                  ("half", "linear", 128, (750, 50)), ("leaf", "p3", 128, (50, 350))]:
        spawn([PAINT, "--colors", kind, name, "300", "200", f"{v:02x}" * 3])
        cmd(f"move {win(name)['id']} {x} {y}")
    red = paint("red", 300, 200, "ff0000")
    cmd(f"move {red} 400 350")
    settled()
    page, sun = nits(white) / 203, nits(200) / 203
    is_about("on an ordinary monitor, a page in a film", 200, 150, sdr(*[fit(page, 1)] * 3))
    is_about("the sun in it", 550, 150, sdr(*[fit(sun, 1)] * 3))
    is_about("half the light", 900, 150, sdr(0.5, 0.5, 0.5))
    is_about("a gray of another monitor", 200, 450, (128, 128, 128))
    is_about("an ordinary window", 550, 450, (255, 0, 0), 0)
    is_about("the corner of one is round", 51, 51, ROOT, 0)

    cmd("hdr winit on")
    check("in HDR mode", lambda: (mon()["hdr"] or {}).get("peak"), 812.0)
    room = 812 / 203
    is_about("a page is as bright as it says", 200, 150, hdr(page, page, page))
    # (It did not say how bright it gets, so what the monitor cannot do is cut off.)
    is_about("the sun is as bright as can be", 550, 150, hdr(*[min(sun, room)] * 3))
    is_about("half the light still is", 900, 150, hdr(0.5, 0.5, 0.5))
    is_about("the ordinary window is the same red", 550, 450, hdr(1, 0, 0))
    is_about("the background", 1200, 650, hdr(*[(32 / 255) ** 2.2] * 3))
    cmd(f"move {red} 850 350")
    is_about("a window moves", 1000, 450, hdr(1, 0, 0))
    is_about("and leaves nothing", 550, 450, hdr(*[(32 / 255) ** 2.2] * 3))
    out = SP + "/cap.ppm"
    subprocess.run([CAPTURE, "--output", out], env=wenv, timeout=30, stdout=subprocess.DEVNULL)
    shown = Image.open(out).convert("RGB")
    want = [sdr(*[fit(page, 1)] * 3)[0], sdr(*[fit(sun, 1)] * 3)[0], ROOT[0]]
    got = [shown.getpixel(at)[0] for at in [(200, 150), (550, 150), (550, 450)]]
    check(f"a picture of it is an ordinary one, {want}", all(abs(a - b) <= 2 for a, b in zip(got, want)) or got)
    # A brighter desktop, at once, where nothing moves too; what says how bright it is stays so.
    cmd("hdr-white winit 400")
    is_about("another white: the window", 1000, 450, hdr(1, 0, 0, 400))
    is_about("and the background", 1200, 650, hdr(*[(32 / 255) ** 2.2] * 3, 400))
    cmd("hdr winit off")
    is_about("and an ordinary monitor again", 200, 150, sdr(*[fit(page, 1)] * 3))


def profile(primaries, gamma, calibration=None):
    """An ICC profile (version 2) of a monitor: where its red, green and blue are, and its gamma."""
    fixed = lambda *v: struct.pack(f">{len(v)}i", *[round(x * 65536) for x in v])
    # Its colors as amounts of light (XYZ) that make up white, D65, and then as seen with D50 for white (Bradford).
    from functools import reduce
    def product(*all):
        return reduce(lambda a, b: [[sum(x * y for x, y in zip(r, c)) for c in zip(*b)] for r in a], all)
    def inverse(m):
        (a, b, c), (d, e, f), (g, h, i) = m
        det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g)
        return [[v / det for v in r] for r in [(e * i - f * h, c * h - b * i, b * f - c * e),
                (f * g - d * i, a * i - c * g, c * d - a * f), (d * h - e * g, b * g - a * h, a * e - b * d)]]
    scale = lambda v: [[v[r][0] if r == c else 0 for c in range(3)] for r in range(3)]
    points = list(zip(*[(x / y, 1, (1 - x - y) / y) for x, y in primaries]))
    d65, d50 = [[0.3127 / 0.329], [1], [0.3583 / 0.329]], [[0.9642], [1], [0.8249]]
    cones = [(0.8951, 0.2664, -0.1614), (-0.7502, 1.7135, 0.0367), (0.0389, -0.0685, 1.0296)]
    seen = [[b[0] / a[0]] for a, b in zip(product(cones, d65), product(cones, d50))]
    colors = list(zip(*product(inverse(cones), scale(seen), cones, points, scale(product(inverse(points), d65)))))
    curve = b"curv" + struct.pack(">IIHxx", 0, 1, round(gamma * 256))
    tags = {b"desc": b"desc" + struct.pack(">II5s78x", 0, 5, b"test"), b"cprt": b"text\0\0\0\0none\0\0\0\0"}
    tags |= {t: b"XYZ \0\0\0\0" + fixed(*v) for t, v in zip([b"wtpt", b"rXYZ", b"gXYZ", b"bXYZ"], [[0.9642, 1, 0.8249], *colors])}
    tags |= {t: curve for t in [b"rTRC", b"gTRC", b"bTRC"]}
    if calibration:   # a gamma, the least and the most for each color, for the video card
        tags[b"vcgt"] = b"vcgt" + struct.pack(">II", 0, 1) + fixed(*calibration)
    table, data, at = b"", b"", 132 + 12 * len(tags)
    for name, tag in tags.items():
        table += name + struct.pack(">II", at + len(data), len(tag))
        data += tag + b"\0" * (-len(tag) % 4)
    head = struct.pack(">I4xI4s4s4s12x4s28x12s48x", at + len(data), 0x02400000, b"mntr", b"RGB ", b"XYZ ", b"acsp",
                       fixed(0.9642, 1, 0.8249))
    return head + struct.pack(">I", len(tags)) + table + data


def icc():
    """A monitor with an ICC profile and a window with one, against what LittleCMS makes of the same profiles."""
    from PIL import ImageCms
    srgb, p3 = [(0.64, 0.33), (0.3, 0.6), (0.15, 0.06)], [(0.68, 0.32), (0.265, 0.69), (0.15, 0.06)]
    start()
    files = {}
    for name, data in [("ours", profile(srgb, 2.2)), ("p3", profile(p3, 1.8)), ("wide", profile(p3, 2.4)),
                       ("other", profile(srgb, 1.8, [1, 0, 1, 1, 0, 0.5, 1, 0, 0]))]:
        files[name] = f"{SP}/{name}.icc"
        open(files[name], "wb").write(data)

    def lcms(color, *through):
        """A color of the first profile in the numbers of the last."""
        for a, b in zip(through, through[1:]):
            t = ImageCms.buildTransform(files[a], files[b], "RGB", "RGB", renderingIntent=1, flags=0x0100)
            color = ImageCms.applyTransform(Image.new("RGB", (1, 1), color), t).getpixel((0, 0))
        return color

    def is_like(name, x, y, want, by=3):
        got = lambda: all(abs(a - b) <= by for a, b in zip(px(x, y), want)) or px(x, y)
        check(f"{name} is like {want}", got, True)

    plain, photo = (0xc8, 0x50, 0x28), (0xb4, 0x8c, 0x50)
    spawn([PAINT, "plain", "300", "200", "%02x%02x%02x" % plain])
    cmd(f"move {win('plain')['id']} 50 50")
    spawn([PAINT, "--colors", files["p3"], "photo", "300", "200", "%02x%02x%02x" % photo])
    cmd(f"move {win('photo')['id']} 450 50")
    is_like("a photo with a profile", 600, 150, lcms(photo, "p3", "ours"))
    is_like("a window without one", 200, 150, plain, 0)
    move(500, 100)
    is_like("the pointer over it, with the same profile", 520, 120, lcms(tuple(255 - v for v in photo), "p3", "ours"))
    is_like("which is that large", 545, 120, lcms(photo, "p3", "ours"))
    move(1000, 600)

    config = open(SP + "/scen.kdl").read()
    def monitor(file):
        """(In place of the old one at once: uwc may not read half a config.)"""
        open(SP + "/new.kdl", "w").write(config + f'\nmonitor "winit" {{ icc "{file}" }}\n')
        os.rename(SP + "/new.kdl", SP + "/scen.kdl")
        check(f"the monitor has {file}", lambda: cmd("state")["monitors"][0]["icc"], file)
    monitor("wide.icc")   # (next to the config)
    is_like("on a monitor with one, a plain window", 200, 150, lcms(plain, "ours", "wide"))
    is_like("the background", 1200, 650, lcms(ROOT, "ours", "wide"))
    is_like("the photo, with colors sRGB does not have", 600, 150, lcms(photo, "p3", "wide"))
    cmd(f"move {win('plain')['id']} 50 350")
    is_like("a window moves", 200, 450, lcms(plain, "ours", "wide"))
    is_like("and leaves nothing", 200, 150, lcms(ROOT, "ours", "wide"))
    out = SP + "/cap.ppm"
    subprocess.run([CAPTURE, "--output", out], env=wenv, timeout=30, stdout=subprocess.DEVNULL)
    got = Image.open(out).convert("RGB").getpixel((200, 450))
    check(f"a picture of it is an ordinary one, {plain}", got, plain)

    monitor(files["other"])
    r, g, _ = lcms(plain, "ours", "other")
    is_like("another profile, with half the green and no blue", 200, 450, (r, g / 2, 0))
    write("scen.kdl", config)
    is_like("without a profile", 200, 450, plain, 0)


def sleeps():
    """With nothing to do uwc does nothing: it is not even woken to see whether there is something."""
    start()
    paint("still", 300, 200, "ff0000")
    def woken():
        lines = open(f"/proc/{uwc_proc.pid}/status").read().splitlines()
        return next(int(l.split()[1]) for l in lines if l.startswith("voluntary_ctxt"))
    def often():
        before = woken()
        time.sleep(2)
        return woken() - before
    # (The window opened with an animation. Every five seconds the session is looked at.)
    check("woken at most twice in two seconds", lambda: (n := often()) <= 2 or print("  ", n))


SECTIONS = {f.__name__: f for f in [sleeps, capture, borders, animations, zoom, drag, aim, x11, ime, notice, cover, scroll, binds, switcher, marks, dnd, fades, basics, jump, blur, edges, glass, picture, backdrop, titles, tabs, colors, icc]}

# ---- running them --------------------------------------------------------------------------------


def run_section(name):
    t = time.monotonic()
    p = subprocess.Popen([sys.executable, SCRIPT, "--section", name], stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                         text=True)
    try:
        out, _ = p.communicate(timeout=SECTION_TIMEOUT)
    except subprocess.TimeoutExpired:
        p.terminate()  # its cleanup kills what it started
        out, _ = p.communicate()
        out += f"FAIL section {name} took over {SECTION_TIMEOUT} s\n"
    print(f"== {name} ({time.monotonic() - t:.1f} s)\n{out}", end="", flush=True)
    return p.returncode == 0


def main(args):
    if args[:1] == ["--section"]:
        signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
        SECTIONS[args[1]]()
        if SP:   # (A section that was skipped started nothing.)
            # A lost frame (the GL context was elsewhere at the swap) shows up only here.
            # (And [GL] is a call that the driver refused.)
            check("no EGL or GL errors", [l for l in open(SP + "/uwc.log") if "[EGL]" in l or "[GL] GL_INVALID" in l][:3], [])
        sys.exit(1 if failed else 0)
    jobs = min(4, os.cpu_count() or 1)
    names = []
    for a in args:
        if a.startswith("-j") and a[2:].isdigit() and int(a[2:]) > 0:
            jobs = int(a[2:])
        elif a in SECTIONS:
            names.append(a)
        else:
            sys.exit(f"usage: nested.py [-jN] [{' | '.join(SECTIONS)}]...")
    names = names or list(SECTIONS)
    with ThreadPoolExecutor(jobs) as pool:
        results = list(pool.map(run_section, names))
    bad = [n for n, ok in zip(names, results) if not ok]
    print("FAILED: " + ", ".join(bad) if bad else "ALL OK")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main(sys.argv[1:])
