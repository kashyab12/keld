#!/usr/bin/env python3
"""Run N copies of one iOS app under Sable in this (Linux) machine and measure
what each costs: launch time to the first frame, idle CPU, CPU per presented
frame while the app animates, and memory (RSS, PSS, USS from smaps_rollup).

Runs inside the Linux host or container that runs Sable (scripts/density.sh
starts it in linux/arm64 Docker with the runtime mounted read-only):

  density-bench.py --sable /target/release/sable --root /sim/root \
      --device-type /sim/devicetype --agent /agent/libSableAgent.dylib \
      --app /apps/SandboxDemo.app/SandboxDemo -n 4 [--tap 251,449] [--taps 10]

Each instance gets its own frame ring (--frame-ring/--frame-notify, 2 slots)
and input FIFO. Launch time is from spawning `sable sim` to the first frame
notification. CPU comes from /proc/PID/stat (utime+stime), memory from
/proc/PID/smaps_rollup. Prints one JSON object.

With --zygote DIR every instance is forked from a template parked at the
app's main (darwin/zygote.rs); memory and CPU are the forked child's, and
the template's own memory is reported once (zygote_templates). --prewarm
starts the template first, so the measured launches are warm.
"""
import argparse
import json
import os
import statistics
import subprocess
import sys
import threading
import time

TICK = os.sysconf("SC_CLK_TCK")


def cpu_seconds(pid):
    with open(f"/proc/{pid}/stat") as f:
        fields = f.read().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / TICK  # utime, stime


def smaps(pid):
    out = {}
    with open(f"/proc/{pid}/smaps_rollup") as f:
        for line in f:
            parts = line.split()
            if len(parts) >= 3 and parts[2] == "kB":
                out[parts[0].rstrip(":")] = int(parts[1])
    return {
        "rss_kb": out.get("Rss", 0),
        "pss_kb": out.get("Pss", 0),
        "uss_kb": out.get("Private_Clean", 0) + out.get("Private_Dirty", 0),
        "shared_kb": out.get("Shared_Clean", 0) + out.get("Shared_Dirty", 0),
        "private_dirty_kb": out.get("Private_Dirty", 0),
        "anonymous_kb": out.get("Anonymous", 0),
        # pages swapped out under memory pressure are still the app's
        "swap_kb": out.get("Swap", 0),
        "swap_pss_kb": out.get("SwapPss", 0),
    }


def zygote_templates(d):
    """pids of the `sable sim --zygote-serve DIR/...` templates (not their children)."""
    out = []
    for p in os.listdir("/proc"):
        if not p.isdigit():
            continue
        try:
            argv = open(f"/proc/{p}/cmdline", "rb").read().split(b"\0")
            stat = open(f"/proc/{p}/stat").read().rsplit(")", 1)[1].split()
        except OSError:
            continue
        if b"--zygote-serve" in argv:
            sock = argv[argv.index(b"--zygote-serve") + 1].decode()
            ppid = int(stat[1])
            parent_is_template = False
            try:
                pargv = open(f"/proc/{ppid}/cmdline", "rb").read().split(b"\0")
                parent_is_template = b"--zygote-serve" in pargv
            except OSError:
                pass
            if sock.startswith(d.rstrip("/") + "/") and not parent_is_template:
                out.append(int(p))
    return out


def meminfo_available_kb():
    with open("/proc/meminfo") as f:
        for line in f:
            if line.startswith("MemAvailable:"):
                return int(line.split()[1])
    return 0


