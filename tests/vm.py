#!/usr/bin/env python3
"""uwc as a real session, in a virtual machine: DRM, libinput, seatd, virtual terminals.

The other tests run uwc nested or without a screen, so nothing in src/backend/udev.rs runs there. Here QEMU has a
video card with two monitors (and for some sections a second card), a keyboard and a mouse, and its Linux has the root
file system of this machine, read-only (what it writes stays in its memory; it has no network). It is no NVIDIA or any
other real card: the drawing is done in software, and there is no colour table, no variable refresh rate and no way to
see the hardware cursor.

    cargo build --examples --bins
    python3 tests/vm.py                    # every section, two at a time
    python3 tests/vm.py outputs            # only these
    python3 tests/vm.py --keep DIR input   # keep the logs and pictures in DIR

Needs: qemu-system-x86, busybox-static, seatd, kmod, zstd, python3-pil (for `sharing` what tests/share.py says too), and a kernel with its modules: the one of this
machine, or one unpacked somewhere (`--kernel DIR`). In a container, for example:

    apt-get download linux-image-6.8.0-100-generic linux-modules-6.8.0-100-generic
    for f in linux-*.deb; do dpkg-deb -x $f vm-kernel; done
    python3 tests/vm.py --kernel vm-kernel

Faster with /dev/kvm; without it a section takes about a minute.
"""
import fcntl, glob, gzip, json, os, re, shutil, signal, socket, struct, subprocess, sys, tempfile, time
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SHARE = "/uwc-vm"   # in the machine: the directory it shares with vm.py
TWO_CARDS = ["cards", "swapped", "chosen", "mirrored", "hdr_cards"]   # sections with a second video card
LIMIT = 240         # seconds for a section
MODULES = ["virtio_pci", "9pnet_virtio", "9p", "overlay", "virtio_input", "evdev", "uinput", "virtio_gpu"]
INIT = f"""#!/bin/busybox sh
/bin/busybox mkdir -p /sbin /usr/bin /usr/sbin; /bin/busybox --install -s
mount -t proc proc /proc; mount -t sysfs sys /sys; mount -t devtmpfs dev /dev
for m in $(cat /modules/order); do insmod /modules/$m; done
mount -t 9p -o trans=virtio,version=9p2000.L,msize=512000,ro,cache=loose root /lower
mount -t tmpfs tmpfs /upper; mkdir /upper/files /upper/work
mount -t overlay -o lowerdir=/lower,upperdir=/upper/files,workdir=/upper/work overlay /root
for d in proc sys dev; do mount --move /$d /root/$d; done
mkdir -p /root/dev/shm /root/dev/pts /root{SHARE}
mount -t tmpfs tmpfs /root/dev/shm; mount -t devpts devpts /root/dev/pts; mount -t tmpfs tmpfs /root/run
mount -t 9p -o trans=virtio,version=9p2000.L,cache=none share /root{SHARE}
exec switch_root /root /bin/sh {SHARE}/run.sh
"""


# ---- this machine: starting the other one, and doing what it asks ------------------------------------


def cpio(files):
    """An initramfs: `files` is [(path, mode, bytes)]."""
    out = bytearray()
    for i, (path, mode, data) in enumerate([*files, ("TRAILER!!!", 0, b"")]):
        name = path.encode() + b"\0"
        fields = [i + 1, mode, 0, 0, 1, 0, len(data), 0, 0, 0, 0, len(name), 0]
        out += b"070701" + b"".join(b"%08X" % f for f in fields) + name
        out += b"\0" * (-len(out) % 4) + data
        out += b"\0" * (-len(out) % 4)
    return bytes(out)


def unpacked(module):
    data = open(module, "rb").read()
    if module.endswith(".gz"):
        return gzip.decompress(data)
    if module.endswith((".zst", ".xz")):
        return subprocess.run(["zstd" if module.endswith(".zst") else "xz", "-dc"], input=data, stdout=subprocess.PIPE, check=True).stdout
    return data


def initramfs(root, version):
    if not glob.glob(f"{root}/lib/modules/{version}/modules.dep*"):
        subprocess.run(["depmod", "-b", root, version], check=True)
    paths = []
    for m in MODULES:
        out = subprocess.run(["modprobe", "-d", root, "-S", version, "--show-depends", m], capture_output=True, text=True, check=True).stdout
        paths += [l.split()[1] for l in out.splitlines() if l.startswith("insmod")]
    paths = list(dict.fromkeys(paths))
    names = [os.path.basename(p) for p in paths]
    directory, program = 0o40755, 0o100755
    files = [(d, directory, b"") for d in ["bin", "proc", "sys", "dev", "lower", "upper", "root", "modules"]]
    files += [("bin/busybox", program, open(shutil.which("busybox"), "rb").read()), ("init", program, INIT.encode())]
    files += [("modules/" + n, 0o100644, unpacked(p)) for n, p in zip(names, paths)]
    files.append(("modules/order", 0o100644, " ".join(names).encode()))
    return gzip.compress(cpio(files), 1)


def has_kvm():
    """Whether /dev/kvm is there, for us, and makes machines (in a container it may not)."""
    try:
        with open("/dev/kvm", "r+b", buffering=0) as kvm:
            os.close(fcntl.ioctl(kvm, 0xAE01, 0))   # KVM_CREATE_VM
            return True
    except OSError:
        return False


