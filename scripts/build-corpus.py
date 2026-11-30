#!/usr/bin/env python3
"""Build the sable build corpus two ways and compare on Apple's Simulator.

Runs on a Mac with Xcode and Docker. For every project in
modules/sable-build/corpus/corpus.json:

  1. Xcode: xcodebuild for the iOS Simulator (arm64), the reference build.
  2. Linux: `sable build` inside the sable-build image (linux/arm64 by
     default, --platform linux/amd64 for the cross-arch check), with Xcode
     mounted read-only for `sable sdk import` (done once into SABLE_HOME).
  3. Both .app bundles are installed and launched on a simulator this script
     creates (status bar pinned to 9:41), screenshotted, and diffed.

Writes evidence/build/RESULTS.json and RESULTS.md plus 1/3-scale screenshots
and diff images. Third-party sources are cloned into the work directory and
never committed; Apple files never leave this Mac.

usage: scripts/build-corpus.py [--work DIR] [--platform linux/arm64] [--only NAME,...]
                               [--image sable-build:arm64] [--sable-bin PATH] [--keep-sim]
"""
import argparse
import glob
import json
import os
import shutil
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CORPUS = os.path.join(ROOT, "modules/sable-build/corpus")
XCODE = os.environ.get("XCODE_APP", "/Applications/Xcode.app")
DEV = os.path.join(XCODE, "Contents/Developer")
ENV = dict(os.environ, DEVELOPER_DIR=DEV)
sys.path.insert(0, os.path.join(ROOT, "scripts"))
import importlib.util

spec = importlib.util.spec_from_file_location("pngdiff", os.path.join(ROOT, "scripts/png-diff.py"))
pngdiff = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pngdiff)


def sh(cmd, **kw):
    kw.setdefault("env", ENV)
    return subprocess.run(cmd, capture_output=True, text=True, **kw)


def log(msg):
    print(msg, flush=True)


def source_dir(entry, work):
    if "fetch" in entry:
        # Files fetched with gh at run time (not vendored), then a setup command.
        dest = os.path.join(work, "src", entry["name"])
        os.makedirs(dest, exist_ok=True)
        for rel in entry["fetch"]["files"]:
            r = sh(["/opt/homebrew/bin/gh", "api", f"repos/{entry['fetch']['repo']}/contents/{rel}", "--jq", ".content"])
            if r.returncode:
                raise RuntimeError(f"gh api {rel}: {r.stderr}")
            import base64
            open(os.path.join(dest, os.path.basename(rel)), "wb").write(base64.b64decode(r.stdout))
        if "setup" in entry:
            r = sh(["bash", "-c", entry["setup"]], cwd=dest)
            if r.returncode:
                raise RuntimeError(f"setup failed: {r.stderr}")
        return dest
    if "git" not in entry:
        return os.path.join(CORPUS, entry["path"])
    dest = os.path.join(work, "src", entry["name"])
    if not os.path.isdir(os.path.join(dest, ".git")):
        os.makedirs(os.path.dirname(dest), exist_ok=True)
        r = sh(["git", "clone", "--quiet", entry["git"], dest])
        if r.returncode:
            raise RuntimeError(f"clone failed: {r.stderr}")
    r = sh(["git", "-C", dest, "checkout", "--quiet", "--force", entry["rev"]])
    if r.returncode:
        sh(["git", "-C", dest, "fetch", "--quiet", "origin", entry["rev"]])
        r = sh(["git", "-C", dest, "checkout", "--quiet", "--force", entry["rev"]])
        if r.returncode:
            raise RuntimeError(f"checkout {entry['rev']} failed: {r.stderr}")
    sh(["git", "-C", dest, "submodule", "update", "--init", "--recursive", "--quiet"])
    if "setup" in entry:
        r = sh(["bash", "-c", entry["setup"]], cwd=dest)
        if r.returncode:
            raise RuntimeError(f"setup failed: {r.stderr}")
    return os.path.join(dest, entry.get("path", "."))


def container_flag(entry):
    p = entry["project"]
    return ["-workspace", p] if p.endswith(".xcworkspace") else ["-project", p]


