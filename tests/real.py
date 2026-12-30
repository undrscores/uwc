#!/usr/bin/env python3
"""uwc with real programs: a terminal, a bar, a launcher, a lock screen, GTK, screenshots, recordings, the clipboard.

tests/nested.py and tests/headless/ use small clients of our own, which do what we think programs do. This is for
what programs really do. It runs like nested.py (uwc in Xvfb, one per section, in parallel):

    python3 tests/real.py              # every section; one whose programs are not installed is skipped
    python3 tests/real.py lock bar     # only these

On Ubuntu: apt install foot waybar swaylock swayidle swaybg grim slurp wl-clipboard fuzzel mako-notifier libnotify-bin
mpv fcitx5 fcitx5-chinese-addons zenity gtk-3-examples gtk-4-examples wf-recorder wtype wlr-randr kanshi xterm
xclip ffmpeg dbus-x11 fonts-dejavu-core (and xvfb, xwayland, xdotool, python3-pil); for `java`: default-jdk; for `browser`: Chromium
or Chrome; for `firefox`: Firefox (not the snap); for `flatpak`: flatpak 1.16; for `portal`: what tests/share.py says.
"""
import os, re, shutil, signal, subprocess, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import nested as n
from PIL import Image
from nested import check, cmd, color, move, need, px, settle, settled, spawn, start, xdo

# uwc's window; 80 px of it are below the edge of the X screen, so only grim sees them.
SCREEN = (1280, 800)
QUICK = "open-ms 0\n close-ms 0\n move-ms 0\n view-ms 0\n layer-ms 0\n xwayland false\n"


def run(*args, **kw):
    """A program that ends by itself: its output."""
    kw = {"env": n.wenv, "capture_output": True, "text": True, "timeout": 20, **kw}
    return subprocess.run(args, **kw)


def log(name):
    return open(f"{n.SP}/{name}.log", "w")


def prog(*args, **kw):
    """A program that keeps running, with a log for when something is wrong."""
    f = log(os.path.basename(args[0]))
    return spawn(list(args), stdout=f, stderr=f, **kw)


def state(key):
    return lambda: cmd("state")[key]


def locked():
    return "locked" in cmd("action zoom-reset").get("error", "")


def app(app_id):
    return next((w for w in cmd("state")["windows"] if w["app_id"] == app_id), None)


def window(app_id):
    w = need(f"a window of {app_id}", lambda: app(app_id))
    settled()
    return app(app_id) or w


def layer(namespace):
    return next((l for l in n.mon()["layers"] if l["namespace"] == namespace), None)


def keyboard(namespace):
    return (cmd("state")["keyboard_focus"] or {}).get("layer") == namespace


def read(name):
    p = f"{n.SP}/{name}"
    return open(p).read() if os.path.exists(p) else None


def foot(*args):
    n.write("foot.ini", "[main]\nfont=DejaVu Sans Mono:size=10\n[colors]\nbackground=203040\n")
    p = prog("foot", "-c", n.SP + "/foot.ini", *args)
    return p, window("foot")


def type_line(text):
    run("wtype", text)
    run("wtype", "-k", "Return")


def terminal():
    """foot: typing, resizing, closing, zoom."""
    start(QUICK)
    n.focus_x_window()
    p, w = foot("sh")
    check("it has the keyboard", lambda: app("foot")["focused"])
    xdo("type", f"echo typed > {n.SP}/typed")
    xdo("key", "Return")
    check("real keys arrive", lambda: read("typed"), "typed\n")
    type_line(f"echo virtual > {n.SP}/virtual")
    check("wtype's keys arrive", lambda: read("virtual"), "virtual\n")

    def size():
        type_line(f"stty size > {n.SP}/size.new; mv {n.SP}/size.new {n.SP}/size")
        return need("stty", lambda: read("size"))
    before = size()
    os.remove(n.SP + "/size")
    cmd(f"resize {w['id']} 900 600")
    check("it takes another size", lambda: abs(app("foot")["width"] - 900) < 20)
    check("and its terminal knows", size() != before)
    # Two of them in one frame. (A terminal takes a whole number of letters: the frame must not get smaller with every
    # turn.)
    os.remove(n.SP + "/size")
    q = prog("foot", "-c", n.SP + "/foot.ini", "-a", "second", "sh")
    second = window("second")
    cmd(f"move {w['id']} 100 100"); cmd(f"resize {w['id']} 703 501"); cmd(f"tab-into {second['id']} {w['id']}")
    check("two in one frame", lambda: [abs(app(a)["width"] - 703) < 20 for a in ("second", "foot")], [True, True])
    n.settled(); n.settle()
    all_ = lambda: [(a["width"], a["height"]) for a in (app("foot"), app("second"))]
    was = all_()
    for _ in range(10):
        cmd("action tab-next"); n.settled()
    n.settle()
    check("as large after ten turns", all_, was)
    check("the one that shows has the keyboard", lambda: app("second")["focused"])
    cmd(f"close {second['id']}")
    check("the other one has it then", lambda: app("foot")["focused"])
    check("and takes what is typed", lambda: len(size().split()), 2)
    check("the second is gone", lambda: q.poll() is not None)
    cmd(f"close {w['id']}")
    check("it closes when asked", lambda: app("foot"), None)
    check("the program is gone", lambda: p.poll() is not None)


