#!/usr/bin/env python3
"""Turn a night's version-matrix rows into evidence and a regression verdict.

  matrix-report.py ROWS_DIR --out EVIDENCE_DIR [--previous results.json]
                   [--e2e summary.txt] [--new BUILD,...] [--date YYYY-MM-DD]

ROWS_DIR/<build>/ is one row (row.env, summary.txt, m1.log, ...), as written
by scripts/version-matrix.sh and scripts/matrix-sable.sh. --e2e is the
summary of scripts/lab/versions_remote.sh (every runtime through sabled).
--new names runtimes Apple published that are not in the tested set: their
rows are judged by scripts/qualify-report.py instead of against last night.

Writes EVIDENCE_DIR/<date>.md, EVIDENCE_DIR/<date>.json and
EVIDENCE_DIR/latest.json (numbers and verdicts only, never Apple files), and
prints the regressions. Exit status: 0 none, 1 regressions, 2 usage.

A regression is, against the previous night for the same runtime build: a
milestone-1 tool that passed and now fails, an app with no frame, SandboxDemo's
tap no longer changing the frame, an app's identical-pixel share falling by
more than one point, or a sabled end-to-end case that passed and now fails.
"""
import argparse
import datetime
import json
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
APPS = ("UIKitTemplate", "SandboxDemo")


def read(p):
    try:
        with open(p, errors="replace") as f:
            return f.read()
    except OSError:
        return ""


def env(p):
    out = {}
    for line in read(p).splitlines():
        if "=" in line:
            k, v = line.split("=", 1)
            out[k.strip()] = v.strip().strip('"')
    return out


def row(d):
    e = env(os.path.join(d, "row.env"))
    s = read(os.path.join(d, "summary.txt"))
    r = {"key": os.path.basename(d), "version": e.get("VERSION"), "build": e.get("BUILD") or os.path.basename(d),
         "device": e.get("DEVICE_NAME"), "m1": {}, "apps": {}, "windows": {}}
    for m in re.finditer(r"^SandboxDemo window (\d+x\d+): first frame (\S+) s, tap changed sable frame: (yes|no)", s, re.M):
        r["windows"][m.group(1)] = {"first_frame": m.group(2).lower() != "none", "tap_changed": m.group(3) == "yes"}
    for m in re.finditer(r"^test (\S+) \.\.\. (ok|FAILED)", s, re.M):
        r["m1"][m.group(1)] = m.group(2) == "ok"
    r["m1_pass"] = bool(r["m1"]) and all(r["m1"].values())
    for app in APPS:
        a = {}
        m = re.search(rf"^{app} sable: (\{{.*\}})$", s, re.M)
        try:
            res = json.loads(m.group(1)) if m else {}
        except ValueError:
            res = {}
        a["first_frame_s"] = res.get("first_frame_s")
        for phase in ("before", "after"):
            m = re.search(rf"^{app} {phase}: .*identical ([\d.]+)%", s, re.M)
            a[f"identical_{phase}"] = float(m.group(1)) if m else None
        m = re.search(rf"^{app} tap changed sable frame: (yes|no)", s, re.M)
        a["tap_changed"] = (m.group(1) == "yes") if m else None
        r["apps"][app] = a
    return r


def e2e_cases(path):
    cases = {}
    for line in read(path).splitlines():
        m = re.match(r"^(iOS [\d.]+ / [^:]+): (.*)$", line)
        if m:
            d = m.group(2)
            ok = "changed the screen: yes" in d and "NO (wanted" not in d and "FAILED" not in d
            cases[m.group(1)] = {"ok": ok, "detail": m.group(2)}
    return cases


