#!/usr/bin/env python3
"""Real-runtime launches end to end through sabled and MCP, with and without
the fork server (SABLE_ZYGOTE=0), on the machine that runs Sable:

  zygote-e2e.py --sable /lab/target/release/sable --root /lab/apple/runtime/RuntimeRoot \\
      --agent /lab/apple/agent/libSableAgent.dylib \\
      --device-type "/lab/apple/devicetypes/iPhone 18 Pro.simdevicetype" \\
      --apps /lab/apple/apps [--host-libs DIR] [--launches 7] [--phones 1,8,16]

For each mode it starts its own daemon (own SABLE_HOME), imports the runtime
(timed: import indexes the shared cache for the rewrite), and for UIKitTemplate and SandboxDemo:
  - `sable run APP` once (create, boot, install, launch: the CLI path),
  - on a fresh phone: install_app, then launch_app over MCP N times (each
    launch replaces the last; the first follows install's template prewarm),
    timing each MCP call (it returns after the first frame, with a screenshot),
  - density: P phones launching SandboxDemo over MCP at once; PSS/USS of each
    app process (list_phones' pid: the forked app, not its proxy) and of the
    parked templates.
Prints one JSON object.
"""
import argparse
import json
import os
import shutil
import statistics
import subprocess
import tempfile
import threading
import time
import urllib.request


def smaps(pid):
    out = {}
    try:
        for line in open(f"/proc/{pid}/smaps_rollup"):
            p = line.split()
            if len(p) >= 3 and p[2] == "kB":
                out[p[0].rstrip(":")] = int(p[1])
    except OSError:
        return None
    return {"pss_mb": round(out.get("Pss", 0) / 1024, 1),
            "uss_mb": round((out.get("Private_Clean", 0) + out.get("Private_Dirty", 0)) / 1024, 1),
            "dirty_mb": round(out.get("Private_Dirty", 0) / 1024, 1)}


class Daemon:
    def __init__(self, a, zygote):
        self.a = a
        self.home = tempfile.mkdtemp(prefix=f"sz{'1' if zygote else '0'}-", dir="/tmp")
        env = dict(os.environ, SABLE_HOME=self.home, SABLE_QUIET="1", SABLE_ZYGOTE="1" if zygote else "0")
        self.env = env
        self.proc = subprocess.Popen([a.sable, "daemon", "--listen", "127.0.0.1:0"], env=env,
                                     stdout=subprocess.DEVNULL, stderr=open(os.path.join(self.home, "daemon.err"), "w"))
        t0 = time.time()
        self.addr = None
        while not self.addr:
            try:
                self.addr = json.load(open(os.path.join(self.home, "sabled.json")))["addr"]
            except (OSError, ValueError, KeyError):
                if time.time() - t0 > 30:
                    raise SystemExit("daemon did not start")
                time.sleep(0.05)
        self.token = open(os.path.join(self.home, "token")).read().strip() if os.path.exists(os.path.join(self.home, "token")) else None

    def http(self, method, path, body=None, timeout=300):
        req = urllib.request.Request(f"http://{self.addr}{path}", method=method,
                                     data=json.dumps(body).encode() if body is not None else None,
                                     headers={"Content-Type": "application/json",
                                              **({"Authorization": f"Bearer {self.token}"} if self.token else {})})
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return json.loads(r.read() or b"null")

    def mcp(self, tool, args):
        r = self.http("POST", "/mcp", {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                                        "params": {"name": tool, "arguments": args}})
        if "error" in r or (r.get("result") or {}).get("isError"):
            raise RuntimeError(f"{tool}: {json.dumps(r)[:600]}")
        return r["result"]

    def stop(self):
        try:
            self.http("POST", "/v1/shutdown", timeout=10)
        except Exception:
            pass
        time.sleep(0.5)
        self.proc.kill()
        self.proc.wait()
        # templates outlive the daemon: stop this home's
        for p in os.listdir("/proc"):
            if p.isdigit():
                try:
                    argv = open(f"/proc/{p}/cmdline", "rb").read()
                except OSError:
                    continue
                if b"--zygote-serve" in argv and self.home.encode() in argv:
                    os.kill(int(p), 9)
        if self.a.daemon_log:
            print(open(os.path.join(self.home, "daemon.err")).read(), flush=True)
        shutil.rmtree(self.home, ignore_errors=True)


def templates(home):
    out = []
    for p in os.listdir("/proc"):
        if not p.isdigit():
            continue
        try:
            argv = open(f"/proc/{p}/cmdline", "rb").read().split(b"\0")
            ppid = int(open(f"/proc/{p}/stat").read().rsplit(")", 1)[1].split()[1])
            pargv = open(f"/proc/{ppid}/cmdline", "rb").read()
        except (OSError, ValueError):
            continue
        if b"--zygote-serve" in argv and b"--zygote-serve" not in pargv and any(home.encode() in x for x in argv):
            out.append(int(p))
    return out