def lock():
    """swaylock: nothing shows, no key gets through, a lock screen that dies leaves it locked, another takes over."""
    start(QUICK)
    n.focus_x_window()
    foot("sh")
    first = prog("swaylock", "-c", "3060c0", "--no-unlock-indicator")
    check("the session is locked", locked)
    blue = (0x30, 0x60, 0xc0)
    check("only the lock screen shows", lambda: [px(*p) for p in [(5, 5), (640, 360), (1275, 715)]], [blue] * 3)
    xdo("type", f"touch {n.SP}/leak")
    xdo("key", "Return")
    settle()
    check("typing does not reach the terminal", os.path.exists(n.SP + "/leak"), False)
    check("grim takes no picture", run("grim", n.SP + "/locked.png").returncode != 0)
    first.send_signal(signal.SIGKILL)
    check("still locked when the lock screen dies", lambda: (locked(), [px(*p) for p in [(5, 5), (1275, 715)]]),
          (True, [n.ROOT] * 2))
    second = prog("swaylock", "-c", "20a040", "--no-unlock-indicator")
    check("another lock screen takes over", lambda: px(640, 360), (0x20, 0xa0, 0x40))
    second.send_signal(signal.SIGUSR1)
    check("which can unlock", locked, False)
    check("the terminal shows again", lambda: app("foot")["focused"])
    xdo("type", f"touch {n.SP}/after")
    xdo("key", "Return")
    check("and has the keyboard", lambda: os.path.exists(n.SP + "/after"))


def bar():
    """waybar: its place, windows keep clear of it, its list of windows."""
    start(QUICK)
    n.write("waybar.json", '{"layer":"top","position":"top","height":30,"modules-left":["wlr/taskbar"],'
            '"wlr/taskbar":{"format":"{title}","on-click":"activate"}}')
    n.write("waybar.css", "* { border: none; border-radius: 0; font-size: 13px; min-height: 0 }\n"
            "window#waybar { background: #102030; color: #ffffff }\n"
            "#taskbar button { padding: 0 20px; background: #803010 }\n")
    prog("dbus-run-session", "waybar", "-c", n.SP + "/waybar.json", "-s", n.SP + "/waybar.css")
    check("the bar is up", lambda: bool(layer("waybar")))
    check("and drawn", lambda: px(1200, 5), (0x10, 0x20, 0x30))
    area = need("room for the bar", lambda: (a := n.mon()["work_area"])["y"] >= 30 and a)
    check("the work area starts below it", area["y"], 30)
    foot()
    check("a window in its list", lambda: px(6, 5), (0x80, 0x30, 0x10))
    a = n.paint("other", 300, 200, "d03030")
    cmd(f"focus {a}")
    check("the other window has the keyboard", lambda: app("foot")["focused"], False)
    move(8, 15)
    xdo("click", 1)
    check("a click on the list goes to the window", lambda: app("foot")["focused"])
    cmd(f"maximize {app('foot')['id']}")
    check("a maximized window keeps clear of the bar", lambda: px(1200, 5), (0x10, 0x20, 0x30))


def fuzzel(env):
    """fuzzel, once it has the keyboard. Version 1.9.2 closes a file twice while it looks for programs in a thread
    (scan_dir in its xdg.c), and now and then the second time that is its connection to uwc: then it hangs or stops."""
    for _ in range(3):
        p = prog("fuzzel", "--selection-color=d03030ff", env=env)
        n.wait(lambda: keyboard("launcher") or p.poll() is not None)
        if keyboard("launcher"):
            return p
        print("NOTE fuzzel did not take the keyboard, exit status", p.poll(), flush=True)
        p.kill()
    sys.exit("FAIL fuzzel does not take the keyboard")


def launcher():
    """fuzzel: takes the keyboard, starts a program, gives it back; Escape."""
    start(QUICK)
    n.focus_x_window()
    os.makedirs(n.SP + "/data/applications")
    n.write("data/applications/t.desktop", "[Desktop Entry]\nType=Application\nName=Zebra\n"
            f"Exec=touch {n.SP}/started\n")
    e = dict(n.wenv, XDG_DATA_HOME=n.SP + "/data")
    foot("sh")
    p = fuzzel(e)
    xdo("type", "zebr")
    need("the program in its list", lambda: any(color(px(640, y)) == "red" for y in range(200, 600, 5)))
    xdo("key", "Return")
    check("it starts the program", lambda: os.path.exists(n.SP + "/started"))
    check("and goes away", lambda: (layer("launcher"), p.poll()), (None, 0))
    fuzzel(e)
    xdo("key", "Escape")
    check("Escape closes it", lambda: layer("launcher"), None)
    xdo("type", f"touch {n.SP}/back")
    xdo("key", "Return")
    check("the terminal has the keyboard again", lambda: os.path.exists(n.SP + "/back"))


