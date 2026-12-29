#!/usr/bin/env python3
"""How long uwc's own work takes with many windows, nested in Xvfb (nested.py's helpers).

    cargo build --release && cargo build --examples
    python3 tests/speed.py                 # 10, 50 and 200 windows
    python3 tests/speed.py 200             # only so many
    python3 tests/speed.py --uwc FILE      # another binary, to compare with

It prints milliseconds per frame, the mean:
    scene   putting together what is on the monitor
    draw    drawing it. There is no video card here, so this is the processor drawing the pixels: compare only
    turn    what every turn of the event loop ends with: scales, lists for other programs, IPC (per frame)
    uwc     all the time uwc used, those three and the rest (requests of clients)
This is no test: nothing fails when it is slow. On a real machine, `uwc msg timing` tells the first three.
"""
import os, socket, sys, time

import nested as n

N = [10, 50, 200]
SECONDS = 2
LOOKS = """border-width 2
 corner-radius 12
 shadow-size 24
 window-open-pos "0,0"
 animations false
"""
# Rules as people have them: some for a program, some for how a window is right now.
RULES = "".join(f'rule {{ match app-id="program-{i}*"; opacity 0.9; }}\n' for i in range(12)) + \
    'rule { match title="*Picture*"; border-width 0; }\nrule { match focused=true; border-width 3; }\n'


def used():
    """Seconds of processor time uwc has had."""
    with open(f"/proc/{n.uwc_proc.pid}/stat") as f:
        fields = f.read().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


def ok(command):
    """(An option or command that is not there would measure something else.)"""
    if n.cmd(command).get("event") == "error":
        sys.exit(f"{command}: {n.cmd(command)}")


def idle():
    """What uwc does when nothing happens: milliseconds of processor time in a second."""
    time.sleep(0.5)
    before = used()
    time.sleep(SECONDS)
    print(f"doing nothing: {(used() - before) / SECONDS * 1000:.1f} ms per second", flush=True)


def measure(what, act):
    n.cmd("timing")
    before, end, i = used(), time.monotonic() + SECONDS, 0
    while time.monotonic() < end:
        act(i)
        i += 1
        time.sleep(0.004)
    t, cpu = n.cmd("timing"), used() - before
    frames = max(t["scene"]["count"], 1)
    turn = t["turn"]["mean_us"] * t["turn"]["count"] / frames
    ms = [t["scene"]["mean_us"], t["draw"]["mean_us"], turn, cpu * 1e6 / frames]
    print(f"{what:34}" + "".join(f"{us / 1000:9.3f}" for us in ms) + f"{frames:9}", flush=True)


def windows(count):
    """So many windows in a grid, a third as wide and high as the screen."""
    n.start(LOOKS + "}\n" + RULES + "options {")
    for i in range(count):
        n.spawn([n.PAINT, f"w{i}", "400", "240", f"{(i * 5003) % 0xffffff:06x}"])
    n.need("the windows", lambda: len(n.cmd("state")["windows"]) == count, 60)
    for i, w in enumerate(n.cmd("state")["windows"]):
        ok(f"move {w['id']} {i % 15 * 430} {i // 15 * 270}")
    print(f"\n{count} windows{'':24}   scene     draw     turn      uwc   frames")
    back_and_forth = lambda i: n.cmd(f"pan {7 if i // 50 % 2 else -7} 0")
    ok("home")
    idle()
    measure("moving the view", back_and_forth)
    listener = socket.socket(socket.AF_UNIX)
    listener.connect(n.ipc.getpeername())
    listener.sendall(b"subscribe\n")
    n.threading.Thread(target=lambda: [None for _ in iter(lambda: listener.recv(1 << 20), b"")], daemon=True).start()
    measure("  with a bar that listens", back_and_forth)
    listener.shutdown(socket.SHUT_RDWR)
    ok("set blur-radius 20")
    ok("set opacity 0.9")
    measure("  with blur", back_and_forth)
    ok("set blur-radius 0")
    ok("overview")
    measure("all in view, moving", back_and_forth)
    measure("all in view, zooming", lambda i: n.cmd(f"zoom {1.01 if i // 25 % 2 else 0.99}"))


if __name__ == "__main__":
    args = sys.argv[1:]
    if args[:1] == ["--one"]:
        n.UWC = args[1]
        windows(int(args[2]))
        sys.exit()
    n.UWC = "./target/release/uwc"
    if args[:1] == ["--uwc"]:
        n.UWC, args = args[1], args[2:]
    for count in [int(a) for a in args] or N:   # one after the other: they would slow each other down
        n.subprocess.run([sys.executable, __file__, "--one", n.UWC, str(count)], check=True)