class Machine:
    def __init__(self, share, kernel, initrd, section):
        self.share = share
        with open(share + "/run.sh", "w") as f:
            f.write(f"""export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin HOME=/root
exec > {SHARE}/out 2>&1
for d in /usr/lib/systemd /lib/systemd /usr/sbin; do [ -x $d/systemd-udevd ] && $d/systemd-udevd --daemon 2> /dev/null && break; done
udevadm trigger; udevadm settle
cd {ROOT} && PYTHONDONTWRITEBYTECODE=1 {sys.executable} -u {ROOT}/tests/vm.py --inside {section}
echo $? > {SHARE}/status; dmesg > {SHARE}/dmesg; sync
echo o > /proc/sysrq-trigger; sleep 60
""")
        with open(share + "/initrd", "wb") as f:
            f.write(initrd)
        shared = lambda path, tag, more="": ["-virtfs", f"local,path={path},mount_tag={tag},security_model=none,multidevs=remap{more}"]
        # (QEMU 8.2 gets AVX wrong when it emulates it: Mesa's scaled pictures come out with a grid over them. A real
        # processor is taken as it is: without AVX but with AVX-512 Linux does not start.)
        accel, cpu = ("kvm", "host") if has_kvm() else ("tcg,thread=multi", "max,-avx,-avx2,-fma,-f16c")
        self.process = subprocess.Popen([
            "qemu-system-x86_64", "-machine", "q35", "-accel", accel, "-cpu", cpu, "-smp", "2",
            "-m", "3G", "-nic", "none", "-display", "none", "-vga", "none", "-no-reboot",
            "-kernel", kernel, "-initrd", share + "/initrd",
            "-append", "console=ttyS0 quiet panic=-1 mitigations=off video=Virtual-2:800x600e",
            *shared("/", "root", ",readonly=on"), *shared(share, "share"),
            "-serial", f"file:{share}/console", "-qmp", f"unix:{share}/qmp,server=on,wait=off",
            "-device", "virtio-gpu-pci,id=gpu,max_outputs=2,xres=1024,yres=768",
            "-device", "virtio-keyboard-pci", "-device", "virtio-mouse-pci",
            *(["-device", "virtio-gpu-pci,id=gpu2,max_outputs=1,xres=640,yres=480"] if section in TWO_CARDS else []),
        ], stderr=open(share + "/qemu", "w"))
        self.qmp = None

    def ask(self, command, arguments):
        if self.qmp is None:
            s = socket.socket(socket.AF_UNIX)
            s.connect(self.share + "/qmp")
            self.qmp = s.makefile("rw")
            self.qmp.readline()
            self.ask("qmp_capabilities", {})
        self.qmp.write(json.dumps({"execute": command, "arguments": arguments}) + "\n")
        self.qmp.flush()
        while not {"return", "error"} & (answer := json.loads(self.qmp.readline())).keys():
            pass
        return answer

    def run(self):
        """Until it is done: what it writes to `ask` goes to QEMU, and the answer to `answer`."""
        end = time.monotonic() + LIMIT
        while self.process.poll() is None and time.monotonic() < end:
            try:
                question = json.load(open(self.share + "/ask"))
            except FileNotFoundError:
                time.sleep(0.01)
                continue
            os.remove(self.share + "/ask")
            if "filename" in question["arguments"]:
                question["arguments"]["filename"] = self.share + "/" + question["arguments"]["filename"]
            hand_over(self.share + "/answer", self.ask(**question))
        if self.process.poll() is None:
            self.process.kill()
        self.process.wait()


def hand_over(path, what):
    with open(path + ".new", "w") as f:
        json.dump(what, f)
    os.rename(path + ".new", path)