def clipboard():
    """wl-copy, wl-paste, and to and from X11 programs."""
    start(QUICK.replace("xwayland false", "xwayland true"))
    spawn(["wl-copy", "from wayland"])
    check("wl-paste gets it", lambda: run("wl-paste", "-n").stdout, "from wayland")
    spawn(["wl-copy", "--primary", "middle"])
    check("the primary selection too", lambda: run("wl-paste", "-n", "--primary").stdout, "middle")
    big = "0123456789abcdef" * 40000
    subprocess.run(["wl-copy"], input=big, text=True, env=n.wenv, timeout=20)
    check("640 kB arrives whole", lambda: run("wl-paste", "-n").stdout == big)
    display = need("Xwayland", lambda: cmd("state")["x11_display"])
    x = dict(n.wenv, DISPLAY=display)
    xterm = prog("xterm", "-e", "sleep 1000", env=x)
    w = need("xterm", lambda: next((w for w in cmd("state")["windows"] if w["app_id"].lower() == "xterm"), None))
    subprocess.run(["wl-copy", "to x"], env=n.wenv, timeout=20)
    cmd(f"focus {w['id']}")
    paste = lambda: run("xclip", "-o", "-selection", "clipboard", env=x).stdout
    check("an X11 program gets what a Wayland one copied", paste, "to x")
    subprocess.run(["xclip", "-i", "-selection", "clipboard"], input="from x", text=True, env=x, timeout=20,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    check("and the other way round", lambda: run("wl-paste", "-n").stdout, "from x")
    subprocess.run(["xclip", "-i", "-selection", "clipboard"], input=big, text=True, env=x, timeout=20,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    check("640 kB from X11 arrives whole", lambda: run("wl-paste", "-n").stdout == big)
    check("xterm is still there", xterm.poll(), None)


def pictures():
    """grim, slurp, wf-recorder; a window that hides from captures."""
    start(QUICK)
    from PIL import Image
    a = n.paint("red", 300, 200, "d03030")
    w = n.find("red")
    vp = n.view()
    x, y = round(w["x"] - vp["x"]), round(w["y"] - vp["y"])
    shot = lambda *a: (run("grim", *a, n.SP + "/s.png").returncode, Image.open(n.SP + "/s.png").convert("RGB"))
    code, im = shot()
    check("grim: the whole screen", (code, im.size, color(im.getpixel((x + 150, y + 100)))), (0, SCREEN, "red"))
    code, im = shot("-g", f"{x},{y} 300x200")
    check("grim: a part", (code, im.size, color(im.getpixel((150, 100)))), (0, (300, 200), "red"))
    s = spawn(["slurp"], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True)
    need("slurp", lambda: layer("selection"))
    move(100, 100)
    xdo("mousedown", 1)
    move(300, 250)
    xdo("mouseup", 1)
    check("slurp: an area", s.communicate(timeout=20)[0].strip(), "100,100 201x151")
    s = spawn(["slurp"], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    n.focus_x_window()
    need("slurp to have the keyboard", lambda: keyboard("selection"))
    xdo("key", "Escape")
    check("slurp: Escape", lambda: s.poll() is not None)
    cmd('rule { match title="red"; hide-from-capture true }')
    check("a hidden window is black", lambda: color(shot()[1].getpixel((x + 150, y + 100))), "black")
    cmd("rule clear")
    r = prog("wf-recorder", "-f", n.SP + "/v.mkv", "-c", "libx264", "-p", "preset=ultrafast", "-r", "20")
    watched = lambda: [(p["program"], p["monitor"], p["window"]) for p in cmd("state")["watched"]]
    check("who takes one picture does not keep looking", watched, [])
    for i in range(20):
        cmd(f"move {a} {w['x'] + 10 * i} {w['y']}")
        settle(0.08)
    check("who makes a film does", watched, [("wf-recorder", cmd("state")["selmon"], None)])
    settle(4)
    check("also when nothing moves", watched, [("wf-recorder", cmd("state")["selmon"], None)])
    r.send_signal(signal.SIGINT)
    cmd(f"move {a} 0 0")   # it looks at the signal when the next frame comes
    check("wf-recorder ends well", lambda: r.poll(), 0)
    check("until it ends", watched, [])
    v = run("ffprobe", "-v", "error", "-count_frames", "-show_entries",
            "stream=width,height,nb_read_frames", "-of", "csv=p=0", n.SP + "/v.mkv").stdout.strip().split(",")
    check("its recording has frames of the whole screen", v[:2] == [str(x) for x in SCREEN] and int(v[2]) > 5)


def gtk(which):
    n.focus_x_window()
    e = dict(n.wenv, GDK_BACKEND="wayland", GSK_RENDERER="cairo", NO_AT_BRIDGE="1", GTK_A11Y="none")
    p = prog("dbus-run-session", which, env=e)
    w = need(which, lambda: next(iter(cmd("state")["windows"]), None))
    settled()
    return p, w["id"]


def geometry(i):
    w = next(w for w in cmd("state")["windows"] if w["id"] == i)
    return w["width"], w["height"]


def toolkit(which):
    start(QUICK)
    p, i = gtk(which)
    get = lambda: next((w for w in cmd("state")["windows"] if w["id"] == i), {})
    before = geometry(i)
    check("it has the keyboard", lambda: get().get("focused"))
    cmd(f"maximize {i}")
    check("maximizes", lambda: geometry(i), SCREEN)
    cmd(f"unmaximize {i}")
    check("and goes back", lambda: geometry(i), before)
    cmd(f"fullscreen {i}")
    check("goes fullscreen", lambda: (get().get("fullscreen"), geometry(i)), (True, SCREEN))
    cmd(f"unfullscreen {i}")
    check("and back", lambda: (get().get("fullscreen"), geometry(i)), (False, before))
    cmd(f"resize {i} 1000 650")
    check("resizes", lambda: geometry(i)[0], 1000)
    cmd(f"minimize {i}"); cmd(f"restore {i}")
    check("is alive after all that", p.poll(), None)
    cmd(f"close {i}")
    check("closes", lambda: get(), {})


def gtk3():
    """gtk3-demo."""
    toolkit("gtk3-demo")


def gtk4():
    """gtk4-demo."""
    toolkit("gtk4-demo")


SWING = """
import java.awt.*; import javax.swing.*; import javax.swing.event.*;
public class Swing {
    static JComponent paint(JComponent c, int color, int w, int h) {
        c.setOpaque(true); c.setBackground(new Color(color)); c.setPreferredSize(new Dimension(w, h));
        c.setBorder(BorderFactory.createEmptyBorder());
        return c;
    }
    public static void main(String[] args) {
        SwingUtilities.invokeLater(() -> {
            JFrame f = new JFrame("");
            JMenuBar bar = new JMenuBar();
            JMenu menu = new JMenu("File");
            JMenuItem ask = new JMenuItem("");
            menu.add(paint(ask, 0xd03030, 200, 100));
            bar.add(menu);
            f.setJMenuBar((JMenuBar) paint(bar, 0xd0d030, 500, 40));
            JTextArea text = new JTextArea();
            f.add(paint(text, 0x20a040, 500, 260));
            text.getDocument().addDocumentListener(new DocumentListener() {
                public void insertUpdate(DocumentEvent e) { f.setTitle(text.getText()); }
                public void removeUpdate(DocumentEvent e) { }
                public void changedUpdate(DocumentEvent e) { }
            });
            ask.addActionListener(e -> {
                JDialog d = new JDialog(f, "Sure?");
                d.add(paint(new JPanel(), 0x3050d0, 240, 120));
                d.pack(); d.setResizable(false); d.setLocationRelativeTo(f); d.setVisible(true);
            });
            f.setSize(500, 300);
            f.setDefaultCloseOperation(JFrame.EXIT_ON_CLOSE);
            f.setVisible(true);
        });
    }
}
"""


def java():
    """Java's own windows (Swing, X11): drawn at once and in the right size, menus, a dialog."""
    start(QUICK.replace("xwayland false", "xwayland true"))
    n.focus_x_window()
    display = need("Xwayland", lambda: cmd("state")["x11_display"])
    p = prog("java", n.write("Swing.java", SWING), env=dict(n.wenv, DISPLAY=display))
    w = need("its window", lambda: next(iter(cmd("state")["windows"]), None))
    i, get = w["id"], lambda: next((w for w in cmd("state")["windows"] if w["id"] == i), {})
    bar, text, item, dialog = (0xd0, 0xd0, 0x30), (0x20, 0xa0, 0x40), (0xd0, 0x30, 0x30), (0x30, 0x50, 0xd0)
    check("as large as it wants to be", lambda: geometry(i), (500, 300))
    cmd(f"move {i} 100 100")
    # 40 px of menu bar and then the text, up to the last corner.
    drawn = lambda x, y, w, h: (px(x + w - 10, y + 10), px(x + w - 10, y + 60), px(x + w - 10, y + h - 10))
    check("and drawn at once", lambda: drawn(100, 100, 500, 300), (bar, text, text))
    cmd(f"maximize {i}")
    check("maximized", lambda: drawn(0, 0, 1280, 700), (bar, text, text))
    cmd(f"unmaximize {i}")
    check("and back", lambda: (geometry(i), drawn(100, 100, 500, 300)), ((500, 300), (bar, text, text)))
    move(400, 300)
    xdo("click", 1)
    xdo("type", "typed")
    check("it is typed into", lambda: get()["title"], "typed")
    cmd("pan -200 0")
    check("panned along", lambda: drawn(300, 100, 500, 300), (bar, text, text))
    # It is told where it is now when the view has come to rest.
    settle(0.3)
    move(315, 120)
    xdo("click", 1)
    check("its menu comes under the bar", lambda: (px(480, 145), px(480, 235), px(480, 250)), (item, item, text))
    move(480, 200)
    xdo("click", 1)
    ask = need("the dialog it asked for", lambda: next((w for w in cmd("state")["windows"] if w["title"] == "Sure?"), None))
    check("as large as what is in it", lambda: geometry(ask["id"]), (240, 120))
    settled()
    check("over the middle of the window", lambda: px(550, 250), dialog)
    cmd(f"close {ask['id']}"); cmd(f"close {i}")
    check("it closes", lambda: cmd("state")["windows"], [])
    check("the program is gone", lambda: p.poll() is not None)


def video():
    """mpv: plays, keeps the screen on while it is in view, goes fullscreen by its own key; swayidle."""
    start(QUICK)
    n.focus_x_window()
    run("ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=c=0xd03030:s=320x200:r=25:d=120", "-c:v", "libx264",
        "-preset", "ultrafast", "-pix_fmt", "yuv420p", n.SP + "/v.mp4")
    prog("swayidle", "timeout", "1", f"echo idle >> {n.SP}/idle", "resume", f"echo resume >> {n.SP}/idle")
    check("swayidle: idle after a second", lambda: read("idle"), "idle\n")
    move(300, 300)
    check("the pointer ends that", lambda: (read("idle") or "").startswith("idle\nresume\n"))
    p = prog("mpv", "--no-config", "--vo=wlshm", "--ao=null", "--osc=no", "--osd-level=0", "--loop", n.SP + "/v.mp4")
    w = window("mpv")
    check("it plays", lambda: color(px(*centre(w["id"]))), "red")
    check("the screen stays on", state("idle_inhibited"))
    cmd("view 2")
    check("but not from another tag", state("idle_inhibited"), False)
    cmd("view 1")
    cmd(f"focus {w['id']}")
    xdo("key", "f")
    check("its own key makes it fullscreen", lambda: app("mpv")["fullscreen"])
    check("over the whole screen", lambda: [color(px(*q)) for q in [(5, 5), (1275, 715)]], ["red"] * 2)
    xdo("key", "f")
    check("and back", lambda: app("mpv")["fullscreen"], False)
    xdo("key", "q")
    check("q ends it", lambda: (p.poll(), app("mpv")), (0, None))
    check("the screen may go off again", state("idle_inhibited"), False)


def centre(i):
    w, vp = next(w for w in cmd("state")["windows"] if w["id"] == i), n.view()
    return tuple(round(((w[a] - vp[a]) + w[b] / 2) * vp["zoom"]) for a, b in [("x", "width"), ("y", "height")])


def notes():
    """mako: a notification, over windows, that a click takes away; the keyboard stays where it is."""
    start(QUICK)
    n.focus_x_window()
    foot("sh")
    n.write("mako", "background-color=#208040\nwidth=300\nheight=100\nmargin=10\nborder-size=0\nborder-radius=0\n")
    n.write("notes.sh", f"mako -c {n.SP}/mako & sleep 1\nnotify-send -t 60000 hello world\nsleep 1000\n")
    prog("dbus-run-session", "sh", n.SP + "/notes.sh")
    check("a notification shows", lambda: px(1255, 15), (0x20, 0x80, 0x40))
    check("the terminal keeps the keyboard", app("foot")["focused"])
    move(1250, 20)
    xdo("click", 1)
    check("a click takes it away", lambda: px(1255, 15) != (0x20, 0x80, 0x40))


def outputs():
    """wlr-randr and kanshi change the scale; swaybg follows."""
    start(QUICK)
    prog("swaybg", "-c", "#308050")
    check("swaybg: a wallpaper", lambda: [px(5, 5), px(1275, 715)], [(0x30, 0x80, 0x50)] * 2)
    check("wlr-randr lists the output", "winit" in run("wlr-randr").stdout)
    check("wlr-randr sets the scale", run("wlr-randr", "--output", "winit", "--scale", "2").returncode, 0)
    check("it is set", lambda: n.mon()["scale"], 2.0)
    check("the wallpaper still covers it", lambda: [px(5, 5), px(1275, 715)], [(0x30, 0x80, 0x50)] * 2)
    n.write("kanshi", "profile {\n output winit scale 1.5\n}\n")
    prog("kanshi", "-c", n.SP + "/kanshi")
    check("kanshi's profile is applied", lambda: n.mon()["scale"], 1.5)


CHROME = next((p for p in ["/opt/pw-browsers/chromium", shutil.which("chromium"), shutil.which("google-chrome")]
               if p and os.path.exists(p)), "chromium")


def chinese():
    """fcitx5: words are put together in a text field, with the list of them under the text; binds still work."""
    start(QUICK + "}\nbinds { Alt+U { spawn-sh \"touch $XDG_RUNTIME_DIR/ran\"; }")
    from PIL import Image, ImageChops
    n.focus_x_window()
    home = n.SP + "/home"
    os.makedirs(home + "/fcitx5")
    n.write("home/fcitx5/config", "[Behavior]\nActiveByDefault=True\n")
    n.write("home/fcitx5/profile", "[Groups/0]\nName=Default\nDefault Layout=us\nDefaultIM=pinyin\n\n"
            "[Groups/0/Items/0]\nName=keyboard-us\n\n[Groups/0/Items/1]\nName=pinyin\n\n[GroupOrder]\n0=Default\n")
    # (No `kill %1`: the bus goes when this ends, and fcitx5 with it.)
    n.write("go.sh", f"fcitx5 &\nuntil fcitx5-remote; do sleep 0.1; done\nzenity --entry --text=type > {n.SP}/typed\nfcitx5-remote -e\n")
    prog("dbus-run-session", "sh", n.SP + "/go.sh", env=dict(
        n.wenv, XDG_CONFIG_HOME=home, XDG_DATA_HOME=home + "/data", GDK_BACKEND="wayland", GTK_IM_MODULE="wayland",
        GSK_RENDERER="cairo", NO_AT_BRIDGE="1", GTK_A11Y="none"))
    w = need("zenity", lambda: next(iter(cmd("state")["windows"]), None))
    settled()

    def shot():
        run("grim", n.SP + "/s.png")
        return Image.open(n.SP + "/s.png").convert("RGB")

    def listed():
        """Where the screen is not what it was: the text and the list under it."""
        box = ImageChops.difference(before, shot()).getbbox()
        return box and box[2] - box[0] > 200 and box
    before = shot()

    def ready():
        """fcitx5 takes a moment to see that there is a text field, and says nothing when it has. (One letter: of a
        word it could get only the end.)"""
        xdo("type", "a")
        settle(0.3)
        up = listed()
        xdo("key", "Escape" if up else "BackSpace")
        return up
    need("fcitx5", ready)
    need("an empty field", lambda: not listed())
    xdo("type", "nihao")
    box = need("the list of words", listed)
    check("the list is right under the text, not under the window", box[3] < w["y"] + w["height"] - n.view()["y"], True)
    xdo("key", "alt+u")
    check("a bind works meanwhile", lambda: os.path.exists(n.SP + "/run/ran"))
    xdo("key", "space")
    need("the list to go", lambda: not listed())
    xdo("key", "Return")
    check("what was typed", lambda: read("typed"), "\u4f60\u597d\n")


def turned():
    """A monitor on its side: drawn, pointed at and captured the right way."""
    start(QUICK)
    from PIL import Image
    a = n.paint("red", 300, 100, "d03030")
    blue = n.paint("blue", 100, 100, "3050d0")

    def look(transform, screen, panel):
        """`panel`: where a point of the picture is on the monitor."""
        run("wlr-randr", "--output", "winit", "--transform", transform)
        check(f"{transform}: the size of the picture", lambda: (n.mon()["width"], n.mon()["height"]), screen)
        cmd("panto 0 0"); cmd(f"move {a} 100 200"); cmd(f"move {blue} 100 300"); settled()
        # paint has a light square in its top right corner.
        spots = [(385, 215), (385, 285), (115, 385), (185, 315)]
        kinds = ["light", "red", "blue", "light"]
        kind = lambda p: "light" if min(p) > 200 else color(p)
        check("drawn", lambda: [kind(px(*panel(*p))) for p in spots], kinds)
        check("nothing next to it", lambda: color(px(*panel(385, 315))), "root")

        def point(x, y):
            xdo("mousemove", *panel(x, y))
            return n.arrived(x, y)["keyboard_focus"]
        check("the pointer is on what is drawn there", (point(385, 215), point(115, 385)), ({"window": a}, {"window": blue}))
        run("grim", n.SP + "/s.png")
        im = Image.open(n.SP + "/s.png").convert("RGB")
        check("grim: upright", (im.size, [kind(im.getpixel(p)) for p in spots]), (screen, kinds))
        run("grim", "-g", "100,200 300x100", n.SP + "/s.png")
        im = Image.open(n.SP + "/s.png").convert("RGB")
        check("grim: a part", (im.size, color(im.getpixel((290, 90)))), ((300, 100), "red"))

    w, h = SCREEN
    look("normal", (w, h), lambda x, y: (x, y))
    look("90", (h, w), lambda x, y: (y, h - x))
    look("180", (w, h), lambda x, y: (w - x, h - y))
    look("270", (h, w), lambda x, y: (w - y, x))
    look("flipped", (w, h), lambda x, y: (w - x, y))


def browser():
    """Chromium: tabs torn off and put back, its menu, fullscreen, typing, the clipboard."""
    start(QUICK + "snap-distance 0\n")
    n.focus_x_window()
    for name, c in [("Alpha", "d03030"), ("Beta", "3050d0")]:
        n.write(name + ".html", f"<title>{name}</title><style>html{{background:#{c}}}</style><textarea autofocus "
                f"style='width:300px;height:300px' oninput='document.title=\"{name} \"+value'></textarea>"
                "<script>onkeydown=e=>{if(e.key=='F2')document.documentElement.requestFullscreen()}</script>")
    prog(CHROME, "--no-sandbox", "--test-type", "--ozone-platform=wayland", "--disable-gpu", "--no-first-run",
         "--no-default-browser-check", "--disable-background-networking", "--disable-component-update",
         "--host-resolver-rules=MAP * ~NOTFOUND", "--no-proxy-server",   # nothing here needs the network
         f"--user-data-dir={n.SP}/chrome",
         *[f"file://{n.SP}/{name}.html" for name in ["Alpha", "Beta"]])
    title = lambda name: next((w for w in cmd("state")["windows"] if w["title"].startswith(name)), None)
    # (Its first start takes long on a busy machine.)
    a = need("the first tab", lambda: title("Alpha"), 60)["id"]
    check("it gives its window an icon", lambda: (title("Alpha")["icon"] or "").endswith(".pam"))
    cmd(f"resize {a} 800 500"); cmd(f"move {a} 100 100"); cmd("home")
    check("resizes", lambda: geometry(a), (800, 500))
    check("draws its page", lambda: color(px(700, 500)), "red")

    def drag(points):
        for x, y in points:
            move(x, y)
            settle(0.03)
    # The tabs are 256 px wide or less; the second one starts after the first.
    move(400, 118)
    settle(0.3)
    xdo("mousedown", 1)
    drag([(400 + 4 * k, 118 + 30 * k) for k in range(12)])
    b = need("a window of its own", lambda: title("Beta"))["id"]
    at = lambda: (round((w := title("Beta"))["x"] - n.view()["x"]), round(w["y"] - n.view()["y"]))
    # (It opens somewhere else, and is put there a moment later.)
    x, y = need("under the pointer", lambda: (p := at())[0] < 444 and 400 < p[1] < 448 and p)
    drag([(444 + 20 * k, 448 + 5 * k) for k in range(5)])
    check("which goes along with the pointer", at, (x + 80, y + 20))
    xdo("mouseup", 1)
    move(300, 650)
    settle()
    check("and stays where it is let go", at(), (x + 80, y + 20))
    check("with the page of the tab", lambda: color(px(x + 700, 690)), "blue")
    # Back: its only tab onto the other window's.
    cmd(f"move {b} 100 640"); cmd(f"focus {b}"); cmd("home")
    settled()
    move(200, 658)
    settle(0.3)
    xdo("mousedown", 1)
    drag([(200 + 20 * k, 658 - 45 * k) for k in range(12)] + [(430, 118), (440, 118), (450, 118)])
    def gone():   # the tab is among the others now; a slow Chromium wants to see the pointer move there
        gone.x = 890 - gone.x
        move(gone.x, 118)
        return len(cmd("state")["windows"]) == 1
    gone.x = 450
    need("the window to go", gone)
    xdo("mouseup", 1)
    check("a tab can be put back", lambda: [w["title"][:4] for w in cmd("state")["windows"]], ["Beta"])

    # The page has the keyboard: type, copy, and paste from elsewhere.
    # (In the text box, with or without a bar above the page as Chrome for Testing has.)
    move(300, 350)
    xdo("click", 1)
    xdo("type", "hello")
    check("what is typed arrives", lambda: bool(title("Beta hello")))
    xdo("key", "ctrl+a", "ctrl+c")
    check("what is copied too", lambda: run("wl-paste", "-n").stdout, "hello")
    subprocess.run(["wl-copy", "from outside"], env=n.wenv, timeout=20)
    xdo("key", "ctrl+a", "ctrl+v")
    check("and what is pasted", lambda: bool(title("Beta from outside")))
    grey = px(700, 500)
    move(700, 500)
    xdo("click", 3)
    check("a menu opens at the pointer", lambda: px(720, 520) != grey)
    xdo("key", "Escape")
    check("Escape closes it", lambda: px(720, 520), grey)
    xdo("key", "F2")
    check("a page can go fullscreen", lambda: title("Beta")["fullscreen"])
    check("over all of the screen", lambda: [color(px(*p)) for p in [(5, 600), (1275, 715)]], ["blue"] * 2)
    xdo("key", "Escape")
    check("and back", lambda: (title("Beta")["fullscreen"], geometry(title("Beta")["id"])), (False, (800, 500)))


def firefox():
    """Firefox: sharp at the zoom, a menu in its page, typing, fullscreen by a click, closing."""
    import http.server, json, threading   # the page tells a server here how it is doing
    got = {}
    page = b"""<title>Page</title><style>html{background:#3050d0}select,button{position:absolute;left:100px}</style>
<select style="top:100px;font-size:40px"><option>one<option>two</select>
<button style="top:250px;width:300px;height:80px" onclick="document.documentElement.requestFullscreen()">full</button>
<script>let post=(o)=>fetch('/',{method:'POST',body:JSON.stringify(o)});onkeydown=e=>post({key:e.key});
setInterval(()=>post({dpr:devicePixelRatio,w:innerWidth,full:!!document.fullscreenElement}),200)</script>"""

    class Page(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(page)

        def do_POST(self):
            got.update(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
            self.send_response(200)
            self.end_headers()

        def log_message(self, *_):
            pass
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Page)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    start(QUICK)
    n.focus_x_window()
    os.mkdir(n.SP + "/profile")
    n.write("profile/user.js", "".join(f'user_pref("{k}", {v});\n' for k, v in {
        "browser.shell.checkDefaultBrowser": "false", "browser.aboutwelcome.enabled": "false", "network.proxy.type": "0",
        "datareporting.policy.dataSubmissionEnabled": "false", "app.normandy.enabled": "false",
        "browser.tabs.warnOnClose": "false", "browser.warnOnQuit": "false", "termsofuse.bypassNotification": "true"}.items()))
    env = {k: v for k, v in n.wenv.items() if k != "DISPLAY" and "proxy" not in k.lower()}
    p = prog("firefox", "--no-remote", "--profile", n.SP + "/profile", f"http://127.0.0.1:{server.server_port}/",
             env=dict(env, MOZ_ENABLE_WAYLAND="1", HOME=n.SP))
    title = lambda: next((w for w in cmd("state")["windows"] if w["title"].startswith("Page")), None)
    # (Its first start takes long on a busy machine.)
    i = need("its page", lambda: got.get("w") and title(), 60)["id"]
    cmd(f"resize {i} 800 600"); cmd(f"move {i} 0 0"); cmd("home"); cmd(f"focus {i}")
    check("resizes", lambda: (geometry(i), got["w"]), ((800, 600), 800))
    cmd("zoom 2")
    check("sharp when zoomed in", lambda: got["dpr"], 2)
    cmd("home"); cmd("zoom 1"); cmd("panto 0 0")
    check("and back", lambda: got["dpr"], 1)
    check("draws its page", lambda: color(px(700, 500)), "blue")
    # The page starts below the tabs and the address.
    top = next(y for y in range(600) if color(px(700, y)) == "blue")
    blue = lambda: sum(color(px(x, y)) == "blue" for x in range(90, 400, 10) for y in range(top + 160, top + 245, 5))
    before = blue()
    move(130, top + 125)
    xdo("click", 1)
    check("a menu opens in the page", lambda: blue() < before)
    xdo("key", "Escape")
    check("Escape closes it", blue, before)
    xdo("key", "a")
    check("what is typed arrives", lambda: got.get("key"), "a")
    move(250, top + 290)
    xdo("click", 1)
    check("a click makes it fullscreen", lambda: (got["full"], title()["fullscreen"], got["w"]), (True, True, SCREEN[0]))
    xdo("key", "Escape")
    check("and back", lambda: (got["full"], title()["fullscreen"], geometry(i)), (False, False, (800, 600)))
    cmd(f"close {i}")
    check("it closes when asked", title, None)
    # (Now and then it waits for up to 30 seconds to send its statistics, in glean_core::uploader_shutdown.)
    n.wait(lambda: p.poll() is not None, 45)
    check("the program is gone", p.poll() is not None)


def portal():
    """Sharing the screen as browsers and OBS do: xdg-desktop-portal, xdg-desktop-portal-wlr and PipeWire."""
    start(QUICK + "root-color #203040\n")
    spawn([n.PAINT, "A", "300", "200", "ff0000"])
    got = n.share(n.win("A")["id"])
    if "unable to receive a valid format" in (read("xdg-desktop-portal-wlr.log") or ""):
        print("SKIP xdg-desktop-portal-wlr before 0.8 needs a video card: tests/vm.py", flush=True)
        return
    check("it works", got, n.SP + "/shared.png")
    if os.path.exists(got):
        with Image.open(got) as im:
            colours = {c: count for count, c in im.convert("RGB").getcolors(1 << 20)}
        check("all of it arrives", im.size, SCREEN)
        check("with the window", colours.get((255, 0, 0), 0) > 40000)
        check("and what is around it", colours.get((0x20, 0x30, 0x40), 0) > 900000)


def flatpak():
    """An app in a real Flatpak sandbox: it gets a socket of its own, on which it cannot look at or type into others."""
    version = tuple(int(v) for v in run("flatpak", "--version").stdout.split()[1].split(".")[:2])
    if version < (1, 16):
        print("SKIP flatpak before 1.16 gives its apps the ordinary socket", flush=True)
        return
    start(QUICK)
    # No store is asked for anything: the runtime is a handful of this machine's own programs.
    n.wenv.update(HOME=n.SP + "/home", XDG_DATA_HOME=n.SP + "/home/data")
    usr, files, arch = n.SP + "/rt/usr", n.SP + "/app/files", os.uname().machine
    for d in (usr + "/bin", n.SP + "/rt/files", files, n.SP + "/app/export", n.SP + "/home"):
        os.makedirs(d)
    for program in [*map(shutil.which, ("sh", "ls", "grim", "wl-copy", "wl-paste", "wtype")), n.PAINT]:
        shutil.copy(program, usr + "/bin")
        for lib in re.findall(r"(/\S+\.so\S*)", run("ldd", program).stdout):
            to = usr + "/" + lib.removeprefix("/usr").lstrip("/")
            os.makedirs(os.path.dirname(to), exist_ok=True)
            shutil.copy(lib, to)
    ref = f"org.uwc.Platform/{arch}/1"
    n.write("rt/metadata", f"[Runtime]\nname=org.uwc.Platform\nruntime={ref}\nsdk={ref}\n")
    n.write("app/metadata", f"[Application]\nname=org.uwc.Test\nruntime={ref}\nsdk={ref}\ncommand=sh\n"
                            "[Context]\nsockets=wayland;\n")
    for made in (["build-export", "--runtime", n.SP + "/repo", n.SP + "/rt", "1"],
                 ["build-export", n.SP + "/repo", n.SP + "/app", "1"],
                 ["--user", "remote-add", "--no-gpg-verify", "here", n.SP + "/repo"],
                 ["--user", "install", "-y", "--noninteractive", "here", "org.uwc.Test//1"]):
        r = run("flatpak", *made)
        if r.returncode:
            check("flatpak " + made[0], r.stderr[-500:], "")
            return

    def inside(*args):
        return ["dbus-run-session", "--", "flatpak", "--user", "run", f"--command={args[0]}", "org.uwc.Test//1", *args[1:]]

    run("wtype", "x")   # (uwc keeps the keyboard map of the last one)
    open_files = lambda: len(os.listdir(f"/proc/{n.uwc_proc.pid}/fd"))
    before = open_files()
    prog(*inside("paint", "F", "300", "200", "ff0000"))
    w = n.win("F")
    cmd(f"move {w['id']} 100 100")
    check("its window shows", n.at(250, 200), "red")
    check("and has the keyboard", lambda: n.win("F")["focused"])
    seen = run(*inside("ls", "-R", "/run", "/tmp", n.SP)).stdout.split()
    check("it sees a Wayland socket", any(f.startswith("wayland-") for f in seen))
    check("but not the control socket", [f for f in seen if f.endswith(".sock")], [])
    for tool, asks in (("grim", ["/tmp/x.png"]), ("wtype", ["leak"])):
        r = run(*inside(tool, *asks))
        check(f"{tool} works outside it", run(tool, *[a.replace("/tmp", n.SP) for a in asks]).returncode, 0)
        check(f"and not inside: {r.stderr.strip().splitlines()[-1]}", r.returncode != 0)
    prog(*inside("wl-copy", "-f", "from inside"))
    check("it can copy", lambda: run("wl-paste", "-n").stdout, "from inside")
    cmd(f"close {w['id']}")
    subprocess.run(["wl-copy", "--clear"], env=n.wenv, timeout=20)
    check("nothing of them is left behind", open_files, before)


NEEDS = {
    terminal: "foot wtype", lock: "swaylock foot grim", bar: "waybar foot dbus-run-session", launcher: "fuzzel foot",
    clipboard: "wl-copy wl-paste xclip xterm Xwayland", pictures: "grim slurp wf-recorder ffprobe",
    gtk3: "gtk3-demo dbus-run-session", gtk4: "gtk4-demo dbus-run-session",
    java: "java Xwayland",
    video: "mpv ffmpeg swayidle", notes: "mako notify-send foot dbus-run-session", outputs: "wlr-randr kanshi swaybg", turned: "wlr-randr grim", chinese: "fcitx5 zenity dbus-run-session grim",
    browser: CHROME + " wl-copy wl-paste", firefox: "firefox",
    flatpak: "flatpak dbus-run-session grim wtype wl-copy wl-paste",
    portal: "dbus-run-session pipewire wireplumber gst-launch-1.0",
}


def needing(f, programs):
    def section():
        missing = [p for p in programs.split() if not shutil.which(p)]
        if missing:
            print(f"SKIP {f.__name__}: no {', '.join(missing)} here", flush=True)
        else:
            f()
            if n.failed and os.environ.get("UWC_TEST_LOGS"):
                for name in sorted(os.listdir(n.SP)):
                    if name.endswith(".log"):
                        print(f"--- {name}\n" + open(f"{n.SP}/{name}", errors="replace").read()[-1500:])
    return section


n.SECTIONS = {f.__name__: needing(f, p) for f, p in NEEDS.items()}
n.SCRIPT = os.path.abspath(__file__)

if __name__ == "__main__":
    n.main(sys.argv[1:])
