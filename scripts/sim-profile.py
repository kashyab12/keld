#!/usr/bin/env python3
"""Summarize a SABLE_PROFILE sample file (darwin/prof.rs).

  scripts/sim-profile.py RUNTIME_ROOT PROFILE [--top N]

Each sample is 1 ms of one thread's CPU time: `G ADDR (image+off)` in guest
code, `K X16 ADDR (...)` inside a Sable call made from ADDR, `H` on a host
thread. Prints totals, the top images, the top guest functions (symbolized
from the simulator cache with sim-symbolize.py) and the top Sable calls.
"""
import collections
import importlib.util
import os
import re
import sys

here = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("simsym", os.path.join(here, "sim-symbolize.py"))
simsym = importlib.util.module_from_spec(spec)
spec.loader.exec_module(simsym)
sys.path.insert(0, here)


def call_name(x16):
    if x16 >= 0x0AB20000:
        return f"agent {x16 - 0x0AB20000}"
    if x16 >= 0x0AB10000:
        return f"helper {x16 - 0x0AB10000}"
    if x16 < 0:
        return f"mach {x16}"
    return f"bsd {x16}"


def macho_symbols(path):
    """(file offset, name) of a thin arm64 Mach-O's defined symbols (vmaddr - __TEXT vmaddr)."""
    import struct
    b = open(path, "rb").read()
    ncmds = struct.unpack_from("<I", b, 16)[0]
    o, text, out = 32, 0, []
    for _ in range(ncmds):
        cmd, size = struct.unpack_from("<II", b, o)
        if cmd == 0x19 and b[o + 8:o + 14] == b"__TEXT":
            text = struct.unpack_from("<Q", b, o + 24)[0]
        if cmd == 2:
            symoff, nsyms, stroff, _ = struct.unpack_from("<IIII", b, o + 8)
            for k in range(nsyms):
                strx, ntype, sect = struct.unpack_from("<IBB", b, symoff + k * 16)
                val = struct.unpack_from("<Q", b, symoff + k * 16 + 8)[0]
                if ntype & 0xE0 or sect == 0:
                    continue
                end = b.index(b"\0", stroff + strx)
                out.append((val, b[stroff + strx:end].decode(errors="replace")))
        o += size
    return sorted((v - text, n) for v, n in out)


def main():
    root, path = sys.argv[1], sys.argv[2]
    top = int(sys.argv[sys.argv.index("--top") + 1]) if "--top" in sys.argv else 25
    c = simsym.Cache(root)
    images = collections.Counter()
    funcs = collections.Counter()
    calls = collections.Counter()
    kinds = collections.Counter()
    header = ""
    dyld_syms = macho_symbols(os.path.join(root, "usr/lib/dyld_sim"))
    dyld_starts = [v for v, _ in dyld_syms]
    import bisect
    addr_re = re.compile(r"(0x[0-9a-f]+)(?: \(([^+]+)\+(0x[0-9a-f]+)\))?")

    def name(desc):
        m = addr_re.match(desc.strip())
        if not m:
            return "?", "?"
        addr = int(m.group(1), 16)
        img = m.group(2) or "?"
        if "shared_cache" in img:
            sym = c.lookup(addr) or img
            return sym.split("`")[0], re.sub(r"\+0x[0-9a-f]+$", "", sym)
        if img == "dyld_sim" and dyld_syms:
            i = bisect.bisect_right(dyld_starts, int(m.group(3), 16)) - 1
            return img, "dyld_sim`" + (dyld_syms[i][1] if i >= 0 else "?")
        return img, img

    callers_of = sys.argv[sys.argv.index("--callers") + 1] if "--callers" in sys.argv else None
    chains = collections.Counter()
    inclusive = collections.Counter()
    for line in open(path):
        if line.startswith("#"):
            header = line.strip()
            continue
        kind, _, rest = line.rstrip("\n").partition(" ")
        kinds[kind] += 1
        if kind == "H":
            continue
        frames = rest.split(" | ")
        if kind == "K":
            x16, _, frames[0] = frames[0].partition(" ")
            calls[call_name(int(x16))] += 1
            leaf = ("sable", "call " + call_name(int(x16)))
            names = [leaf] + [name(f) for f in frames]
        else:
            names = [name(f) for f in frames]
            images[names[0][0]] += 1
            funcs[names[0][1]] += 1
        for fn in set(n[1] for n in names):
            inclusive[fn] += 1
        if callers_of and callers_of in names[0][1]:
            chains[" <- ".join(n[1].split("`")[-1][:60] for n in names[1:6])] += 1
    total = sum(kinds.values())
    print(header)
    print(f"samples (1 ms CPU each): {total}: guest {kinds['G']}, in Sable calls {kinds['K']}, host threads {kinds['H']}")
    sections = [("images", images), ("guest functions (self)", funcs),
                ("functions (inclusive, within 8 frames)", inclusive), ("Sable calls", calls)]
    if callers_of:
        sections.append((f"callers of {callers_of}", chains))
    for title, ctr in sections:
        print(f"\ntop {title}:")
        for k, v in ctr.most_common(top):
            print(f"  {v:6d} {100 * v / max(total, 1):5.1f}%  {k}")


if __name__ == "__main__":
    main()