def regressions(now, before):
    out = []
    prev = {r.get("key", r["build"]): r for r in before.get("rows", [])}
    for r in now["rows"]:
        if r.get("new"):
            if r["qualify"] != "PASS":
                out.append(f"{r['key']}: {r.get('qualify_first_divergence') or 'qualification failed'}")
            continue
        p = prev.get(r["key"])
        tag = f"iOS {r['version']} ({r['build']}, {r['device']})"
        if not r["m1"]:
            out.append(f"{tag}: no milestone-1 results")
        if (r["device"] or "").startswith("iPad") and len(r["windows"]) != 2:
            out.append(f"{tag}: expected both multitasking window results")
        for tool, ok in r["m1"].items():
            if not ok and (p is None or p["m1"].get(tool, True)):
                out.append(f"{tag}: milestone-1 tool {tool} fails")
        for app, a in r["apps"].items():
            pa = (p or {}).get("apps", {}).get(app, {})
            if not a.get("first_frame_s"):
                out.append(f"{tag}: {app} shows no frame under Sable")
                continue
            if app == "SandboxDemo" and a.get("tap_changed") is None:
                out.append(f"{tag}: missing SandboxDemo tap result")
            elif app == "SandboxDemo" and a.get("tap_changed") is False and pa.get("tap_changed") is not False:
                out.append(f"{tag}: the tap on SandboxDemo no longer changes the frame")
            for phase in ("before", "after"):
                x, y = a.get(f"identical_{phase}"), pa.get(f"identical_{phase}")
                if x is None:
                    out.append(f"{tag}: missing {app} {phase}-tap frame comparison")
                elif y is not None and x < y - 1.0:
                    out.append(f"{tag}: {app} {phase}-tap frame {x:.2f}% identical, was {y:.2f}%")
        for w, x in r.get("windows", {}).items():
            pw = (p or {}).get("windows", {}).get(w, {})
            if not x["first_frame"] or (not x["tap_changed"] and pw.get("tap_changed", True)):
                out.append(f"{tag}: SandboxDemo in a {w} window: " + ("no frame" if not x["first_frame"] else "the tap no longer changes the frame"))
    pe = before.get("e2e", {})
    for k, c in now.get("e2e", {}).items():
        if not c["ok"] and pe.get(k, {}).get("ok", True):
            out.append(f"sabled {k}: {c['detail']}")
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("rows")
    ap.add_argument("--out", required=True)
    ap.add_argument("--previous")
    ap.add_argument("--e2e")
    ap.add_argument("--new", default="")
    ap.add_argument("--date", default=datetime.date.today().isoformat())
    ap.add_argument("--commit", default="")
    a = ap.parse_args()
    new = {b for b in a.new.split(",") if b}
    rows = []
    names = sorted(n for n in os.listdir(a.rows) if os.path.isfile(os.path.join(a.rows, n, "summary.txt")))
    # the baseline for a new runtime: the newest tested runtime of the same night
    tested = [n for n in names if env(os.path.join(a.rows, n, "row.env")).get("BUILD") not in new]
    vkey = lambda n: [int(x) for x in re.findall(r"\d+", env(os.path.join(a.rows, n, "row.env")).get("VERSION", "0"))]
    baseline = os.path.join(a.rows, max(tested, key=vkey)) if tested else None
    for name in names:
        d = os.path.join(a.rows, name)
        if not os.path.isfile(os.path.join(d, "summary.txt")):
            continue
        r = row(d)
        if r["build"] in new:
            r["new"] = True
            cmd = [sys.executable, os.path.join(HERE, "qualify-report.py"), d, "/nonexistent"]
            if baseline and baseline != d:
                cmd += ["--baseline", baseline]
            q = subprocess.run(cmd, capture_output=True, text=True)
            r["qualify"] = "PASS" if q.returncode == 0 else "FAIL"
            first = re.search(r"## First divergence\n\n(.*)\n", q.stdout)
            r["qualify_first_divergence"] = first.group(1) if first else None
        rows.append(r)
    now = {"date": a.date, "commit": a.commit, "rows": rows, "e2e": e2e_cases(a.e2e) if a.e2e else {}}
    before = json.load(open(a.previous)) if a.previous and os.path.exists(a.previous) else {}
    regs = regressions(now, before)
    now["regressions"] = regs
    os.makedirs(a.out, exist_ok=True)
    json.dump(now, open(os.path.join(a.out, f"{a.date}.json"), "w"), indent=1)
    json.dump(now, open(os.path.join(a.out, "latest.json"), "w"), indent=1)
    md = [f"# Runtime versions, nightly {a.date}", "", f"Commit {a.commit or '?'}. "
          f"{'No regressions.' if not regs else str(len(regs)) + ' regression(s).'}", ""]
    md += ["| Runtime | Device | Milestone 1 | UIKitTemplate | SandboxDemo | SandboxDemo tap | Note |",
           "|---|---|---|---|---|---|---|"]
    for r in rows:
        def pct(app):
            v = r["apps"][app].get("identical_before")
            return "no frame" if v is None else f"{v:.2f}%"
        tap = r["apps"]["SandboxDemo"].get("tap_changed")
        win = ", ".join(f"{w} {'ok' if x['first_frame'] and x['tap_changed'] else 'FAIL'}" for w, x in r.get("windows", {}).items())
        note = (f"windows {win}; " if win else "") + (f"new: qualify {r['qualify']}" + (f" ({r['qualify_first_divergence']})" if r.get("qualify_first_divergence") else "") if r.get("new") else "")
        md.append(f"| iOS {r['version']} ({r['build']}) | {r['device']} | {'pass' if r['m1_pass'] else 'FAIL'} | "
                  f"{pct('UIKitTemplate')} | {pct('SandboxDemo')} | {'changes' if tap else 'no change' if tap is False else '?'} | {note} |")
    if now["e2e"]:
        md += ["", "Through sabled on the clean Graviton:", ""]
        md += [f"- {k}: {'ok' if c['ok'] else 'FAIL: ' + c['detail']}" for k, c in now["e2e"].items()]
    if regs:
        md += ["", "## Regressions", ""] + [f"- {x}" for x in regs]
    open(os.path.join(a.out, f"{a.date}.md"), "w").write("\n".join(md) + "\n")
    print("\n".join(md))
    sys.exit(1 if regs else 0)


if __name__ == "__main__":
    main()