def xcode_build(entry, src, work):
    dd = os.path.join(work, "xcode", entry["name"])
    if entry.get("reference") == "none":
        return {"ok": False, "none": True, "seconds": 0, "error": "no Xcode reference build exists for this kind of project"}
    if "reference_cmd" in entry:
        t = time.time()
        r = sh(["bash", "-c", entry["reference_cmd"]], cwd=src)
        secs = time.time() - t
        os.makedirs(os.path.dirname(dd), exist_ok=True)
        open(dd + ".log", "w").write(r.stdout + r.stderr)
        if r.returncode:
            return {"ok": False, "seconds": secs, "error": tail(r.stdout + r.stderr, 15)}
        return {"ok": True, "seconds": secs, "app": os.path.join(src, entry["reference_app"])}
    cmd = ["xcodebuild", *container_flag(entry), "-scheme", entry["scheme"], "-configuration",
           entry.get("configuration", "Debug"), "-sdk", "iphonesimulator", "-destination",
           "generic/platform=iOS Simulator", "-derivedDataPath", dd, "ARCHS=arm64",
           "ONLY_ACTIVE_ARCH=YES", "clean", "build"]
    t = time.time()
    r = sh(cmd, cwd=src)
    secs = time.time() - t
    open(dd + ".log", "w").write(r.stdout + r.stderr)
    if r.returncode:
        return {"ok": False, "seconds": secs, "error": tail(r.stdout + r.stderr, 15)}
    products = os.path.join(dd, "Build/Products", entry.get("configuration", "Debug") + "-iphonesimulator")
    app = entry.get("app") and os.path.join(products, entry["app"])
    if not app:
        apps = [a for a in os.listdir(products) if a.endswith(".app")]
        app = os.path.join(products, sorted(apps)[0]) if apps else None
    return {"ok": bool(app), "seconds": secs, "app": app}


def touch_target(entry, src):
    """A Swift source to touch for the incremental build: the entry's `touch`, else the first app source."""
    if "touch" in entry:
        return os.path.join(src, entry["touch"])
    skip = ("/.build/", "/SourcePackages/", "Tests/", "/Packages/", "Package.swift")
    for root, dirs, files in sorted(os.walk(src)):
        dirs.sort()
        for f in sorted(files):
            p = os.path.join(root, f)
            if f.endswith(".swift") and not any(k in p for k in skip) and "Test" not in p:
                return p
    return None


def touch(path):
    if path and os.path.exists(path):
        os.utime(path, None)


def xcode_incremental(entry, src, work):
    if "reference_cmd" in entry or entry.get("reference") == "none":
        return None
    dd = os.path.join(work, "xcode", entry["name"])
    cmd = ["xcodebuild", *container_flag(entry), "-scheme", entry["scheme"], "-configuration",
           entry.get("configuration", "Debug"), "-sdk", "iphonesimulator", "-destination",
           "generic/platform=iOS Simulator", "-derivedDataPath", dd, "ARCHS=arm64", "ONLY_ACTIVE_ARCH=YES", "build"]
    t = time.time()
    r = sh(cmd, cwd=src)
    return round(time.time() - t, 2) if r.returncode == 0 else None


def tail(text, n):
    return "\n".join(text.strip().splitlines()[-n:])


