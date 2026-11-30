#!/usr/bin/env python3
"""Launch-to-first-frame of one iOS app under Sable, repeated, in three modes:

  normal  `sable sim` (the runtime's files are in the page cache after the
          first run, nothing else is kept)
  (--drop-caches: the page cache is dropped before each normal and cold launch)
  cold    `sable sim --zygote DIR` with no template: the template is built
          (dyld_sim and every initializer, to the app's main), then forked
  warm    `sable sim --zygote DIR` with the template already parked at main

Runs where Sable runs (scripts/density.sh shows the Docker setup):

  launch-bench.py --sable /target/release/sable --root /sim/root \\
      --device-type /sim/devicetype --agent /sim/agent/libSableAgent.dylib \\
      --app /sim/apps/SandboxDemo.app/SandboxDemo [--runs 5] [--modes normal,cold,warm]

Time is from spawning `sable sim` to the first frame notification on the
frame ring's FIFO. With SABLE_TIMING the app's CPU time to its first frame
is read from the log (`first frame (cpu N ms)`). Prints one JSON object.
"""
import argparse
import json
import os
import re
import shutil
import signal
import statistics
import subprocess
import threading
import time


def zygote_templates(d):
    out = []
    for p in os.listdir("/proc"):
        if not p.isdigit():
            continue
        try:
            argv = open(f"/proc/{p}/cmdline", "rb").read().split(b"\0")
        except OSError:
            continue
        if b"--zygote-serve" in argv and argv[argv.index(b"--zygote-serve") + 1].decode().startswith(d.rstrip("/") + "/"):
            out.append(int(p))
    return out


def stop_templates(d):
    for p in zygote_templates(d):
        try:
            os.kill(p, signal.SIGKILL)
        except OSError:
            pass
    shutil.rmtree(d, ignore_errors=True)


def drop_caches():
    subprocess.run(["sh", "-c", "sync; echo 3 | sudo tee /proc/sys/vm/drop_caches >/dev/null"], check=True)


def launch(a, mode, i):
    d = os.path.join(a.work, f"{mode}{i}")
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d)
    notify, inp = os.path.join(d, "notify"), os.path.join(d, "input")
    os.mkfifo(notify)
    os.mkfifo(inp)
    env = dict(os.environ, SABLE_EXIT_AFTER="120", SABLE_TIMING="1")
    cmd = [a.sable, "sim"]
    if mode != "normal":
        cmd += ["--zygote", a.zygote]
    cmd += ["--root", a.root]
    if a.device_type:
        cmd += ["--device-type", a.device_type]
    cmd += ["--agent", a.agent, "--frame-ring", os.path.join(d, "ring"), "--frame-notify", notify,
            "--frame-slots", "2", "--input", inp, a.app]
    log = open(os.path.join(d, "log.txt"), "w")
    first = {}

    def frames():
        with open(notify) as f:
            for _ in f:
                first.setdefault("t", time.monotonic())
                return

    t0 = time.monotonic()
    p = subprocess.Popen(cmd, env=env, stdout=log, stderr=subprocess.STDOUT)
    th = threading.Thread(target=frames, daemon=True)
    th.start()
    infd = os.open(inp, os.O_RDWR)
    th.join(a.timeout)
    p.kill()
    p.wait()
    os.close(infd)
    log.close()
    text = open(os.path.join(d, "log.txt"), errors="replace").read()
    cpu = re.findall(r"first frame \(cpu ([0-9.]+) ms\)", text)
    return {
        "s": round(first["t"] - t0, 3) if "t" in first else None,
        "cpu_ms": float(cpu[-1]) if cpu else None,
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--sable", required=True)
    ap.add_argument("--root", required=True)
    ap.add_argument("--device-type")
    ap.add_argument("--agent", required=True)
    ap.add_argument("--app", required=True)
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--modes", default="normal,cold,warm")
    ap.add_argument("--timeout", type=float, default=120)
    ap.add_argument("--work", default="/tmp/sable-launch")
    ap.add_argument("--zygote", default="/tmp/sable-launch-zygote")
    ap.add_argument("--drop-caches", action="store_true",
                    help="before each normal and cold launch, drop the page cache (sudo), so the runtime is read from disk")
    a = ap.parse_args()
    out = {"app": os.path.basename(a.app), "runs": a.runs, "modes": {}}
    for mode in a.modes.split(","):
        stop_templates(a.zygote)
        if mode == "warm":
            launch(a, "cold", "-prewarm")  # builds the template
        rs = []
        for i in range(a.runs):
            if mode == "cold":
                stop_templates(a.zygote)
            if a.drop_caches and mode in ("normal", "cold"):
                drop_caches()
            rs.append(launch(a, mode, i))
        ok = [r["s"] for r in rs if r["s"] is not None]
        cpu = [r["cpu_ms"] for r in rs if r["cpu_ms"] is not None]
        out["modes"][mode] = {
            "launched": len(ok),
            "median_s": round(statistics.median(ok), 3) if ok else None,
            "min_s": min(ok, default=None),
            "max_s": max(ok, default=None),
            "median_cpu_ms": round(statistics.median(cpu), 1) if cpu else None,
            "runs": rs,
        }
    stop_templates(a.zygote)
    print(json.dumps(out, indent=1))


if __name__ == "__main__":
    main()
