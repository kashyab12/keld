#!/usr/bin/env python3
"""Turn one scripts/version-matrix.sh row into a qualification verdict.

  qualify-report.py OUT_DIR RUNTIME_ROOT [--baseline OUT_DIR_OF_A_TESTED_RUNTIME]

Reads OUT_DIR/{summary.txt, m1.log, selectors.txt, APP/sable/log.txt,
APP/sable/result.json}. Writes OUT_DIR/report.md and prints it. Exit status
0 when the runtime passes, 1 when something diverged.

The first divergence is the earliest stage that went wrong, in this order:
milestone 1 (the Foundation tools), tests/real_input.rs through sabled (when
qualify-runtime.sh ran it), then each app's run under Sable (a guest crash, an
Objective-C exception in the agent, a failed version probe), then frames and
the tap. Shown as notes, never a failure by themselves: agent selectors the
runtime lacks (the agent probes for alternatives) and calls Sable does not
implement that the baseline run did not make (usually harmless; one that
matters fails a later stage). Guest crashes are symbolized from the runtime's dyld shared cache
(scripts/sim-symbolize.py, which also finds the cache CoreSimulator built on
the Mac for runtimes that ship none).
"""
import json
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
APPS = ("UIKitTemplate", "SandboxDemo")
UNIMPL = re.compile(r"unimplemented (bsd \d+ \(\w*\)|mach -?\d+ \(\w*\)|MIG routine \d+( \(\w*\))?)|"
                    r"unsupported pipe routine \d+|service [\w.]+: unimplemented MIG routine \d+")
FATAL = [
    ("guest crash", re.compile(r"guest signal \d+")),
    ("Objective-C exception in the agent", re.compile(r"\[sable-agent\] exception:")),
    ("agent version probe failed", re.compile(r"\[sable-agent\] probe: no ")),
    ("sable refused to start", re.compile(r"^(sable sim|error)[: ].*", re.I)),
]


def read(path):
    try:
        with open(path, errors="replace") as f:
            return f.read()
    except OSError:
        return ""


def symbolize(root, text):
    try:
        r = subprocess.run([sys.executable, "-I", os.path.join(HERE, "sim-symbolize.py"), root, "-"],
                           input=text, capture_output=True, text=True, timeout=300)
        out = r.stdout or text
    except (OSError, subprocess.TimeoutExpired):
        out = text
    # keep the symbol, drop the raw cache offset that follows it
    return re.sub(r" \(dyld_sim_shared_cache_arm64(\.\d+)?\+0x[0-9a-f]+\)", "", out)


def block(lines, i, after=12, before=0):
    out = lines[max(0, i - before):i + 1]
    for line in lines[i + 1:i + 1 + after * 3]:
        if line.startswith(("x", "  frame", "\t", " ")) or re.match(r"^\s*\d+\s+\S", line):
            out.append(line)
        else:
            break
    return "\n".join(out[:before + 1 + after * 3])


def unimplemented(text):
    seen = []
    for m in UNIMPL.finditer(text):
        k = re.sub(r"\(\w*\)$", "", m.group(0)).strip() if "pipe" in m.group(0) else m.group(0)
        if k not in seen:
            seen.append(k)
    return seen


