#!/usr/bin/env python3
"""Dynamic ARM64 instruction-class frequencies from `perf script` PC samples.

Input: text from `perf script --show-mmap-events -F pid,tid,ip,dso` recorded
with `perf record -e cpu-clock --all-user` around `sable sim ...` in linux/arm64
Docker (see evidence/xjit/coverage.md for the exact run). Each user-mode
sample whose DSO is guest code (dyld_sim, the simulator shared cache, the
macOS host libraries, the guest executable) is mapped through the recorded
mmap events to a file offset, the 4-byte instruction word is read from the
same file on the Mac (read-only), and the sampled words are disassembled with
llvm-objdump and classified exactly as in scripts/xjit-coverage.py.

Only counts are written. usage:
  scripts/xjit-coverage-dynamic.py --map /sim/root=RUNTIMEROOT --map /sim/hostlib=DIR ... \
      --workload NAME=perf1.txt,perf2.txt ... --out evidence/xjit/coverage-dynamic.json
"""

import argparse
import bisect
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from collections import Counter, defaultdict

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from xjit_classify import Stats, group_of  # noqa: E402
from xjit_dyldcache import DyldCache  # noqa: E402

DEV = os.environ.get("DEVELOPER_DIR", "/Applications/Xcode.app/Contents/Developer")
MMAP_RE = re.compile(r"PERF_RECORD_MMAP2? (\d+)/\d+: \[0x([0-9a-f]+)\(0x([0-9a-f]+)\) @ (?:0x)?([0-9a-f]+)[^\]]*\]: (\S+) (.+)$")
SAMPLE_RE = re.compile(r"^\s*(\d+)/(\d+)\s+([0-9a-f]+) \((.*)\)\s*$")
HOST_SIDE = ("/target/", "/usr/lib/aarch64-linux-gnu/", "/lib/", "[", "/tmp/perf-")


def parse_perf(path):
    """Yield ('mmap', pid, start, len, pgoff, file) and ('sample', pid, ip, dso)."""
    with open(path, errors="replace") as f:
        for line in f:
            if "PERF_RECORD_MMAP" in line:
                m = MMAP_RE.search(line)
                if m:
                    yield ("mmap", int(m.group(1)), int(m.group(2), 16), int(m.group(3), 16),
                           int(m.group(4), 16), m.group(6).strip())
                continue
            m = SAMPLE_RE.match(line)
            if m:
                yield ("sample", int(m.group(1)), int(m.group(3), 16), m.group(4))


class CacheIndex:
    """Maps (cache file, file offset) to the image whose __text holds it."""

    def __init__(self, cache_path):
        self.c = DyldCache(cache_path)
        self.names = [os.path.basename(n) for n, _m in self.c.files]
        rng = []
        for p, addr in self.c.images:
            try:
                for seg, sect, sa, sz, _fl in self.c.sections(addr):
                    if seg == "__TEXT" and sz and (sect == "__text" or "stub" in sect):
                        rng.append((sa, sa + sz, p, sect))
            except Exception:
                pass
        rng.sort()
        self.rng = rng
        self.starts = [r[0] for r in rng]

    def vm_of(self, fname, off):
        fi = self.names.index(fname)
        for a, size, foff, f2, _p in self.c.maps:
            if f2 == fi and foff <= off < foff + size:
                return a + off - foff
        return None

    def image_of(self, vm):
        i = bisect.bisect_right(self.starts, vm) - 1
        if i >= 0 and vm < self.rng[i][1]:
            return self.rng[i][2], self.rng[i][3]
        return None, None


def fat_offset(path):
    """File offset of the arm64 slice of a (possibly fat) Mach-O."""
    with open(path, "rb") as f:
        h = f.read(8)
        if struct.unpack(">I", h[:4])[0] != 0xCAFEBABE:
            return 0
        n = struct.unpack(">I", h[4:8])[0]
        for _ in range(n):
            ct, cs, off, _sz, _al = struct.unpack(">iiIII", f.read(20))
            if ct == 0x0100000C and (cs & 0xFFFFFF) == 0:
                return off
    return 0