def run_mode(a, zygote):
    d = Daemon(a, zygote)
    res = {"zygote": zygote}
    try:
        body = {"path": a.root, "reference": True, "agent": a.agent, "device_type": a.device_type,
                "accept_apple_license": True}
        if a.host_libs:
            body["host_libs"] = a.host_libs
        t = time.monotonic()
        rt = d.http("POST", "/v1/runtimes/import", body)
        res["import_s"] = round(time.monotonic() - t, 3)
        res["patch_index"] = rt.get("patch_index")
        rid = rt["id"]
        for app in ("UIKitTemplate", "SandboxDemo"):
            path = os.path.join(a.apps, app + ".app")
            r = {}
            # the CLI path: sable run APP on a real-runtime phone (install, launch)
            cli_dev = d.http("POST", "/v1/devices", {"name": f"{app}-cli", "runtime": rid})["id"]
            t = time.monotonic()
            cp = subprocess.run([a.sable, "run", path, "--device", cli_dev, "--json"], env=dict(d.env, SABLE_ADDR=d.addr),
                                capture_output=True, text=True)
            if cp.returncode:
                r["sable_run_error"] = (cp.stdout + cp.stderr)[-400:]
            r["sable_run_s"] = round(time.monotonic() - t, 3)
            r["sable_run_ok"] = cp.returncode == 0
            # MCP: install on a fresh phone, then launch_app N times
            dev = d.http("POST", "/v1/devices", {"name": f"{app}-mcp", "runtime": rid})["id"]
            t = time.monotonic()
            inst = d.mcp("install_app", {"phone": dev, "path": path})
            r["install_s"] = round(time.monotonic() - t, 3)
            bundle = json.loads(inst["content"][0]["text"])["bundle_id"]
            if zygote:
                time.sleep(a.prewarm_wait)  # install's prewarm builds the template in the background
            times = []
            for _ in range(a.launches):
                t = time.monotonic()
                d.mcp("launch_app", {"phone": dev, "bundle_id": bundle})
                times.append(round(time.monotonic() - t, 3))
            r["launch_app_s"] = times
            r["first_launch_s"] = times[0]
            r["launch_app_median_s"] = statistics.median(times[1:] or times)
            zdir = os.path.join(d.home, "zygote")
            r["template_sockets"] = sorted(f for f in os.listdir(zdir) if f.endswith(".sock")) if os.path.isdir(zdir) else []
            res[app] = r
        # density through MCP: P phones, SandboxDemo on each, launched at once
        res["density"] = []
        path = os.path.join(a.apps, "SandboxDemo.app")
        for n in [int(x) for x in a.phones.split(",")]:
            devs = [d.http("POST", "/v1/devices", {"name": f"d{n}-{i}", "runtime": rid})["id"] for i in range(n)]
            for dev in devs:
                d.mcp("install_app", {"phone": dev, "path": path})
            if zygote:
                time.sleep(a.prewarm_wait)
            lat = {}

            def go(dev):
                t = time.monotonic()
                try:
                    d.mcp("launch_app", {"phone": dev, "bundle_id": "dev.sandbox.demo"})
                    lat[dev] = time.monotonic() - t
                except Exception as e:
                    lat[dev] = None
                    print(f"launch {dev}: {e}", flush=True)
            ths = [threading.Thread(target=go, args=(x,)) for x in devs]
            t0 = time.monotonic()
            [x.start() for x in ths]
            [x.join() for x in ths]
            all_up = time.monotonic() - t0
            time.sleep(a.settle)
            phones = d.http("GET", "/v1/devices")
            phones = phones.get("devices", phones) if isinstance(phones, dict) else phones
            pids = []
            for p in phones:
                if p.get("id") in devs:
                    app = p.get("app") or {}
                    if app.get("pid"):
                        pids.append(app["pid"])
            mem = [m for m in (smaps(p) for p in pids) if m]
            tm = [m for m in (smaps(p) for p in templates(d.home)) if m] if zygote else []
            ok = [v for v in lat.values() if v is not None]
            row = {"n": n, "launched": len(ok), "all_up_s": round(all_up, 2),
                   "launch_median_s": round(statistics.median(ok), 3) if ok else None,
                   "pss_mb_median": statistics.median(m["pss_mb"] for m in mem) if mem else None,
                   "uss_mb_median": statistics.median(m["uss_mb"] for m in mem) if mem else None,
                   "pss_mb_total": round(sum(m["pss_mb"] for m in mem) + sum(m["pss_mb"] for m in tm), 1),
                   "templates": tm}
            res["density"].append(row)
            print(json.dumps(row), flush=True)
            for dev in devs:
                try:
                    d.http("DELETE", f"/v1/devices/{dev}")
                except Exception:
                    pass
    finally:
        d.stop()
    return res


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--sable", required=True)
    ap.add_argument("--root", required=True)
    ap.add_argument("--agent", required=True)
    ap.add_argument("--device-type", required=True)
    ap.add_argument("--apps", required=True)
    ap.add_argument("--host-libs")
    ap.add_argument("--launches", type=int, default=7)
    ap.add_argument("--phones", default="1,8,16")
    ap.add_argument("--settle", type=float, default=10)
    ap.add_argument("--prewarm-wait", type=float, default=3)
    ap.add_argument("--modes", default="zygote,plain")
    ap.add_argument("--daemon-log", action="store_true", help="print each daemon's stderr when it stops")
    a = ap.parse_args()
    out = {}
    for m in a.modes.split(","):
        out[m] = run_mode(a, m == "zygote")
    print(json.dumps(out, indent=1))


if __name__ == "__main__":
    main()