class Instance:
    def __init__(self, i, a, work):
        self.i = i
        self.dir = os.path.join(work, f"app{i}")
        os.makedirs(self.dir, exist_ok=True)
        self.notify = os.path.join(self.dir, "notify")
        self.input = os.path.join(self.dir, "input")
        self.ring = os.path.join(self.dir, "ring")
        for p in (self.notify, self.input):
            if os.path.exists(p):
                os.unlink(p)
            os.mkfifo(p)
        self.frames = 0
        self.first_frame = None
        self.frame_times = []
        self.tap_times = []
        self.lock = threading.Lock()
        env = dict(os.environ)
        env["SABLE_EXIT_AFTER"] = str(a.exit_after)
        self.pidfile = os.path.join(self.dir, "pid")
        if os.path.exists(self.pidfile):
            os.unlink(self.pidfile)
        cmd = [a.sable, "sim"]
        if a.zygote:
            # through a fork server: the app runs in a child of the template,
            # `sable sim` here is its proxy (darwin/zygote.rs)
            cmd += ["--zygote", a.zygote]
            env["SABLE_ZYGOTE_PIDFILE"] = self.pidfile
        cmd += ["--root", a.root]
        if a.device_type:
            cmd += ["--device-type", a.device_type]
        cmd += ["--agent", a.agent, "--frame-ring", self.ring, "--frame-notify", self.notify,
                "--frame-slots", "2", "--input", self.input, a.app]
        self.log = open(os.path.join(self.dir, "log.txt"), "w")
        self.start = time.monotonic()
        self.proc = subprocess.Popen(cmd, env=env, stdout=self.log, stderr=subprocess.STDOUT)
        threading.Thread(target=self._read_frames, daemon=True).start()
        # keep the input FIFO open for writing so the agent never sees EOF
        self.input_fd = None
        threading.Thread(target=self._open_input, daemon=True).start()

    def pid(self):
        """The process running the app (with --zygote, the forked child)."""
        try:
            return int(open(self.pidfile).read())
        except (OSError, ValueError):
            return self.proc.pid

    def _open_input(self):
        self.input_fd = os.open(self.input, os.O_WRONLY)

    def _read_frames(self):
        with open(self.notify) as f:
            for _line in f:
                with self.lock:
                    self.frames += 1
                    self.frame_times.append(time.monotonic())
                    if self.first_frame is None:
                        self.first_frame = time.monotonic() - self.start

    def tap(self, x, y):
        if self.input_fd is None:
            return
        for phase in ("began", "ended"):
            if phase == "began":
                self.tap_times.append(time.monotonic())
            os.write(self.input_fd, (json.dumps({"type": "touch", "phase": phase, "x": x, "y": y}) + "\n").encode())
            time.sleep(0.05)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--sable", required=True)
    ap.add_argument("--root", required=True)
    ap.add_argument("--device-type")
    ap.add_argument("--agent", required=True)
    ap.add_argument("--app", required=True)
    ap.add_argument("-n", type=int, default=1)
    ap.add_argument("--tap", default="251,449", help="x,y in points for the animation burst")
    ap.add_argument("--taps", type=int, default=10)
    ap.add_argument("--launch-timeout", type=float, default=240)
    ap.add_argument("--idle", type=float, default=20, help="seconds of idle measurement")
    ap.add_argument("--settle", type=float, default=30, help="seconds after the last first frame before measuring idle")
    ap.add_argument("--work", default="/tmp/sable-density")
    ap.add_argument("--zygote", help="launch through fork-server templates in this directory")
    ap.add_argument("--prewarm", action="store_true",
                    help="with --zygote: start the template (one launch) before measuring, so launches are warm")
    ap.add_argument("--keep-template", action="store_true", help="leave the zygote templates running")
    a = ap.parse_args()
    a.exit_after = int(a.launch_timeout + a.settle + a.idle + a.taps * 2 + 60)
    tx, ty = (float(v) for v in a.tap.split(","))

    if a.zygote and a.prewarm:
        w = Instance(a.n, a, a.work)
        while w.first_frame is None and w.proc.poll() is None:
            time.sleep(0.05)
        w.proc.kill()
        w.proc.wait()
        time.sleep(1)

    avail_before = meminfo_available_kb()
    t0 = time.monotonic()
    apps = [Instance(i, a, a.work) for i in range(a.n)]
    while time.monotonic() - t0 < a.launch_timeout:
        if all(x.first_frame is not None or x.proc.poll() is not None for x in apps):
            break
        time.sleep(0.2)
    launched = [x for x in apps if x.first_frame is not None]
    all_up = time.monotonic() - t0
    time.sleep(a.settle)  # post-launch work (caches, fonts, SwiftUI warm-up) settles

    # idle: nothing on screen changes
    c0 = {x.i: cpu_seconds(x.pid()) for x in launched}
    time.sleep(a.idle)
    c1 = {x.i: cpu_seconds(x.pid()) for x in launched}
    mem_idle = {x.i: smaps(x.pid()) for x in launched}
    avail_idle = meminfo_available_kb()

    # animation burst: taps make the app redraw (button highlight, counter)
    f0 = {x.i: x.frames for x in launched}
    for _ in range(a.taps):
        for x in launched:
            x.tap(tx, ty)
        time.sleep(1.0)
    time.sleep(2)
    c2 = {x.i: cpu_seconds(x.pid()) for x in launched}
    f1 = {x.i: x.frames for x in launched}

    def latencies(x):
        out = []
        for t in x.tap_times:
            after = [f for f in x.frame_times if f > t]
            if after:
                out.append(1000 * (after[0] - t))
        return out

    def pct(v, q):
        v = sorted(v)
        return round(v[min(len(v) - 1, int(q * len(v)))], 1) if v else None

    all_lat = []
    per = []
    for x in launched:
        lat = latencies(x)
        all_lat += lat
        frames = f1[x.i] - f0[x.i]
        burst_cpu = c2[x.i] - c1[x.i]
        per.append({
            "instance": x.i,
            "launch_s": round(x.first_frame, 2),
            "idle_cpu_pct": round(100 * (c1[x.i] - c0[x.i]) / a.idle, 2),
            "burst_frames": frames,
            "burst_cpu_s": round(burst_cpu, 3),
            "cpu_ms_per_frame": round(1000 * burst_cpu / frames, 1) if frames else None,
            "tap_to_frame_ms_p50": pct(lat, 0.5),
            "tap_to_frame_ms_max": pct(lat, 1.0),
            **mem_idle[x.i],
        })
    templates = zygote_templates(a.zygote) if a.zygote else []
    tmem = [smaps(t) for t in templates]
    for x in apps:
        x.proc.kill()
    if templates and not a.keep_template:
        for t in templates:
            os.kill(t, 9)

    def med(k):
        v = [p[k] for p in per if p.get(k) is not None]
        return round(statistics.median(v), 2) if v else None

    print(json.dumps({
        "n": a.n,
        "launched": len(launched),
        "all_first_frames_s": round(all_up, 2),
        "median": {k: med(k) for k in ("launch_s", "idle_cpu_pct", "cpu_ms_per_frame", "rss_kb", "pss_kb", "uss_kb", "shared_kb", "swap_kb", "swap_pss_kb")},
        "tap_to_frame_ms": {"n": len(all_lat), "p50": pct(all_lat, 0.5), "p99": pct(all_lat, 0.99), "max": pct(all_lat, 1.0)},
        "total_pss_mb": round(sum(p["pss_kb"] for p in per) / 1024, 1),
        "zygote_templates": [{"pid": t, **m} for t, m in zip(templates, tmem)],
        "total_pss_with_templates_mb": round((sum(p["pss_kb"] for p in per) + sum(m["pss_kb"] for m in tmem)) / 1024, 1),
        "mem_available_drop_mb": round((avail_before - avail_idle) / 1024, 1),
        "instances": per,
    }, indent=1))


if __name__ == "__main__":
    main()