def text_vm_minus_off(path):
    """vmaddr - fileoff of the __TEXT segment of the arm64 slice."""
    base = fat_offset(path)
    with open(path, "rb") as f:
        f.seek(base)
        hdr = f.read(32)
        ncmds, sizeofcmds = struct.unpack_from("<II", hdr, 16)
        cmds = f.read(sizeofcmds)
    off = 0
    for _ in range(ncmds):
        cmd, cs = struct.unpack_from("<II", cmds, off)
        if cmd == 0x19 and cmds[off + 8:off + 24].rstrip(b"\0") == b"__TEXT":
            vm, _vs, fo = struct.unpack_from("<QQQ", cmds, off + 24)
            return vm - fo
        off += cs
    return 0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--map", action="append", default=[], help="CONTAINER_PREFIX=HOST_PATH")
    ap.add_argument("--workload", action="append", default=[], help="NAME=perf.txt[,perf.txt...]")
    ap.add_argument("--cache", required=True, help="host path of dyld_sim_shared_cache_arm64")
    ap.add_argument("--out", required=True)
    ap.add_argument("--scratch", default=os.environ.get("MAKO_THREAD_SCRATCH_DIR") or tempfile.gettempdir())
    a = ap.parse_args()
    maps = [m.split("=", 1) for m in a.map]
    cidx = CacheIndex(a.cache)

    def host_path(p):
        for pre, hp in maps:
            if p.startswith(pre):
                return hp + p[len(pre):]
        return None

    files = {}

    def word(hp, off):
        f = files.get(hp)
        if f is None:
            f = files[hp] = open(hp, "rb")
        f.seek(off)
        b = f.read(4)
        return struct.unpack("<I", b)[0] if len(b) == 4 else None

    per_workload = {}
    all_words = Counter()
    nodyld_words = Counter()
    hot = Counter()  # (host path, file offset) -> samples, for non-cache guest files
    wl_words = {}
    for spec in a.workload:
        name, paths = spec.split("=", 1)
        words = Counter()  # word -> samples
        dso = Counter()
        images = Counter()
        unmapped = 0
        for pth in paths.split(","):
            mm = defaultdict(list)
            for ev in parse_perf(pth):
                if ev[0] == "mmap":
                    _k, pid, st, ln, pg, fn = ev
                    mm[pid].append((st, ln, pg, fn))
                    continue
                _k, pid, ip, d = ev
                short = d if d.startswith("[") else os.path.basename(d)
                if d.startswith(HOST_SIDE) or re.match(r"perf-\d+\.map$", short):
                    dso["host:" + short] += 1
                    continue
                hit = None
                for st, ln, pg, fn in reversed(mm[pid]):
                    if st <= ip < st + ln and fn == d:
                        hit = (pg + ip - st, fn)
                        break
                if hit is None:
                    unmapped += 1
                    dso["guest-unmapped:" + short] += 1
                    continue
                off, fn = hit
                hp = host_path(fn)
                if hp is None or not os.path.exists(hp):
                    unmapped += 1
                    dso["guest-unmapped:" + short] += 1
                    continue
                w = word(hp, off)
                if w is None:
                    unmapped += 1
                    continue
                dso["guest:" + short] += 1
                words[w] += 1
                if short != "dyld_sim":
                    nodyld_words[w] += 1
                if not short.startswith("dyld_sim_shared_cache"):
                    hot[(hp, off)] += 1
                if short.startswith("dyld_sim_shared_cache"):
                    vm = cidx.vm_of(short, off)
                    img, sect = cidx.image_of(vm) if vm is not None else (None, None)
                    images[(os.path.basename(img) if img else "?") + ("" if sect in (None, "__text") else ":" + sect)] += 1
                else:
                    images[short] += 1
        per_workload[name] = {"dso": dict(dso), "guest_images": dict(images.most_common(60)),
                              "guest_samples": sum(words.values()), "unmapped": unmapped}
        wl_words[name] = words
        all_words.update(words)

    # Disassemble every distinct sampled word once.
    uniq = sorted(all_words)
    d = tempfile.mkdtemp(prefix="xjit-dyn-", dir=a.scratch)
    try:
        b = os.path.join(d, "w.bin")
        with open(b, "wb") as f:
            for w in uniq:
                f.write(struct.pack("<I", w))
        with open(os.path.join(d, "w.s"), "w") as f:
            f.write('.text\n.incbin "%s"\n' % b)
        env = dict(os.environ, DEVELOPER_DIR=DEV)
        subprocess.run(["xcrun", "clang", "-arch", "arm64", "-c", os.path.join(d, "w.s"), "-o",
                        os.path.join(d, "w.o")], check=True, env=env)
        out = subprocess.run(["xcrun", "llvm-objdump", "-d", "--mattr=+all", "--no-leading-addr",
                              os.path.join(d, "w.o")], check=True, capture_output=True, text=True,
                             env=env).stdout
    finally:
        shutil.rmtree(d, ignore_errors=True)
    decoded = []
    for line in out.splitlines():
        parts = line.split("\t")
        if parts and not parts[0].strip():
            parts = parts[1:]
        if len(parts) < 2 or len(parts[0].replace(" ", "")) != 8:
            continue
        decoded.append((parts[1].strip(), parts[2].strip() if len(parts) > 2 else ""))
    assert len(decoded) == len(uniq), (len(decoded), len(uniq))
    st = Stats()
    info = {w: st._parse(mn, ops) + (mn,) for w, (mn, ops) in zip(uniq, decoded)}

    def summarise(words):
        cls, grp, mnem, tags, regs = Counter(), Counter(), Counter(), Counter(), Counter()
        for w, n in words.items():
            c, tg, rg, _b, _s, _co, _fp, _cf, mn = info[w]
            cls[c] += n
            grp[group_of(c)] += n
            mnem[mn] += n
            for t in tg:
                tags[t] += n
            for r in rg:
                regs[r] += n
        return {"samples": sum(words.values()), "distinct_words": len(words), "classes": dict(cls),
                "groups": dict(grp), "mnemonics": dict(mnem.most_common(150)), "tags": dict(tags),
                "regs": dict(regs)}

    res = {
        "tool": "scripts/xjit-coverage-dynamic.py",
        "method": "perf record -e cpu-clock -F 20000 --all-user (software clock; OrbStack's VM has no PMU), "
                  "guest PCs mapped through mmap events to file offsets, words classified with xjit_classify",
        "workloads": {},
        "all": summarise(all_words),
    }
    for name, words in wl_words.items():
        res["workloads"][name] = dict(per_workload[name], **summarise(words))
    tot_dso = Counter()
    for v in per_workload.values():
        tot_dso.update(v["dso"])
    res["all"]["dso"] = dict(tot_dso)
    img = Counter()
    for v in per_workload.values():
        img.update(v["guest_images"])
    res["all"]["guest_images"] = dict(img.most_common(60))
    res["all_excluding_dyld_sim"] = summarise(nodyld_words)
    # Hottest functions of the non-cache guest files (dyld_sim, host libs, executables).
    syms = {}
    funcs = Counter()
    for (hp, off), n in hot.items():
        if hp not in syms:
            lst = []
            try:
                sl = subprocess.run(["xcrun", "llvm-objdump", "--macho", "--arch=arm64", "--section-headers",
                                     hp], capture_output=True, text=True, env=dict(os.environ, DEVELOPER_DIR=DEV)).stdout
                nm = subprocess.run(["xcrun", "nm", "-n", "--arch=arm64", hp], capture_output=True, text=True,
                                    env=dict(os.environ, DEVELOPER_DIR=DEV)).stdout
                fat = fat_offset(hp)
                for ln in nm.splitlines():
                    p = ln.split()
                    if len(p) >= 3 and p[1] in "tT":
                        lst.append((int(p[0], 16), p[2]))
            except Exception:
                fat = 0
            syms[hp] = (lst, fat, text_vm_minus_off(hp))
        lst, fat, delta = syms[hp]
        vm = off - fat + delta
        i = bisect.bisect_right([a for a, _ in lst], vm) - 1
        funcs[os.path.basename(hp) + ":" + (lst[i][1] if i >= 0 else "?")] += n
    res["hot_functions"] = dict(funcs.most_common(25))
    with open(a.out, "w") as f:
        json.dump(res, f, indent=1, sort_keys=True)
    print("wrote", a.out, "guest samples", res["all"]["samples"], file=sys.stderr)


if __name__ == "__main__":
    main()