def linux_build(entry, src, work, args):
    out = os.path.join(work, "linux", args.platform.replace("/", "-"), entry["name"])
    shutil.rmtree(out, ignore_errors=True)
    os.makedirs(out, exist_ok=True)
    home = os.path.join(work, "sable-home-" + args.platform.replace("/", "-"))
    os.makedirs(home, exist_ok=True)
    base = ["docker", "run", "--rm", "--platform", args.platform, "-v", f"{XCODE}:/xcode:ro",
            "-v", f"{home}:/root/.sable", "-v", f"{src}:/project", "-v", f"{out}:/out"]
    if args.sable_bin:
        base += ["-v", f"{args.sable_bin}:/opt/sable/bin/sable:ro"]
    base += ["-w", "/project", args.image]
    if not os.path.isdir(os.path.join(home, "apple/sdks")) or not os.listdir(os.path.join(home, "apple/sdks")):
        r = sh(base + ["sable", "sdk", "import", "/xcode", "--accept-apple-license"])
        if r.returncode:
            return {"ok": False, "error": "sdk import: " + tail(r.stdout + r.stderr, 10)}
    cmd = base + ["sable", "build", entry.get("project", "."), "-o", "/out", "--json"]
    if "scheme" in entry:
        cmd += ["--scheme", entry["scheme"]]
    if "configuration" in entry:
        cmd += ["--configuration", entry["configuration"]]
    if entry.get("clean_linux", True):
        cmd += ["--clean"]
    if args.jobs:
        cmd += ["-j", str(args.jobs)]
    t = time.time()
    r = sh(cmd)
    wall = time.time() - t
    open(out + ".log", "w").write(r.stdout + "\n--- stderr ---\n" + r.stderr)
    try:
        j = json.loads(r.stdout)
    except json.JSONDecodeError:
        return {"ok": False, "seconds": wall, "error": tail(r.stderr + r.stdout, 20)}
    if "error" in j:
        return {"ok": False, "seconds": wall, "error": j["error"]["message"][-3000:]}
    app = os.path.join(out, os.path.basename(j["app"]))
    res = {"ok": True, "seconds": j["seconds"], "wall": wall, "app": app, "warnings": j.get("warnings", []),
           "bundle_id": j["bundle_id"]}
    touched = touch_target(entry, src)
    if touched:
        touch(touched)
        r2 = sh([c for c in cmd if c != "--clean"])
        try:
            j2 = json.loads(r2.stdout)
            res["incremental"] = j2.get("seconds")
            res["touched"] = os.path.relpath(touched, src)
        except json.JSONDecodeError:
            res["incremental_error"] = tail(r2.stderr, 5)
    return res


def bundle_id(app):
    r = sh(["plutil", "-extract", "CFBundleIdentifier", "raw", os.path.join(app, "Info.plist")])
    return r.stdout.strip()


def shoot(udid, app, png, wait, args=()):
    bid = bundle_id(app)
    sh(["xcrun", "simctl", "terminate", udid, bid])
    sh(["xcrun", "simctl", "uninstall", udid, bid])
    r = sh(["xcrun", "simctl", "install", udid, app])
    if r.returncode:
        return {"ok": False, "error": "install: " + tail(r.stderr, 5)}
    r = sh(["xcrun", "simctl", "launch", udid, bid, *args])
    if r.returncode:
        return {"ok": False, "error": "launch: " + tail(r.stderr, 5)}
    pid = r.stdout.strip().rsplit(":", 1)[-1].strip()
    time.sleep(wait)
    # Simulator apps are host processes: alive means the app did not crash or exit.
    running = pid.isdigit() and subprocess.run(["kill", "-0", pid], capture_output=True).returncode == 0
    sh(["xcrun", "simctl", "io", udid, "screenshot", png])
    sh(["xcrun", "simctl", "terminate", udid, bid])
    crash = ""
    if not running:
        reports = sorted(glob.glob(os.path.expanduser("~/Library/Logs/DiagnosticReports/*.ips")), key=os.path.getmtime)
        mine = [r for r in reports if os.path.basename(r).startswith(os.path.basename(app).rsplit(".", 1)[0]) and os.path.getmtime(r) > time.time() - wait - 30]
        if mine:
            crash = f" (crash report {mine[-1]})"
    return {"ok": running, "pid": pid, "error": None if running else "app was not running after launch" + crash}


def downscale(src, dst, factor=3):
    w, h, px = pngdiff.read_png(src)
    nw, nh = w // factor, h // factor
    out = bytearray(nw * nh * 3)
    for y in range(nh):
        for x in range(nw):
            o = ((y * factor) * w + x * factor) * 3
            out[(y * nw + x) * 3 : (y * nw + x) * 3 + 3] = px[o : o + 3]
    pngdiff.write_png(dst, nw, nh, out)


