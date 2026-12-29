#!/usr/bin/env python3
"""Share the screen as a browser or OBS does, and write the third picture that arrives: `share.py OUT.png`.

It starts a D-Bus session with PipeWire and xdg-desktop-portal of its own (their logs and settings go next to OUT.png),
asks the portal for a screen cast and has GStreamer read it from PipeWire. tests/real.py and tests/vm.py run it, with
`share` of tests/nested.py. `PORTAL_WLR` is another xdg-desktop-portal-wlr than the installed one.
Needs xdg-desktop-portal, xdg-desktop-portal-wlr, pipewire, wireplumber, python3-gi, gstreamer1.0-pipewire,
gstreamer1.0-tools and gstreamer1.0-plugins-good.
"""
import glob, os, subprocess, sys, time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.abspath(sys.argv[1])
DIR = os.path.dirname(OUT)

if "--inside" not in sys.argv:
    for name, text in [("xdg-desktop-portal/uwc-portals.conf", open(ROOT + "/uwc-portals.conf").read()),
                       ("xdg-desktop-portal-wlr/config", "[screencast]\nchooser_type=none\n"),
                       # Without this WirePlumber 0.4 wants logind, which containers do not have.
                       ("wireplumber/bluetooth.lua.d/80-no-logind.lua", 'bluez_monitor.properties["with-logind"] = false\n')]:
        os.makedirs(os.path.dirname(f"{DIR}/config/{name}"), exist_ok=True)
        with open(f"{DIR}/config/{name}", "w") as f:
            f.write(text)
    env = dict(os.environ, XDG_CURRENT_DESKTOP="uwc", XDG_CONFIG_HOME=DIR + "/config")
    # "--" ends what dbus-run-session reads itself.
    os.execvpe("dbus-run-session", ["dbus-run-session", "--", sys.executable, *sys.argv, "--inside"], env)

from gi.repository import Gio, GLib

bus = Gio.bus_get_sync(Gio.BusType.SESSION)


def service(program, *arguments, ready):
    """Start one of the programs, and wait until it is there."""
    log = open(f"{DIR}/{os.path.basename(program)}.log", "w")
    subprocess.Popen([program, *arguments], stdout=log, stderr=log)
    end = time.monotonic() + 60   # (a virtual machine on a busy computer is slow)
    while not ready():
        if time.monotonic() > end:
            sys.exit(f"share.py: {program} does not start")
        time.sleep(0.05)


def on_the_bus(name):
    call = ("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameHasOwner")
    return lambda: bus.call_sync(*call, GLib.Variant("(s)", (name,)), None, 0, 5000, None).unpack()[0]


libexec = next(d for d in ["/usr/libexec", "/usr/lib"] if os.path.exists(d + "/xdg-desktop-portal"))
service("pipewire", ready=lambda: glob.glob(os.environ["XDG_RUNTIME_DIR"] + "/pipewire-0"))
service("wireplumber", ready=lambda: "WirePlumber" in subprocess.run(["pw-cli", "ls", "Client"], capture_output=True, text=True).stdout)
service(os.environ.get("PORTAL_WLR", libexec + "/xdg-desktop-portal-wlr"), "-l", "DEBUG", ready=on_the_bus("org.freedesktop.impl.portal.desktop.wlr"))
service(libexec + "/xdg-desktop-portal", "-v", ready=on_the_bus("org.freedesktop.portal.Desktop"))
portal = Gio.DBusProxy.new_sync(bus, 0, None, "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop",
                                "org.freedesktop.portal.ScreenCast")
sender = bus.get_unique_name()[1:].replace(".", "_")
loop = GLib.MainLoop()
count = 0


def ask(method, signature, *arguments, **options):
    """Call the portal; what it says comes as a signal of a request object."""
    global count
    count += 1
    token = f"t{count}"
    answer = []

    def said(*signal):
        answer.append(signal[5].unpack())
        loop.quit()
    path = f"/org/freedesktop/portal/desktop/request/{sender}/{token}"
    bus.signal_subscribe(None, "org.freedesktop.portal.Request", "Response", path, None, 0, said)
    options = {"handle_token": GLib.Variant("s", token), **options}
    portal.call_sync(method, GLib.Variant(f"({signature}a{{sv}})", (*arguments, options)), 0, 20000, None)
    if not answer:
        loop.run()
    code, results = answer[0]
    if code:
        sys.exit(f"share.py: {method} was refused ({code})")
    return results


session = ask("CreateSession", "", session_handle_token=GLib.Variant("s", "session"))["session_handle"]
ask("SelectSources", "o", session, types=GLib.Variant("u", 1), cursor_mode=GLib.Variant("u", 2))
streams = ask("Start", "os", session, "")["streams"]
node, about = streams[0]
print("stream", about, flush=True)
_, fds = portal.call_with_unix_fd_list_sync("OpenPipeWireRemote", GLib.Variant("(oa{sv})", (session, {})), 0, 20000, None, None)
fd = fds.steal_fds()[0]
os.set_inheritable(fd, True)
# (One comes for every change on the screen, and none without.)
sys.exit(subprocess.run(["timeout", "30", "gst-launch-1.0", "-v", "pipewiresrc", f"fd={fd}", f"path={node}", "num-buffers=3", "!",
                         "videoconvert", "!", "video/x-raw,format=RGB", "!", "pngenc", "!", "multifilesink", "location=" + sys.argv[1]],
                        pass_fds=[fd]).returncode)
