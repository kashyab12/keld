#!/usr/bin/env python3
"""Merge Sable call inventories (SABLE_INVENTORY=file.tsv, one per program)
into the markdown table in docs/real-runtime.md.

  python3 scripts/sim-inventory.py DIR_WITH_TSVS > table.md

Each TSV line: kind, number, name, calls, implemented|MISSING. The column per
program shows how often it made the call; "stub" marks calls Sable answers
with a fixed, harmless result instead of emulating them (see STUBS).
"""
import glob
import os
import sys

# Calls Sable accepts without real semantics; the value says what it returns.
STUBS = {
    ("bsd", 46): "accepted; signals are never delivered",
    ("bsd", 48): "accepted; mask always empty",
    ("bsd", 329): "accepted; mask always empty",
    ("bsd", 53): "reports SS_DISABLE",
    ("bsd", 75): "no-op",
    ("bsd", 169): "CS_OPS_STATUS: valid|adhoc|get-task-allow; others EINVAL",
    ("bsd", 170): "as csops",
    ("bsd", 186): "ENOTSUP (no PMC counters)",
    ("bsd", 195): "accepted",
    ("bsd", 286): "ESRCH (no per-thread credentials)",
    ("bsd", 294): "EINVAL (no shared region; dyld_sim maps the cache privately)",
    ("bsd", 322): "accepted",
    ("bsd", 323): "accepted",
    ("bsd", 327): "0",
    ("bsd", 331): "accepted",
    ("bsd", 380): "ENOSYS (no MAC policy)",
    ("bsd", 381): "ENOSYS (no MAC policy)",
    ("bsd", 478): "accepted (QoS overrides are advisory)",
    ("bsd", 530): "ENOTSUP (no bound-thread workloops)",
    ("mach", -18): "accepted; send-right refcounts are not tracked",
    ("mach", -21): "accepted",
    ("mach", -41): "accepted",
    ("mach", -42): "accepted",
    ("mach", -70): "returns no voucher",
    ("mach", -72): "KERN_NOT_SUPPORTED",
    ("mach", -77): "accepted; notifications are never sent",
    ("helper", 49): "0",
    ("helper", 52): "all AMFI dyld policy bits allowed",
}

KIND_ORDER = {"bsd": 0, "machdep": 1, "mach": 2, "mig": 3, "service-mig": 4, "helper": 5, "proc_info": 6, "fcntl": 7, "service": 8}


def main():
    d = sys.argv[1]
    progs = []
    rows = {}
    for path in sorted(glob.glob(os.path.join(d, "*.tsv"))):
        prog = os.path.basename(path)[:-4]
        progs.append(prog)
        for line in open(path):
            f = line.rstrip("\n").split("\t")
            if len(f) < 5:
                continue
            kind, num, name, calls, status = f[0], int(f[1]), f[2], int(f[3]), f[4]
            key = (kind, num, name) if kind == "service" else (kind, num)
            r = rows.setdefault(key, {"kind": kind, "num": num, "name": name, "status": status, "calls": {}})
            r["calls"][prog] = r["calls"].get(prog, 0) + calls
            if status != "implemented":
                r["status"] = status
    order = ["envdump", "foundation_tool", "runloop_tool", "UIKitTemplate", "SandboxDemo"]
    progs = [p for p in order if p in progs] + [p for p in progs if p not in order]
    print("| kind | number | name | status | " + " | ".join(progs) + " |")
    print("|---|---|---|---|" + "---|" * len(progs))
    for key in sorted(rows, key=lambda k: (KIND_ORDER.get(k[0], 9), k[1] if k[0] != "mach" else -k[1], k[2] if len(k) > 2 else "")):
        r = rows[key]
        st = r["status"]
        if st == "implemented" and (r["kind"], r["num"]) in STUBS:
            st = "stub: " + STUBS[(r["kind"], r["num"])]
        elif st == "MISSING":
            st = "**missing**"
        if r["kind"] == "service":
            st = "provided by Sable" if r["name"] in ("com.apple.backboard.display.services",) else "**not provided**"
        num = "" if r["kind"] == "service" else str(r["num"])
        cells = [str(r["calls"].get(p, "")) for p in progs]
        print(f"| {r['kind']} | {num} | {r['name']} | {st} | " + " | ".join(cells) + " |")


if __name__ == "__main__":
    main()