def compare(a, b, diff_png):
    wa, ha, pa = pngdiff.read_png(a)
    wb, hb, pb = pngdiff.read_png(b)
    if (wa, ha) != (wb, hb):
        return {"fraction": 1.0, "error": "size differs"}
    n = 0
    img = bytearray(len(pb))
    for i in range(0, len(pa), 3):
        if max(abs(pa[i] - pb[i]), abs(pa[i + 1] - pb[i + 1]), abs(pa[i + 2] - pb[i + 2])) > 8:
            n += 1
            img[i : i + 3] = b"\xff\x00\x00"
        else:
            img[i] = 128 + pb[i] // 2
            img[i + 1] = 128 + pb[i + 1] // 2
            img[i + 2] = 128 + pb[i + 2] // 2
    pngdiff.write_png(diff_png, wa, ha, img)
    return {"differing_pixels": n, "fraction": round(n / (wa * ha), 6)}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--work", default=os.environ.get("MAKO_THREAD_SCRATCH_DIR", "/tmp") + "/corpus")
    ap.add_argument("--platform", default="linux/arm64")
    ap.add_argument("--image", default=None)
    ap.add_argument("--sable-bin", default=None)
    ap.add_argument("--only", default=None)
    ap.add_argument("--wait", type=float, default=6)
    ap.add_argument("--keep-sim", action="store_true")
    ap.add_argument("--jobs", type=int, default=None, help="parallel compile jobs inside Docker (lower for emulated amd64)")
    ap.add_argument("--evidence", default=os.path.join(ROOT, "evidence/build"))
    args = ap.parse_args()
    args.image = args.image or ("sable-build:" + args.platform.split("/")[1])
    work = os.path.abspath(args.work)
    os.makedirs(work, exist_ok=True)
    shots = os.path.join(args.evidence, "shots")
    os.makedirs(shots, exist_ok=True)
    corpus = json.load(open(os.path.join(CORPUS, "corpus.json")))
    if args.only:
        names = args.only.split(",")
        corpus = [e for e in corpus if e["name"] in names]

    runtime = sh(["xcrun", "simctl", "list", "runtimes", "-j"]).stdout
    import re
    rts = [r for r in json.loads(runtime)["runtimes"] if r["platform"] == "iOS" and r["isAvailable"]]
    rt = ([r for r in rts if re.fullmatch(r"com\.apple\.CoreSimulator\.SimRuntime\.iOS-\d+-\d+", r["identifier"])] or rts)[-1]
    udid = sh(["xcrun", "simctl", "create", "sable-build corpus", "com.apple.CoreSimulator.SimDeviceType.iPhone-17-Pro",
               rt["identifier"]]).stdout.strip()
    sh(["xcrun", "simctl", "boot", udid])
    sh(["xcrun", "simctl", "bootstatus", udid, "-b"])
    sh(["xcrun", "simctl", "status_bar", udid, "override", "--time", "9:41", "--batteryState", "charged",
        "--batteryLevel", "100", "--wifiBars", "3", "--cellularMode", "notSupported"])
    sh(["xcrun", "simctl", "ui", udid, "appearance", "light"])
    log(f"simulator {udid} ({rt['name']})")
    results_path = os.path.join(args.evidence, "RESULTS.json")
    results = json.load(open(results_path)) if os.path.exists(results_path) else {}
    try:
        for e in corpus:
            name = e["name"]
            log(f"== {name}")
            row = {"name": name, "kind": e.get("kind", ""), "source": e.get("git", "corpus/" + e.get("path", "")),
                   "rev": e.get("rev"), "license": e.get("license", ""), "platform": args.platform}
            try:
                src = source_dir(e, work)
            except RuntimeError as ex:
                row["error"] = str(ex)
                results[f"{name}@{args.platform}"] = row
                continue
            x = xcode_build(e, src, work)
            log(f"   xcode: {'ok' if x['ok'] else 'FAILED'} in {x['seconds']:.1f}s")
            touched = touch_target(e, src)
            if x["ok"] and touched:
                touch(touched)
                x["incremental"] = xcode_incremental(e, src, work)
                x["touched"] = os.path.relpath(touched, src)
            lx = linux_build(e, src, work, args)
            log(f"   linux: {'ok' if lx['ok'] else 'FAILED'} in {lx.get('seconds', 0):.1f}s")
            if not lx["ok"]:
                log("   " + lx["error"].replace("\n", "\n   ")[:3000])
            row["xcode"] = {k: v for k, v in x.items() if k != "app"}
            row["linux"] = {k: v for k, v in lx.items() if k != "app"}
            if x["ok"] and lx["ok"]:
                screens = e.get("screens", [{"name": "launch", "args": []}])
                row["screens"] = {}
                ok = True
                for sc in screens:
                    tag = name if sc["name"] == "launch" else f"{name}-{sc['name']}"
                    xa = os.path.join(work, "shots", f"{tag}-xcode.png")
                    la = os.path.join(work, "shots", f"{tag}-linux.png")
                    os.makedirs(os.path.dirname(xa), exist_ok=True)
                    wait = args.wait + e.get("extra_wait", 0)
                    rx = shoot(udid, x["app"], xa, wait, sc["args"])
                    rl = shoot(udid, lx["app"], la, wait, sc["args"])
                    entry = {"xcode_launch": rx, "linux_launch": rl}
                    # Noise floor: the Xcode build against itself, a second launch
                    # (animations and transient system UI differ between launches).
                    xb = os.path.join(work, "shots", f"{tag}-xcode2.png")
                    shoot(udid, x["app"], xb, wait, sc["args"])
                    if os.path.exists(xa) and os.path.exists(xb):
                        entry["noise"] = compare(xa, xb, os.path.join(work, "shots", f"{tag}-noise.png")).get("fraction")
                    if os.path.exists(xa) and os.path.exists(la):
                        d = compare(xa, la, os.path.join(work, "shots", f"{tag}-diff.png"))
                        entry["diff"] = d
                        for kind in ("xcode", "linux", "diff"):
                            downscale(os.path.join(work, "shots", f"{tag}-{kind}.png"), os.path.join(shots, f"{tag}-{kind}.png"))
                        log(f"   {sc['name']}: screenshots differ in {d.get('fraction', 1) * 100:.3f}% of pixels")
                    row["screens"][sc["name"]] = entry
                    limit = max(e.get("max_diff", 0.01), (entry.get("noise") or 0) + 0.01)
                    ok = ok and rl["ok"] and rx["ok"] and entry.get("diff", {}).get("fraction", 1) <= limit
                first = row["screens"][screens[0]["name"]]
                row["xcode_launch"], row["linux_launch"] = first["xcode_launch"], first["linux_launch"]
                row["diff"] = {"fraction": max(v.get("diff", {}).get("fraction", 1) for v in row["screens"].values())}
                row["noise"] = max((v.get("noise") or 0) for v in row["screens"].values())
                row["pass"] = bool(ok)
                if e.get("expect") == "crash-both" and not first["xcode_launch"]["ok"] and not first["linux_launch"]["ok"]:
                    row["pass"] = True
                    row["note"] = e.get("note", "") + " Both builds behave the same."
            elif x.get("none") and lx["ok"]:
                # No reference: the Linux build must launch and stay up; its screenshot is recorded.
                la = os.path.join(work, "shots", f"{name}-linux.png")
                os.makedirs(os.path.dirname(la), exist_ok=True)
                rl = shoot(udid, lx["app"], la, args.wait + e.get("extra_wait", 0))
                row["linux_launch"] = rl
                if os.path.exists(la):
                    downscale(la, os.path.join(shots, f"{name}-linux.png"))
                row["pass"] = bool(rl["ok"])
                row["note"] = "no Xcode reference (Xcode cannot build a bare SwiftPM package as an iOS app); launch-only check"
            else:
                row["pass"] = False
            results[f"{name}@{args.platform}"] = row
            json.dump(results, open(results_path, "w"), indent=1, sort_keys=True)
    finally:
        if not args.keep_sim:
            sh(["xcrun", "simctl", "shutdown", udid])
            sh(["xcrun", "simctl", "delete", udid])
    write_md(results, args.evidence)


