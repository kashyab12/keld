#!/usr/bin/env python3
"""Run one simulator app under `sable sim` with the agent, tap once, keep frames.

Runs inside linux/arm64 (scripts/version-matrix.sh starts it in Docker):

  sim-app-run.py --sable BIN --root ROOT --device-type DIR --agent DYLIB \
      --app APP/EXE --out DIR [--tap X Y] [--timeout S]

Writes OUT/before.png (the settled first screen), OUT/after.png (settled
after the tap), OUT/log.txt and OUT/result.json: first-frame time, frames
before and after the tap, exit status. SIMCTL_CHILD_* in the environment
pass through to the guest, as with `simctl spawn`.
"""
import argparse
import json
import os
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import importlib.util  # noqa: E402

spec = importlib.util.spec_from_file_location("frame_tool", os.path.join(HERE, "frame-tool.py"))
frame_tool = importlib.util.module_from_spec(spec)
spec.loader.exec_module(frame_tool)


def frames(d):
    return sorted(f for f in os.listdir(d) if f.endswith(".bgra"))


def settle(d, proc, deadline, quiet=2.0):
    """Wait until no new frame has appeared for `quiet` seconds."""
    seen, last = len(frames(d)), time.time()
    while time.time() < deadline and proc.poll() is None:
        time.sleep(0.1)
        n = len(frames(d))
        if n != seen:
            seen, last = n, time.time()
        elif n and time.time() - last >= quiet:
            break
    return seen


def to_png(d, name, out):
    stem = name[:-5]
    w, h = map(int, open(os.path.join(d, stem + ".txt")).read().split()[:2])
    frame_tool.write_png(out, w, h, frame_tool.bgra_to_rgba(open(os.path.join(d, name), "rb").read()))


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--sable", required=True)
    p.add_argument("--root", required=True)
    p.add_argument("--device-type")
    p.add_argument("--agent", required=True)
    p.add_argument("--app", required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--tap", nargs=2, type=float)
    p.add_argument("--timeout", type=float, default=90)
    a = p.parse_args()
    os.makedirs(a.out, exist_ok=True)
    fdir = os.path.join(a.out, "frames")
    os.makedirs(fdir, exist_ok=True)
    for f in os.listdir(fdir):
        os.unlink(os.path.join(fdir, f))
    for f in ("before.png", "after.png", "result.json"):
        if os.path.exists(os.path.join(a.out, f)):
            os.unlink(os.path.join(a.out, f))
    fifo = os.path.join(a.out, "input")
    if os.path.exists(fifo):
        os.unlink(fifo)
    os.mkfifo(fifo)
    cmd = [a.sable, "sim", "--root", a.root]
    if a.device_type:
        cmd += ["--device-type", a.device_type]
    cmd += ["--agent", a.agent, "--frames", fdir, "--input", fifo, a.app]
    log = open(os.path.join(a.out, "log.txt"), "w")
    t0 = time.time()
    proc = subprocess.Popen(cmd, stdout=log, stderr=subprocess.STDOUT)
    # open the FIFO without blocking on a guest that never opens it
    wfd = None
    deadline = t0 + a.timeout
    first = None
    while time.time() < deadline and proc.poll() is None:
        if wfd is None:
            try:
                wfd = os.open(fifo, os.O_WRONLY | os.O_NONBLOCK)
            except OSError:
                pass
        if frames(fdir):
            first = time.time() - t0
            break
        time.sleep(0.05)
    r = {"cmd": cmd, "first_frame_s": first}
    if first is not None:
        r["frames_before_tap"] = settle(fdir, proc, deadline)
        until = time.time() + 5
        while wfd is None and time.time() < until:
            try:
                wfd = os.open(fifo, os.O_WRONLY | os.O_NONBLOCK)
            except OSError:
                time.sleep(0.1)
        before = frames(fdir)[-1]
        to_png(fdir, before, os.path.join(a.out, "before.png"))
        if a.tap and wfd is not None and proc.poll() is None:
            x, y = a.tap
            for phase in ("began", "ended"):
                os.write(wfd, (json.dumps({"type": "touch", "phase": phase, "x": x, "y": y}) + "\n").encode())
                time.sleep(0.1)
            r["frames_after_tap"] = settle(fdir, proc, time.time() + 20) - r["frames_before_tap"]
            to_png(fdir, frames(fdir)[-1], os.path.join(a.out, "after.png"))
    if wfd is not None and proc.poll() is None:
        try:
            os.write(wfd, b'{"type":"quit"}\n')
        except OSError:
            pass
    try:
        proc.wait(5)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()
    r["exit"] = proc.returncode
    r["running_until_quit"] = first is not None and proc.returncode in (0, -9, 137)
    json.dump(r, open(os.path.join(a.out, "result.json"), "w"), indent=1)
    print(json.dumps(r))


if __name__ == "__main__":
    main()