def main():
    args = sys.argv[1:]
    baseline = None
    if "--baseline" in args:
        i = args.index("--baseline")
        baseline = args[i + 1]
        del args[i:i + 2]
    out, root = args[0], args[1]
    summary = read(os.path.join(out, "summary.txt"))
    title = summary.splitlines()[0] if summary else os.path.basename(out)
    findings = []  # (stage, what, detail)

    # 1. selectors
    sel = read(os.path.join(out, "selectors.txt"))
    missing = [l.split(" ", 1)[1] for l in sel.splitlines() if l.startswith("missing ")]
    notes = []  # informational: shown, never a failure by themselves
    if missing:
        notes.append(("agent selectors absent from this runtime",
                      "The agent probes for alternatives where versions differ (FBSDisplayIdentity, "
                      "FBSDisplayConfiguration, CADisplayLink). One without a working alternative shows up "
                      "below as an exception or a failed probe.\n\n" + "\n".join(missing)))
    elif not sel:
        notes.append(("agent selectors", "not checked: selectors.txt is missing"))

    # 2. milestone 1
    def failed(log):
        return bool(log) and ("FAILED" in log or "panicked" in log or "no longer prints" in log)

    m1 = read(os.path.join(out, "m1.log"))
    retry = read(os.path.join(out, "m1-retry.log"))
    if not re.search(r"^test \S+ \.\.\. (ok|FAILED)", m1, re.M):
        findings.append(("milestone 1", "no completed fixture tests", m1[-2000:]))
    elif failed(m1) and retry and not failed(retry):
        lines_ = m1.splitlines()
        i = next((k for k, l in enumerate(lines_) if "guest signal" in l or "panicked" in l), 0)
        notes.append(("milestone 1 failed once and passed on the retry (intermittent)",
                      symbolize(root, "\n".join(lines_[i:i + 60]))))
    elif failed(m1):
        lines = m1.splitlines()
        i = next((k for k, l in enumerate(lines) if "guest signal" in l), None)
        if i is None:
            i = next((k for k, l in enumerate(lines) if "panicked" in l or "no longer prints" in l), 0)
            detail = "\n".join(lines[i:i + 25])
        else:
            detail = symbolize(root, block(lines, i))
        findings.append(("milestone 1", "the Foundation tools differ from the real Simulator or crash under Sable", detail))

    # 2b. tests/real_input.rs through sabled (when qualify-runtime.sh ran it)
    ri = read(os.path.join(out, "real_input.log"))
    status = read(os.path.join(out, "real_input.status")).strip()
    if status not in ("", "0") or "test result: FAILED" in ri or "panicked" in ri or "error[" in ri:
        lines = ri.splitlines()
        i = next((k for k, l in enumerate(lines) if "guest signal" in l), None)
        if i is not None:
            detail = symbolize(root, block(lines, i))
        else:
            i = next((k for k, l in enumerate(lines) if "panicked" in l or "error[" in l), 0)
            detail = "\n".join(lines[i:i + 30])
        findings.append(("real_input", "input through sabled (typing, gestures, buttons, rotation) fails", detail))
    elif (ri or status) and not re.search(r"test result: ok\. [1-9]\d* passed", ri):
        findings.append(("real_input", "no completed input tests", ri[-2000:]))

    # 3. apps under Sable
    base_unimpl = set()
    if baseline:
        for app in APPS:
            base_unimpl |= set(unimplemented(read(os.path.join(baseline, app, "sable", "log.txt"))))
    for app in APPS:
        log = read(os.path.join(out, app, "sable", "log.txt"))
        lines = log.splitlines()
        hit = None
        for name, rx in FATAL:
            for k, l in enumerate(lines):
                if rx.search(l):
                    hit = (k, name)
                    break
            if hit:
                break
        if hit:
            k, name = hit
            context = "\n".join(lines[max(0, k - 8):k])
            detail = "last lines before it:\n" + context + "\n\n" + symbolize(root, block(lines, k))
            findings.append((f"{app} under Sable", name, detail))
        calls = unimplemented(log)
        new = [c for c in calls if c not in base_unimpl] if baseline else calls
        if new:
            # informational: an unimplemented call is usually harmless (sabled hides
            # them); one that matters shows up as a crash, an exception, a missing
            # frame or a tap that does nothing, which are findings of their own
            notes.append((f"{app}: " + ("calls the baseline run did not make, unimplemented in Sable" if baseline
                                         else "calls Sable does not implement"), "\n".join(new)))
        try:
            r = json.load(open(os.path.join(out, app, "sable", "result.json")))
        except (OSError, ValueError):
            r = {}
        if not r.get("first_frame_s"):
            findings.append((f"{app} frames", "no frame under Sable", f"result: {json.dumps(r)}"))
        elif app == "SandboxDemo" and f"{app} tap changed sable frame: yes" not in summary:
            findings.append((f"{app} tap", "the tap did not change Sable's frame", f"result: {json.dumps(r)}"))
        for phase in ("before", "after"):
            m = re.search(rf"^{app} {phase}: .*identical ([\d.]+)%", summary, re.M)
            if not m:
                findings.append((f"{app} frames", f"missing {phase}-tap Simulator comparison", "see summary.txt"))
            elif float(m.group(1)) < 90:
                findings.append((f"{app} frames", f"{phase}: only {m.group(1)}% of pixels identical to the Simulator",
                                 f"see {out}/{app}/diff-{phase}.png"))

    fatal = findings
    ok = not fatal
    lines = [f"# Qualification: {title}", "", f"**{'PASS' if ok else 'FAIL'}**", ""]
    if fatal:
        stage, what, detail = fatal[0]
        lines += ["## First divergence", "", f"{stage}: {what}", "", "```", detail.strip(), "```", ""]
        if len(fatal) > 1:
            lines += ["## Also", ""]
            for stage, what, detail in fatal[1:]:
                first = detail.strip().splitlines()[0] if detail.strip() else ""
                lines.append(f"- {stage}: {what}" + (f" (`{first[:120]}`)" if first else ""))
            lines.append("")
    for title_, body in notes:
        lines += [f"## Note: {title_}", "", "```", body.strip(), "```", ""]
    lines += ["## Row", "", "```", summary.strip(), "```", ""]
    text = "\n".join(lines)
    with open(os.path.join(out, "report.md"), "w") as f:
        f.write(text)
    print(text)
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