def write_md(results, evidence):
    lines = ["# sable build corpus", "",
             "Each project is built twice: by Xcode on this Mac (reference) and by `sable build` on Linux in Docker.",
             "Both apps are launched on the same iPhone 17 Pro simulator (iOS 27.2, status bar pinned) and screenshotted.",
             "A pixel differs when any channel differs by more than 8. A screen passes when the Linux build differs from the Xcode build by at most 1% more than two launches of the Xcode build differ from each other (animations, transient system UI). Regenerate with `scripts/build-corpus.py`.",
             "Clean builds keep resolved Swift packages (Xcode `clean build`; `sable build --clean`). Incremental builds rebuild after touching one Swift source (`touched` in RESULTS.json).",
             "Linux timings come from linux/arm64 Docker on this Mac (Apple silicon, 14 cores, shared with other work); amd64 rows check correctness only.", "",
             "| Project | Kind | Linux platform | Xcode clean | sable clean | Xcode incremental | sable incremental | Launches | Screens | Pixels differing (Xcode vs sable) | Xcode vs Xcode (noise) | Result |",
             "|---|---|---|---|---|---|---|---|---|---|---|---|"]
    for key in sorted(results):
        r = results[key]
        x, l = r.get("xcode", {}), r.get("linux", {})
        d = r.get("diff", {})
        launch = r.get("linux_launch", {})
        inc = lambda v: f"{v:.1f}s" if isinstance(v, (int, float)) else "-"
        lines.append("| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |".format(
            r["name"], r.get("kind", ""), r.get("platform", ""),
            f"{x['seconds']:.1f}s" if x.get("ok") else ("n/a" if x.get("none") else "failed"),
            f"{l['seconds']:.1f}s" if l.get("ok") else "failed",
            inc(x.get("incremental")), inc(l.get("incremental")),
            "yes" if launch.get("ok") else ("no" if launch else "-"),
            ", ".join(r.get("screens", {"launch": 0}).keys()),
            f"{d['fraction'] * 100:.3f}%" if "fraction" in d else ("no reference" if x.get("none") else "-"),
            f"{r['noise'] * 100:.3f}%" if isinstance(r.get("noise"), (int, float)) else "-",
            ("SAME (both crash)" if r.get("note", "").endswith("Both builds behave the same.") else "PASS") if r.get("pass") else "FAIL"))
    lines += ["", "Screenshots (Xcode, sable build, diff with differing pixels in red) are in `shots/`.", "",
              "## Projects", "", "| Project | Source | Revision | Licence | Notes |", "|---|---|---|---|---|"]
    corpus = {e["name"]: e for e in json.load(open(os.path.join(CORPUS, "corpus.json")))}
    notes_by = {}
    for r in results.values():
        n = notes_by.setdefault(r["name"], [])
        if r.get("note") and r["note"] not in n:
            n.append(r["note"])
        for w in r.get("linux", {}).get("warnings", []):
            if "NOT built" in w and w not in n:
                n.append(w.split(":")[0] + ".")
    for name in sorted(corpus):
        e = corpus[name]
        extra = e.get("note", "")
        notes = " ".join([extra] + [x for x in notes_by.get(name, []) if x != extra and not x.startswith(extra or "\0")]).strip()
        lines.append("| {} | {} | {} | {} | {} |".format(
            name, e.get("git", e.get("fetch", {}).get("repo", "corpus/" + e.get("path", ""))),
            (e.get("rev") or "")[:12], e.get("license", ""), notes.replace("|", "/")))
    fails = [r for r in results.values() if not r.get("pass")]
    if fails:
        lines += ["", "## Failures", ""]
        for r in fails:
            err = r.get("linux", {}).get("error") or r.get("xcode", {}).get("error") or r.get("linux_launch", {}).get("error") or r.get("error") or "screenshots differ"
            lines.append(f"- **{r['name']}** ({r.get('platform')}): {str(err).splitlines()[-1][:400] if err else ''}")
    open(os.path.join(evidence, "RESULTS.md"), "w").write("\n".join(lines) + "\n")


if __name__ == "__main__":
    main()