def main(args):
    kernel_root, keep, names = "/", None, []
    while args:
        a = args.pop(0)
        if a == "--kernel":
            kernel_root = os.path.abspath(args.pop(0))
        elif a == "--keep":
            keep = os.path.abspath(args.pop(0))
        elif a in SECTIONS:
            names.append(a)
        else:
            sys.exit(f"vm.py: no section `{a}`; there are: {' '.join(SECTIONS)}")
    # The image is next to its modules on some systems (Arch), and in /boot with the version in its name on others.
    images = {}
    for modules in sorted(glob.glob(f"{kernel_root}/lib/modules/*/kernel")):
        version = modules.split("/")[-2]
        for image in [f"{kernel_root}/lib/modules/{version}/vmlinuz", f"{kernel_root}/boot/vmlinuz-{version}"]:
            if os.access(image, os.R_OK):
                images[version] = image
    missing = [p for p in ["qemu-system-x86_64", "busybox", "seatd", "modprobe", "udevadm"] if not shutil.which(p)]
    if missing or not images:
        print("SKIP vm:", "no " + ", ".join(missing or ["kernel that can be read, with its modules (see --kernel)"]))
        return
    version, image = images.popitem()
    initrd = initramfs(kernel_root, version)

    def section(name):
        t = time.monotonic()
        with tempfile.TemporaryDirectory(prefix="uwc-vm-") as share:
            Machine(share, image, initrd, name).run()
            read = lambda f: open(f"{share}/{f}", errors="replace").read() if os.path.exists(f"{share}/{f}") else ""
            good = read("status").strip() == "0"
            text = read("out") or read("qemu") + read("console")[-3000:]
            if not good:
                text += f"FAIL {name}\n" + (read("uwc.log")[-3000:] if read("out") else "")
            if keep:
                shutil.copytree(share, f"{keep}/{name}", dirs_exist_ok=True, ignore=shutil.ignore_patterns("qmp", "initrd"))
        print(f"== {name} ({time.monotonic() - t:.1f} s)\n{text}", end="", flush=True)
        return good

    with ThreadPoolExecutor(max(1, (os.cpu_count() or 2) // 2)) as pool:
        good = all(list(pool.map(section, names or SECTIONS)))
    print("ALL OK" if good else "FAILED")
    sys.exit(not good)


# ---- in the machine --------------------------------------------------------------------------------------

RUN = "/run/uwc"
RED, GREEN = (255, 0, 0), (0, 255, 0)
TWO = 'monitor "Virtual-1" { mode 1024 768 }\nmonitor "Virtual-2" { mode 800 600%s }\n'
n = None   # nested.py: `check`, `need`, `cmd` and the like


def outside(execute, **arguments):
    """Ask QEMU for something."""
    hand_over(SHARE + "/ask", {"command": execute, "arguments": arguments})
    n.need("QEMU's answer", lambda: os.path.exists(SHARE + "/answer"))
    answer = json.load(open(SHARE + "/answer"))
    os.remove(SHARE + "/answer")
    if "error" in answer:
        sys.exit(f"FAIL {execute}: {answer}")


def start(config):
    """seatd, and uwc on it as a session of its own."""
    os.makedirs(RUN, 0o700)
    for k in ["WAYLAND_DISPLAY", "DISPLAY"]:
        os.environ.pop(k, None)
    n.SP = SHARE
    n.wenv = dict(os.environ, XDG_RUNTIME_DIR=RUN, XDG_STATE_HOME=RUN, XDG_CACHE_HOME=RUN, LIBSEAT_BACKEND="seatd", RUST_LOG="info", NO_COLOR="1")
    seatd = n.spawn(["seatd"])
    n.need("seatd", lambda: os.path.exists("/run/seatd.sock"))
    configure(config, reload=False)
    log = open(SHARE + "/uwc.log", "w")
    n.uwc_proc = n.spawn(["target/debug/uwc", "--backend", "udev", "-c", RUN + "/config.kdl"], stdout=log, stderr=log)
    sock = n.need("uwc's socket", lambda: n.uwc_proc.poll() is not None or glob.glob(RUN + "/uwc-*.sock"))
    if sock is True:
        sys.exit("FAIL uwc did not start\n" + open(SHARE + "/uwc.log").read()[-3000:])
    n.wenv["WAYLAND_DISPLAY"] = os.path.basename(sock[0])[len("uwc-"):-len(".sock")]
    n.ipc = socket.socket(socket.AF_UNIX)
    n.need("uwc to listen", lambda: n.ipc.connect_ex(sock[0]) == 0)
    n.ipc_file = n.ipc.makefile()
    n.check("the config is right", state()["config_error"], None)
    return seatd


def configure(text, reload=True):
    with open(RUN + "/config.kdl", "w") as f:
        f.write(text + "options { open-ms 0; close-ms 0; move-ms 0; view-ms 0; warp-cursor false }\n")
    if reload:
        n.cmd("reload")


def state():
    return n.cmd("state")


def monitors():
    return {m["name"]: (m["width"], m["height"]) for m in state()["monitors"]}


def cursor():
    c = state()["cursor"]
    return c["x"], c["y"]


# Red and green in the numbers of HDR10 (tests/nested.py works them out).
HDR_RED, HDR_GREEN = (136, 83, 56), (119, 146, 89)


def shown(head, colour, card="gpu", by=0):
    """What monitor `head` gets: its mode, and whether it shows this colour, give or take `by`."""
    from PIL import Image
    outside("screendump", filename=f"{card}{head}.ppm", device=card, head=head)
    with Image.open(f"{SHARE}/{card}{head}.ppm") as im:
        small = im.convert("RGB").resize((im.width // 8, im.height // 8), Image.NEAREST)
        near = lambda p: all(abs(a - b) <= by for a, b in zip(p, colour))
        return im.size, sum(k for k, p in small.getcolors(1 << 20) if near(p)) > 50


def draws(what, head, colour=RED, size=None, by=0):
    size = size or [(1024, 768), (800, 600)][head]
    n.check(what, lambda: shown(head, colour, by=by), (size, True))


def paint(title, colour="ff0000"):
    n.spawn([n.PAINT, title, "300", "200", colour])
    return n.win(title)["id"]


def plug(number, on, card=0):
    """The cable of Virtual-1, -2 or -3."""
    with open(f"/sys/class/drm/card{card}-Virtual-{number}/status", "w") as f:
        f.write("on" if on else "off")
    with open(f"/sys/class/drm/card{card}/uevent", "w") as f:   # what the kernel says when it sees that itself
        f.write("change 00000000-0000-0000-0000-000000000001 HOTPLUG=1\n")


def card_event(card, action):
    """What the kernel says when a video card goes away (`remove`) or comes (`add`)."""
    subprocess.run(["udevadm", "trigger", "--action=" + action, f"/sys/class/drm/card{card}"], check=True)
    subprocess.run(["udevadm", "settle"], check=True)


def terminal(number):
    subprocess.run(["busybox", "chvt", str(number)], check=True)


def in_front():
    return open("/sys/class/tty/tty0/active").read().strip()


def mouse(x, y):
    outside("input-send-event", events=[{"type": "rel", "data": {"axis": a, "value": v}} for a, v in [("x", x), ("y", y)]])


def keys(*names):
    for down, order in [(True, names), (False, names[::-1])]:
        for k in order:
            outside("input-send-event", events=[{"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": k}}}])


class Device:
    """An input device of our own (uinput). `axes`: {code: (min, max, resolution)}, `lights` and `switches`: codes."""
    SYN, KEY, ABS, SW, LED = 0, 1, 3, 5, 0x11

    def __init__(self, name, keys=(), axes={}, lights=(), switches=(), props=(), ids=(3, 0x1234, 1)):
        ioctl = lambda nr, size=4, way=1: way << 30 | size << 16 | ord("U") << 8 | nr
        self.fd = os.open("/dev/uinput", os.O_RDWR | os.O_NONBLOCK)
        for kind, codes, nr in [(self.KEY, keys, 101), (self.ABS, axes, 103), (self.LED, lights, 105), (self.SW, switches, 109)]:
            if codes:
                fcntl.ioctl(self.fd, ioctl(100), kind)
            for c in codes:
                fcntl.ioctl(self.fd, ioctl(nr), c)
        for p in props:
            fcntl.ioctl(self.fd, ioctl(110), p)
        for code, (low, high, resolution) in axes.items():
            fcntl.ioctl(self.fd, ioctl(4, 28), struct.pack("H2x6i", code, 0, low, high, 0, 0, resolution))
        fcntl.ioctl(self.fd, ioctl(3, 92), struct.pack("4H80sI", *ids, 1, name.encode(), 0))
        fcntl.ioctl(self.fd, ioctl(1, 0, 0))
        n.need(name, lambda: name in [i["name"] for i in n.cmd("inputs")["inputs"]])

    def send(self, *events):
        for kind, code, value in [*events, (self.SYN, 0, 0)]:
            os.write(self.fd, struct.pack("llHHi", 0, 0, kind, code, value))
        time.sleep(0.012)   # how often such a device has news

    def tap(self, *codes):
        for down in [1, 0]:
            for c in codes[::1 if down else -1]:
                self.send((self.KEY, c, down))

    def light(self, code):
        """What uwc last told the light, if anything."""
        last = None
        while True:
            try:
                _, _, kind, c, value = struct.unpack("llHHi", os.read(self.fd, 24))
            except BlockingIOError:
                return last
            if (kind, c) == (self.LED, code):
                last = value

    def close(self):
        os.close(self.fd)


BTN_LEFT, BTN_TOUCH, BTN_STYLUS, BTN_PEN = 0x110, 0x14A, 0x14B, 0x140
FINGERS = {1: 0x145, 2: 0x14D, 3: 0x14E, 4: 0x14F}
SLOT, MT_MAJOR, MT_MINOR, MT_X, MT_Y, TRACK, MT_PRESSURE = 0x2F, 0x30, 0x31, 0x35, 0x36, 0x39, 0x3A


class Trackpad(Device):
    """What Linux makes of an Apple Magic Trackpad 2, with its sizes and resolution."""
    WIDE, HIGH = (-3678, 3934, 47), (-2478, 2587, 44)

    def __init__(self):
        axes = {0: self.WIDE, 1: self.HIGH, 0x18: (0, 253, 0), SLOT: (0, 15, 0), TRACK: (0, 65535, 0), MT_X: self.WIDE,
                MT_Y: self.HIGH, MT_MAJOR: (0, 1020, 0), MT_MINOR: (0, 1020, 0), MT_PRESSURE: (0, 253, 0)}
        super().__init__("Apple Inc. Magic Trackpad", [BTN_LEFT, BTN_TOUCH, *FINGERS.values()], axes, props=[0, 2], ids=(3, 0x05AC, 0x0265))
        self.track = 0

    def fingers(self, *paths, steps=20):
        """Put fingers down, move each along its path ((x, y), (x, y)), in mm from the middle, and lift them."""
        unit = lambda mm, r: int((r[0] + r[1]) / 2 + mm * r[2])
        tool = FINGERS[len(paths)]
        for s in range(steps + 1):
            events = []
            for i, ((x0, y0), (x1, y1)) in enumerate(paths):
                x, y = unit(x0 + (x1 - x0) * s / steps, self.WIDE), unit(y0 + (y1 - y0) * s / steps, self.HIGH)
                events.append((self.ABS, SLOT, i))
                if s == 0:
                    self.track += 1
                    events.append((self.ABS, TRACK, self.track))
                events += [(self.ABS, c, v) for c, v in [(MT_X, x), (MT_Y, y), (MT_MAJOR, 400), (MT_MINOR, 360), (MT_PRESSURE, 60)]]
                if i == 0:
                    events += [(self.ABS, 0, x), (self.ABS, 1, y), (self.ABS, 0x18, 60)]
            if s == 0:
                events += [(self.KEY, BTN_TOUCH, 1), (self.KEY, tool, 1)]
            self.send(*events)
        lifted = [e for i in range(len(paths)) for e in [(self.ABS, SLOT, i), (self.ABS, TRACK, -1)]]
        self.send(*lifted, (self.KEY, BTN_TOUCH, 0), (self.KEY, tool, 0), (self.ABS, 0x18, 0))


# ---- the sections ------------------------------------------------------------------------------------------


def outputs():
    """Two monitors: plugged in and out, modes, scale, turned, off, blank, captures."""
    start(TWO % "")
    both = {"Virtual-1": (1024, 768), "Virtual-2": (800, 600)}
    n.check("two monitors with the modes of the config", monitors, both)
    # QEMU's say the same of themselves, except for what the one that is alone says.
    ids = lambda: [m["id"] for m in state()["monitors"]]
    n.check("two that say the same have no names of their own", ids, [None, None])
    A = paint("A")
    draws("a window is on the first", 0)
    draws("and on the second", 1)
    plug(2, False)
    n.check("the second is unplugged", monitors, {"Virtual-1": (1024, 768)})
    n.check("the one that is left has one", lambda: (ids()[0] or "").split(" ")[0], "RHT")
    plug(2, True)
    n.check("and plugged in", monitors, both)
    draws("it shows the window again", 1)
    plug(1, False); plug(2, False)
    n.check("no monitor at all", monitors, {})
    plug(1, True); plug(2, True)
    n.check("both are back", monitors, both)
    draws("and drawn", 0)
    # A monitor that comes and goes at once: Xwayland asks for one that is gone already.
    for on in [False, True] * 4:
        plug(2, on)
    n.check("still two", monitors, both)

    n.cmd("dpms off Virtual-2")
    n.check("one is blank", lambda: open("/sys/class/drm/card0-Virtual-2/dpms").read().strip(), "Off")
    n.cmd("dpms on Virtual-2")
    draws("and wakes up", 1)
    n.cmd("mode Virtual-1 800 600")
    draws("another mode", 0, size=(800, 600))
    n.cmd("mode Virtual-1 1024 768"); n.cmd("scale Virtual-1 2"); n.cmd("home")
    n.check("a scale of 2", lambda: monitors()["Virtual-1"], (512, 384))
    draws("is drawn", 0)
    n.check("a mode it does not have", "error" in n.cmd("mode Virtual-1 1234 567"))
    n.check("no HDR mode either", "error" in n.cmd("hdr Virtual-1 on"))
    configure(TWO % '; transform "90"')
    n.check("one is turned", lambda: monitors()["Virtual-2"], (600, 800))
    draws("its picture is not", 1)
    configure(TWO % "; off")
    n.check("one is off in the config", lambda: list(monitors()), ["Virtual-1"])
    configure(TWO % "")
    n.check("and on", monitors, both)
    n.cmd(f"fullscreen {A}")
    draws("a fullscreen window", 0)
    for what in ["--output", "--ext-output"]:
        r = subprocess.run([n.CAPTURE, what, f"{SHARE}/capture{what}.ppm"], env=n.wenv, capture_output=True, text=True, timeout=30)
        # (Of the output it hears of first, which can be either.)
        n.check(f"capture {what}", r.returncode == 0 and r.stdout.strip() in ["1024x768", "800x600"])


def captures():
    """Pictures in the memory of the video card (`capture-dmabuf`) are those in shared memory."""
    from PIL import Image, ImageChops
    start(TWO % '; transform "90"' + "options { capture-dmabuf true; }")
    A, B = paint("A"), paint("B", "00ff00")
    n.cmd(f"move {A} 20 30"); n.cmd(f"resize {A} 300 200"); n.cmd(f"move {B} 350 100"); n.cmd(f"resize {B} 120 400")
    n.settle()

    def picture(*arguments, on):
        path = f"{SHARE}/{on}{'-'.join(arguments)}.ppm"
        r = subprocess.run([n.CAPTURE, *arguments, path], env=dict(n.wenv, CAPTURE_ON=on), capture_output=True, text=True, timeout=30)
        print(r.stdout + r.stderr, end="")
        return Image.open(path).convert("RGB") if r.returncode == 0 else None

    part, both = ["--region", "10", "20", "300", "250"], ["Virtual-1", "Virtual-2"]
    shots = [(what, on) for on in both for what in [["--output"], part, ["--ext-output"]]]
    shots += [(["--ext-title", "A"], both[0]), (["--title", "B"], both[0])]
    with ThreadPoolExecutor(4) as pool:
        shm = list(pool.map(lambda s: picture(*s[0], on=s[1]), shots))
        gpu = list(pool.map(lambda s: picture("--dmabuf", *s[0], on=s[1]), shots))
    for shot, a, b in zip(shots, shm, gpu):
        n.check(f"capture {shot}", a and b and a.size == b.size and len(a.getcolors(1 << 20)) > 1
            and max(high for _, high in ImageChops.difference(a, b).getextrema()) <= 2)
    n.check("the turned one, as it is on its wire and upright", [shm[3].size, shm[5].size], [(800, 600), (600, 800)])


def refused():
    """A driver that cannot draw into the memory of a program: after a few times that is not offered any more."""
    os.environ["UWC_DEBUG_REFUSE"] = "1"
    start('monitor "Virtual-2" { off; }\noptions { capture-dmabuf true; }')
    paint("A")

    def capture(*how):
        return subprocess.run([n.CAPTURE, *how, SHARE + "/refused.ppm"], env=dict(n.wenv, CAPTURE_ON="Virtual-1"),
                              capture_output=True, timeout=30).returncode
    n.check("in shared memory", capture("--output"), 0)
    n.check("the other way it says so", [capture("--dmabuf", "--output"), capture("--dmabuf", "--ext-output"), capture("--dmabuf", "--output")], [2, 2, 2])
    n.check("and is not offered any more", [capture("--dmabuf", "--output"), capture("--dmabuf", "--ext-output")], [3, 3])
    n.check("programs go on in shared memory", [capture("--output"), capture("--ext-output")], [0, 0])
    n.check("uwc says why", lambda: open(SHARE + "/uwc.log").read().count("captures go through shared memory from now on"), 1)
    n.cmd("timing")
    for i in range(20):
        n.cmd(f"pan {i} 0"); n.settle(0.02)
    took = n.cmd("timing")
    n.check("the time until a picture shows is known", took["shown"]["count"] > 0)
    n.check("and how long the card took to take it", took["queue"]["count"] > 0)


def sharing():
    """The screen shared through xdg-desktop-portal, as in browsers and OBS."""
    from PIL import Image
    needs = ["dbus-run-session", "pipewire", "wireplumber", "gst-launch-1.0"]
    if missing := [p for p in needs if not shutil.which(p)]:
        print("SKIP sharing: no", ", ".join(missing))
        sys.exit(0)
    start('monitor "Virtual-1" { mode 1024 768; }\nmonitor "Virtual-2" { off; }\n')
    A = paint("A")
    n.cmd(f"resize {A} 300 200")
    # (xdg-desktop-portal-wlr before 0.8 refuses unless uwc offers memory of the video card.)
    got = n.share(A)
    n.check("it arrives", got, n.SP + "/shared.png")
    if os.path.exists(got):
        with Image.open(got) as im:
            red = {c: count for count, c in im.convert("RGB").getcolors(1 << 20)}.get(RED, 0)
        n.check("all of it, with the window", (im.size, red > 40000), ((1024, 768), True))


def terminals():
    """Going to another virtual terminal and back, and stopping."""
    start(TWO % "")
    paint("A")
    draws("a window", 0)
    keys("ctrl", "alt", "f3")
    n.check("Ctrl+Alt+F3 goes to another terminal", in_front, "tty3")
    paint("B", "00ff00")
    terminal(1)
    draws("a window opened meanwhile is there on coming back", 0, GREEN)
    at = cursor()
    mouse(30, 10)
    n.check("the mouse works", lambda: cursor() != at)
    terminal(3)
    n.need("the other terminal", lambda: in_front() == "tty3")
    plug(2, False)
    n.settle()
    terminal(1)
    n.check("a monitor unplugged meanwhile", lambda: list(monitors()), ["Virtual-1"])
    terminal(3)
    n.need("the other terminal", lambda: in_front() == "tty3")
    plug(2, True)
    n.settle()
    terminal(1)
    n.check("a monitor plugged in meanwhile", lambda: list(monitors()), ["Virtual-1", "Virtual-2"])
    draws("it shows the window", 1)

    def ticks():
        return sum(map(int, open(f"/proc/{n.uwc_proc.pid}/stat").read().rsplit(")", 1)[1].split()[11:13]))

    def idle():
        before = ticks()
        time.sleep(2)
        return ticks() - before <= 4
    n.check("it does nothing when nothing happens", idle)
    n.uwc_proc.terminate()
    n.check("it stops when told to", n.uwc_proc.poll, 0)
    n.check("and takes its socket away", glob.glob(RUN + "/uwc-*.sock"), [])


def card():
    """The video card goes away and comes back."""
    start(TWO % "" + 'options { render-device "/dev/dri/card9"; }\n')
    paint("A")
    draws("a window", 0)

    log = lambda text: open(SHARE + "/uwc.log").read().count(text)
    n.check("a render-device that is not there does not stop uwc", log("/dev/dri/card9 is not a video card"), 1)
    card_event(0, "remove")
    n.check("the card is gone", lambda: log("GPU /dev/dri/card0 removed"), 1)
    paint("B", "00ff00")
    card_event(0, "add")
    draws("it is back, with a window opened meanwhile", 0, GREEN)
    draws("on both monitors", 1, GREEN)
    terminal(3)
    n.need("the other terminal", lambda: in_front() == "tty3")
    card_event(0, "remove")
    n.check("gone while uwc is not in front", lambda: log("GPU /dev/dri/card0 removed"), 2)
    card_event(0, "add")
    n.settle()
    terminal(1)
    draws("and back when it is", 0)
    files = lambda: len(os.listdir(f"/proc/{n.uwc_proc.pid}/fd"))
    before = files()
    for _ in range(5):
        plug(2, False)
        n.need("one monitor", lambda: len(monitors()) == 1)
        plug(2, True)
        n.need("two monitors", lambda: len(monitors()) == 2)
    n.check("plugging leaves no files open", files() <= before + 3)


THREE = {"Virtual-1": (1024, 768), "Virtual-2": (800, 600), "Virtual-3": (640, 480)}   # when there are two cards


def picture_of(name, head, card):
    """What is on the wire to a monitor, and what is meant to be."""
    from PIL import Image
    path = f"{SHARE}/{name}.ppm"
    subprocess.run([n.CAPTURE, "--output", path], env=dict(n.wenv, CAPTURE_ON=name), capture_output=True, timeout=30)
    outside("screendump", filename=f"{card}{head}.ppm", device=card, head=head)
    return Image.open(f"{SHARE}/{card}{head}.ppm").convert("RGB"), Image.open(path).convert("RGB")


def follows(what, windows, name, head, card):
    """The monitor shows what it should, pixel by pixel, while windows move about."""
    from PIL import ImageChops

    def same():
        got, want = picture_of(name, head, card)
        return got.size == want.size and max(high for _, high in ImageChops.difference(got, want).getextrema()) <= 2
    for x, y in [(10, 10), (200, 150)]:
        for i, w in enumerate(windows):
            n.cmd(f"move {w} {x + 90 * i} {y + 40 * i}")
        n.check(f"{what}, windows at {x},{y}", same)


def cards():
    """A second video card, with a monitor of its own."""
    seatd = start(TWO % "")
    windows = [paint("A"), paint("B", "00ff00")]
    n.check("the monitors of both", monitors, THREE)
    follows("the other card", windows, "Virtual-3", 0, "gpu2")
    log = lambda text: open(SHARE + "/uwc.log").read().count(text)
    n.check("by way of main memory", log("through main memory"), 1)

    n.cmd("dpms off Virtual-3")
    n.check("blank", lambda: open("/sys/class/drm/card1-Virtual-3/dpms").read().strip(), "Off")
    n.cmd("dpms on Virtual-3")
    third = 'monitor "Virtual-3" { %s; }\n'
    configure(TWO % "" + third % 'scale 1.25; transform "90"')
    n.check("turned, at a scale", lambda: monitors()["Virtual-3"], (384, 512))
    follows("turned", windows, "Virtual-3", 0, "gpu2")
    configure(TWO % "")
    n.check("and as it was", monitors, THREE)

    plug(3, False, card=1)
    n.check("the card is closed when it has no monitor", lambda: log("card1 closed"), 1)

    def open_in(p):
        files = glob.glob(f"/proc/{p.pid}/fd/*")
        return "/dev/dri/card1" in [os.readlink(f) for f in files if os.path.lexists(f)]
    n.check("by uwc and by seatd", lambda: [p.args[0] for p in [seatd, n.uwc_proc] if open_in(p)], [])
    n.check("and the monitor gone", lambda: list(monitors()), ["Virtual-1", "Virtual-2"])
    plug(3, True, card=1)
    n.check("and opened when it has one", monitors, THREE)
    follows("back", windows, "Virtual-3", 0, "gpu2")


def swapped():
    """Two video cards that go away and come back, and another terminal."""
    start(TWO % "")
    windows = [paint("A"), paint("B", "00ff00")]
    n.check("the monitors of both", monitors, THREE)
    log = lambda text: open(SHARE + "/uwc.log").read().count(text)
    terminal(3)
    n.need("the other terminal", lambda: in_front() == "tty3")
    n.settle()
    terminal(1)
    follows("after another terminal", windows, "Virtual-3", 0, "gpu2")
    card_event(1, "remove")
    n.check("the card is pulled out", lambda: list(monitors()), ["Virtual-1", "Virtual-2"])
    draws("the first goes on", 0)
    card_event(1, "add")
    n.check("put in again", monitors, THREE)
    card_event(0, "remove")
    n.check("the one that draws is gone", lambda: log("primary GPU /dev/dri/card0 removed"), 1)
    card_event(0, "add")
    draws("and back", 0)
    follows("and draws for the other", windows, "Virtual-3", 0, "gpu2")


def chosen():
    """The second video card draws (`render-device`), also for the monitors of the first."""
    card = next(p for p in glob.glob("/dev/dri/by-path/*-card") if os.path.realpath(p) == "/dev/dri/card1")
    start(TWO % "" + f'options {{ render-device "{card}"; }}\n')
    windows = [paint("A"), paint("B", "00ff00")]
    n.check("the monitors of both", monitors, THREE)
    n.check("it draws", open(SHARE + "/uwc.log").read().count("primary GPU /dev/dri/card1"), 1)
    # (The pointer is not in what is meant to be there. It goes to the first monitor, that of the card that draws.)
    mouse(-5000, 0)
    n.need("the pointer on the first", lambda: cursor()[0] < 640)
    follows("the first of the other", windows, "Virtual-1", 0, "gpu")
    follows("the second", windows, "Virtual-2", 1, "gpu")


def pointer_on(second):
    """The pointer goes to the first or the second monitor. (A window goes fullscreen on the one that has it.)"""
    mouse(3000 if second else -3000, 0)
    n.need(f"the pointer on the {'second' if second else 'first'}", lambda: (cursor()[0] >= 1024) == second)


def shared():
    """Pictures that go across in a buffer both cards use: made up with one card, as those of QEMU cannot share."""
    os.environ["UWC_DEBUG_ACROSS"] = "1"
    start(TWO % '; scale 1.5; transform "270"')
    windows = [paint("A"), paint("B", "00ff00")]
    # (The pointer is not in what is meant to be there: it goes to the other one.)
    pointer_on(second=True)
    follows("upright", windows, "Virtual-1", 0, "gpu")
    pointer_on(second=False)
    follows("turned", windows, "Virtual-2", 1, "gpu")
    n.check("in a buffer they share", open(SHARE + "/uwc.log").read().count("the cards share a buffer"), 2)


def mirrored():
    """One monitor shows what the other shows, and so does one on another card."""
    from PIL import Image, ImageChops, ImageStat
    same = 'monitor "Virtual-%d" { mirror "Virtual-%d" }\n'
    start('monitor "Virtual-1" { mode 1024 768 }\nmonitor "Virtual-2" { mode 1024 768; mirror "Virtual-1" }\n' + same % (3, 1))
    windows = [paint("A"), paint("B", "00ff00")]
    n.check("one monitor", monitors, {"Virtual-1": (1024, 768)})
    n.check("that two others show", lambda: sorted(state()["monitors"][0]["mirrors"]), ["Virtual-2", "Virtual-3"])
    mouse(-5000, -5000)

    def picture(card, head):
        outside("screendump", filename=f"{card}{head}.ppm", device=card, head=head)
        return Image.open(f"{SHARE}/{card}{head}.ppm").convert("RGB")

    def differs(a, b):
        return max(high for _, high in ImageChops.difference(a, b).getextrema())
    for x, y in [(10, 10), (300, 200), (500, 400)]:
        for i, w in enumerate(windows):
            n.cmd(f"move {w} {x + 90 * i} {y + 40 * i}")
        n.check(f"the same, windows at {x},{y}", lambda: differs(picture("gpu", 0), picture("gpu", 1)) <= 2)
        # The small one: about the same as the large one made smaller.
        small = lambda: ImageStat.Stat(ImageChops.difference(picture("gpu", 0).resize((640, 480), Image.BILINEAR), picture("gpu2", 0)))
        n.check("and smaller on the other card", lambda: max(small().mean) < 2)
    # Another shape: black at the sides.
    configure(f'monitor "Virtual-1" {{ mode 800 600; transform "90" }}\nmonitor "Virtual-2" {{ mode 1024 768; mirror "Virtual-1" }}\n')
    n.check("turned, and one is a monitor again", monitors, {"Virtual-1": (600, 800), "Virtual-3": (640, 480)})
    n.cmd("home")
    want = lambda: picture("gpu", 0).rotate(270, expand=True).resize((576, 768), Image.BILINEAR)
    n.check("upright on the other", lambda: max(ImageStat.Stat(ImageChops.difference(want(), picture("gpu", 1).crop((224, 0, 800, 768)))).mean) < 2)
    n.check("with black next to it", lambda: picture("gpu", 1).crop((0, 0, 220, 768)).getcolors(), [(220 * 768, (0, 0, 0))])
    n.cmd("dpms off Virtual-1")
    n.check("both go blank", lambda: open("/sys/class/drm/card0-Virtual-2/dpms").read().strip(), "Off")
    n.cmd("dpms on Virtual-1")
    n.check("and wake up", lambda: len(picture("gpu", 1).getcolors(1 << 20)) > 2)
    plug(1, False)
    n.check("without the one it mirrors it is a monitor", lambda: sorted(monitors()), ["Virtual-2", "Virtual-3"])
    plug(1, True)
    n.check("and mirrors again when that is back", lambda: sorted(monitors()), ["Virtual-1", "Virtual-3"])
    n.cmd("mirror Virtual-2 off")
    n.check("two monitors on the card", lambda: len(monitors()), 3)


def tearing():
    """Frames that do not wait for the monitor: QEMU's card cannot do that, so uwc is refused and goes on as usual."""
    os.environ["UWC_DEBUG_TEARING"] = "1"
    start(TWO % "" + 'rule { match title="A"; tearing "on"; }\n')
    A, B = paint("A"), paint("B", "00ff00")
    tears = lambda: [m["tearing"] for m in state()["monitors"]]
    n.check("not without a fullscreen window", tears, [False, False])
    n.cmd(f"fullscreen {A}")
    n.check("on the monitor of the window", tears, [True, False])
    # (The pointer is not in what is meant to be there: it goes to the other one.)
    pointer_on(second=True)
    n.cmd(f"focus {B}")
    follows("with a window over it", [B], "Virtual-1", 0, "gpu")
    for i in range(20):
        n.cmd("timing")
        n.cmd(f"move {B} {10 * i} 50")
        n.need("a frame", lambda: n.cmd("timing")["draw"]["count"])
    follows("and after moving it about", [B], "Virtual-1", 0, "gpu")
    n.check("uwc gives up after a while", lambda: open(SHARE + "/uwc.log").read().count("No tearing, the driver keeps refusing it"), 1)


def hdr():
    """A monitor in HDR mode: what it gets, for there is none here that takes it."""
    os.environ["UWC_DEBUG_HDR"] = "1"
    start(TWO % "")
    paint("A")
    draws("a window", 0)
    n.check("on", n.cmd("hdr Virtual-1 on").get("error"), None)
    mode = lambda i: state()["monitors"][i]["hdr"]
    n.check("the mode", lambda: mode(0) is not None and mode(1) is None)
    draws("its red is another number", 0, HDR_RED, by=2)
    draws("the other monitor is as it was", 1)
    paint("B", "00ff00")
    draws("what is new is drawn too", 0, HDR_GREEN, by=2)
    terminal(3)
    n.need("the other terminal", lambda: in_front() == "tty3")
    terminal(1)
    n.check("the mode is there after another terminal", lambda: mode(0) is not None)
    n.cmd("mode Virtual-1 800 600")
    n.check("and in another mode", lambda: monitors()["Virtual-1"], (800, 600))
    draws("which is drawn", 0, HDR_GREEN, (800, 600), by=2)
    n.cmd("hdr Virtual-1 off")
    draws("off", 0, GREEN, (800, 600))
    # A profile: sRGB's green on a monitor with the colors of Display P3 (0.1775, 0.9668 and 0.0724 of the light).
    with open(f"{SHARE}/p3.icc", "wb") as f:
        f.write(n.profile([(0.68, 0.32), (0.265, 0.69), (0.15, 0.06)], 2.2))
    configure(TWO % "" + f'monitor "Virtual-1" {{ icc "{SHARE}/p3.icc" }}\n')
    n.check("an ICC profile", lambda: state()["monitors"][0]["icc"], f"{SHARE}/p3.icc")
    draws("in the numbers of that", 0, [round(255 * v ** (1 / 2.2)) for v in (0.1775, 0.9668, 0.0724)], by=2)


def straight():
    return state()["monitors"][0]["direct"]


def program(title, colour, *more):
    """A window as large as the first monitor whose picture is on the video card; it writes down what it hears."""
    out = open(f"{SHARE}/{title}.out", "w")
    n.spawn([n.PAINT, "--gpu", *more, title, "1024", "768", colour], stdout=out)
    return n.win(title)["id"]


def direct():
    """The picture of a fullscreen program goes to the monitor itself, and uwc draws nothing."""
    start(TWO % "")
    hears = lambda: open(SHARE + "/A.out").read().split("\n")[-2]
    A = program("A", "ff0000")
    draws("a window with its picture on the video card", 0)
    n.check("uwc draws it", straight, False)
    n.check("the program hears of no monitor", hears, "direct: false")
    n.cmd(f"fullscreen {A}")
    # (This card has no place of its own for the pointer: uwc draws that.)
    pointer_on(second=True)
    n.check("fullscreen, it goes straight", straight)
    n.check("the program hears what the monitor takes", hears, "direct: true")
    draws("the picture is right", 0)
    B = paint("B", "00ff00")
    n.cmd(f"focus {B}")
    n.check("not with a window over it", straight, False)
    n.check("the program is told", hears, "direct: false")
    draws("the window over it", 0, GREEN)
    n.cmd(f"close {B}")
    n.check("and again", straight)
    n.cmd("set direct-scanout false")
    n.check("not when that is off", straight, False)
    draws("the picture is there", 0)


def direct_hdr():
    """The same on a monitor in HDR mode, which takes only its own numbers."""
    os.environ["UWC_DEBUG_HDR"] = "1"
    start(TWO % "")
    A = program("A", "ff0000")
    n.cmd(f"fullscreen {A}")
    # (The pointer is no HDR.)
    pointer_on(second=True)
    n.check("a fullscreen window goes straight", straight)
    n.check("HDR mode", n.cmd("hdr Virtual-1 on").get("error"), None)
    draws("its red is another number now", 0, HDR_RED, by=2)
    n.check("which uwc works out", straight, False)
    n.cmd(f"close {A}")
    pointer_on(second=False)
    B = program("B", "884020", "--colors", "pq")
    n.cmd(f"fullscreen {B}")
    pointer_on(second=True)
    n.check("a game in HDR goes straight", straight)
    draws("in its own numbers", 0, (0x88, 0x40, 0x20))
    pointer_on(second=False)
    n.check("not with the pointer on it", straight, False)
    draws("the same numbers, drawn", 0, (0x88, 0x40, 0x20))


def hdr_cards():
    """A monitor in HDR mode on another card than the one that draws, by way of main memory and in a shared buffer."""
    os.environ["UWC_DEBUG_HDR"] = "1"
    os.environ["UWC_DEBUG_ACROSS"] = "1"   # (the first card is its own other one)
    start(TWO % "")
    A = paint("A")
    small = (640, 480)
    n.cmd(f"move {A} 10 10"); n.cmd("home")
    n.check("the other card, as ever", lambda: shown(0, RED, "gpu2"), (small, True))
    for m in ["Virtual-1", "Virtual-3"]:
        n.check(f"HDR on {m}", n.cmd(f"hdr {m} on").get("error"), None)
    modes = lambda: [m["hdr"] is not None for m in state()["monitors"]]
    n.check("the modes", modes, [True, False, True])
    draws("in the numbers of HDR, in a buffer they share", 0, HDR_RED, by=2)
    n.check("by way of main memory", lambda: shown(0, HDR_RED, "gpu2", by=2), (small, True))
    B = paint("B", "00ff00")
    n.cmd(f"move {B} 10 230")
    draws("what is new too", 0, HDR_GREEN, by=2)
    n.check("on both", lambda: shown(0, HDR_GREEN, "gpu2", by=2), (small, True))
    text = open(SHARE + "/uwc.log").read()
    n.check("both ways", [text.count("the cards share a buffer") > 0, text.count("through main memory") > 0], [True, True])
    n.cmd("hdr Virtual-3 off")
    n.check("and off", lambda: shown(0, GREEN, "gpu2"), (small, True))


def input():
    """Mouse, keyboard, trackpad, touchscreen, pen, lights and the lid, through libinput."""
    start('monitor "Virtual-1" { mode 1024 768 }\nmonitor "Virtual-2" { off }\n'
          'input { touchpad { tap; natural-scroll }; device "*Magic Trackpad*" { accel-speed 0.5 } }\n'
          f'hooks {{ lid-close "echo closed > {RUN}/lid"; lid-open "echo open > {RUN}/lid" }}\n')
    view = lambda: state()["monitors"][0]["viewport"]
    tag = lambda: [t["active"] for t in state()["monitors"][0]["tags"]].index(True) + 1
    paint("A")
    at = cursor()
    mouse(50, 30)
    n.check("the mouse moves the pointer", lambda: cursor()[0] > at[0] and cursor()[1] > at[1])
    keys("meta_l", "2")
    n.check("a key bind", tag, 2)
    keys("meta_l", "1")
    n.check("and back", tag, 1)

    pad = Trackpad()
    at = cursor()
    pad.fingers(((0, 0), (-20, -10)))
    n.check("one finger moves the pointer", lambda: cursor()[0] < at[0] and cursor()[1] < at[1])
    before = view()
    pad.fingers(*[((x, 0), (x + 30, 0)) for x in [-40, -20, 0]])
    n.check("three fingers move the view", lambda: view()["x"] < before["x"])
    n.cmd("home")
    pad.fingers(((-5, 0), (-30, 0)), ((5, 0), (30, 0)))
    n.check("a pinch zooms", lambda: view()["zoom"] != 1)
    n.cmd("home"); n.cmd("zoom 1")
    pad.close()
    n.check("it is unplugged", lambda: "Trackpad" in json.dumps(n.cmd("inputs")), False)

    # 100 units a mm, 16:12 like the monitor: its middle is the middle of the screen.
    pen = Device("Test Pen", [BTN_PEN, BTN_TOUCH, BTN_STYLUS], {0: (0, 16000, 100), 1: (0, 12000, 100), 0x18: (0, 2047, 0)}, props=[0], ids=(3, 0x056A, 0x9999))
    pen.send((pen.KEY, BTN_PEN, 1), (pen.ABS, 0, 4000), (pen.ABS, 1, 4000))
    for i in range(-8, 1):   # libinput smooths it out over a few
        pen.send((pen.ABS, 0, 8000 + i), (pen.ABS, 1, 6000 + i))
    n.check("a pen points", lambda: [round(v / 8) for v in cursor()], [64, 48])
    pen.send((pen.KEY, BTN_PEN, 0))

    screen = Device("Test Touchscreen", [BTN_TOUCH], {0: (0, 4095, 13), 1: (0, 4095, 17), SLOT: (0, 9, 0), TRACK: (0, 65535, 0), MT_X: (0, 4095, 13), MT_Y: (0, 4095, 17)}, props=[1])
    before = view()
    screen.send((pen.ABS, SLOT, 0), (pen.ABS, TRACK, 1), (pen.ABS, MT_X, 300), (pen.ABS, MT_Y, 300), (pen.KEY, BTN_TOUCH, 1))
    for i in range(10):
        screen.send((pen.ABS, MT_X, 400 + 100 * i), (pen.ABS, MT_Y, 300 + 50 * i))
    screen.send((pen.ABS, TRACK, -1), (pen.KEY, BTN_TOUCH, 0))
    n.check("a finger drags the canvas", lambda: view()["x"] < before["x"] - 100 and view()["y"] < before["y"] - 20)

    CAPS, META, THREE, CAPS_LIGHT, LID = 58, 125, 4, 1, 0
    board = Device("Second Keyboard", [CAPS, META, THREE, 30], lights=[0, CAPS_LIGHT])
    board.tap(CAPS)
    n.check("Caps Lock on a second keyboard", lambda: state()["keyboard_layout"]["caps_lock"])
    n.check("and its light", lambda: board.light(CAPS_LIGHT), 1)
    board.tap(CAPS)
    board.tap(META, THREE)
    n.check("a key bind on it", tag, 3)
    lid = Device("Lid Switch", switches=[LID])
    said = lambda: open(RUN + "/lid").read().strip() if os.path.exists(RUN + "/lid") else None
    lid.send((lid.SW, LID, 1))
    n.check("the lid closes", said, "closed")
    lid.send((lid.SW, LID, 0))
    n.check("and opens", said, "open")


SECTIONS = {f.__name__: f for f in [outputs, captures, refused, sharing, terminals, card, cards, swapped, chosen, shared, mirrored, tearing, hdr, direct, direct_hdr, hdr_cards, input]}


def inside(section):
    global n
    sys.path.insert(0, ROOT + "/tests")
    import nested
    n = nested
    n.TIMEOUT = 30
    SECTIONS[section]()
    n.check("uwc runs, or was told to stop", n.uwc_proc.poll() in [None, 0])
    bad = [l.strip() for l in open(SHARE + "/uwc.log") if re.search("panicked|Xwayland (disconnected|terminated)", l)]
    n.check("nothing bad in its log", bad[:3], [])
    sys.exit(1 if n.failed else 0)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    if sys.argv[1:2] == ["--inside"]:
        inside(sys.argv[2])
    else:
        main(sys.argv[1:])
