#!/usr/bin/env python3
"""Inventory of what a simulator runtime uses from libsystem_kernel,
libsystem_platform and libsystem_pthread (the libraries dyld_sim loads from
the host), for docs/libsystem.md.

Static: every image in the simulator dyld shared cache, its undefined symbols
and the library each resolves to through the cache's re-exports; symbols that
end in one of the three (or that libSystem looks up flat and only these
libraries export) are bound into them.

Dynamic: runs of the traced build (SABLE_LIBSYSTEM_TRACE=1
scripts/build-libsystem.sh) log the first call of each function; each log is
mapped to symbol names with nm.

  python3 scripts/libsystem-inventory.py RUNTIME_ROOT LIBDIR [NAME=LOG ...] > table.md

RUNTIME_ROOT is read in place on the Mac; nothing is copied.
"""
import collections
import importlib.util
import os
import re
import struct
import subprocess
import sys

here = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("symbolize", os.path.join(here, "sim-symbolize.py"))
symbolize = importlib.util.module_from_spec(spec)
spec.loader.exec_module(symbolize)
u32 = symbolize.u32

LIBS = ["kernel", "platform", "pthread"]
HOST = {f"/usr/lib/system/libsystem_{l}.dylib": l for l in LIBS}
LC_LOAD = (0xC, 0x80000018, 0x8000001F, 0x20, 0x80000023)  # LOAD, LOAD_WEAK, REEXPORT, LAZY_LOAD, LOAD_UPWARD


def uleb(b, o):
    r = s = 0
    while True:
        x = b[o]
        o += 1
        r |= (x & 0x7F) << s
        s += 7
        if x < 0x80:
            return r, o


def trie(b):
    """Exports of an export trie (iterative; a damaged trie yields what parses)."""
    out = {}
    stack, seen = [(0, "")], set()
    while stack:
        o, pre = stack.pop()
        if o in seen or o >= len(b):
            continue
        seen.add(o)
        try:
            size, p = uleb(b, o)
            if size:
                flags, q = uleb(b, p)
                if flags & 8:
                    ordinal, q = uleb(b, q)
                    name = b[q:b.index(b"\0", q)].decode(errors="replace")
                    out[pre] = ("reexport", ordinal, name or pre)
                else:
                    out[pre] = ("def",)
            p += size
            n = b[p]
            p += 1
            for _ in range(n):
                e = b.index(b"\0", p)
                label = b[p:e].decode(errors="replace")
                p = e + 1
                child, p = uleb(b, p)
                stack.append((child, pre + label))
        except (IndexError, ValueError):
            continue
    return out


def cache_images(root):
    c = symbolize.Cache(root)
    le = c.linkedit_base()
    import mmap
    maps = [(mmap.mmap(fh.fileno(), 0, prot=mmap.PROT_READ), m) for _, fh, m in c.files]

    def cstr(addr):
        for mm, ms in maps:
            for a, s, off in ms:
                if a <= addr < a + s:
                    o = off + addr - a
                    return mm[o:mm.find(b"\0", o)].decode(errors="replace")
        return ""

    images = {}
    for img in c.images:
        hdr = c.read(img[0], 0x8000)
        deps, reexports, undef, exports = [], [], [], {}
        o = 32
        symtab = None
        for _ in range(u32(hdr, 16)):
            cmd, size = u32(hdr, o), u32(hdr, o + 4)
            if cmd in LC_LOAD:
                name = hdr[o + u32(hdr, o + 8):o + size].split(b"\0")[0].decode()
                deps.append(name)
                if cmd == 0x8000001F:
                    reexports.append(name)
            elif cmd == 2:
                symtab = struct.unpack_from("<4I", hdr, o + 8)
            elif cmd == 0x80000033:
                off, sz = struct.unpack_from("<2I", hdr, o + 8)
                exports = trie(c.read(le + off, sz))
            o += size
        if symtab:
            symoff, nsyms, stroff, _ = symtab
            sb = c.read(le + symoff, nsyms * 16) or b""
            for k in range(len(sb) // 16):
                strx, ntype, _sect, desc = struct.unpack_from("<IBBH", sb, k * 16)
                if (ntype & 0x0E) == 0 and (ntype & 1):
                    ordinal = (desc >> 8) & 0xFF
                    lib = deps[ordinal - 1] if 0 < ordinal <= len(deps) else None
                    undef.append((cstr(le + stroff + strx), lib))
        images[img[2]] = (deps, reexports, undef, exports)
    return images


def resolve(images, lib, sym, depth=0):
    if depth > 24 or lib not in images:
        return None
    deps, reexports, _, exports = images[lib]
    if sym in exports:
        e = exports[sym]
        if e[0] == "def":
            return lib
        if not 0 < e[1] <= len(deps):
            return None
        return resolve(images, deps[e[1] - 1], e[2], depth + 1)
    for r in reexports:
        hit = resolve(images, r, sym, depth + 1)
        if hit:
            return hit
    return None


def exports_of(path):
    out = subprocess.run(["nm", "-gU", path], capture_output=True, text=True).stdout
    return {line.split()[-1]: int(line.split()[0], 16) for line in out.splitlines() if len(line.split()) == 3}


def main():
    root, libdir = sys.argv[1], sys.argv[2]
    runs = [a.split("=", 1) for a in sys.argv[3:]]
    ours = {l: exports_of(os.path.join(libdir, f"libsystem_{l}.dylib")) for l in LIBS}
    images = cache_images(root)
    users = collections.defaultdict(set)
    for img, (_, _, undef, _) in images.items():
        for sym, lib in undef:
            target = resolve(images, lib, sym) if lib else None
            if target in HOST:
                users[(HOST[target], sym)].add(img)
            elif target is None:
                # flat or unresolved in the cache: bound to whichever of the
                # three libraries exports it
                for l in LIBS:
                    if sym in ours[l]:
                        users[(l, sym)].add(img)
    # dynamic: first calls per run, by address
    by_addr = {l: {} for l in LIBS}
    for l in LIBS:
        for sym, addr in ours[l].items():
            by_addr[l].setdefault(addr, sym)
    called = collections.defaultdict(set)
    for name, log in runs:
        for line in open(log, errors="replace"):
            m = re.search(r"sable-libsystem-call (\w+) 0x([0-9a-f]+)", line)
            if m and m.group(1) in by_addr:
                sym = by_addr[m.group(1)].get(int(m.group(2), 16))
                if sym:
                    called[(m.group(1), sym)].add(name)
    names = [n for n, _ in runs]
    keys = sorted(set(users) | set(called))
    print("| library | symbol | cache images binding it | " + " | ".join(names) + " |")
    print("|---|---|---|" + "---|" * len(names))
    for l, sym in keys:
        marks = " | ".join("x" if n in called[(l, sym)] else "" for n in names)
        missing = "" if sym in ours[l] else " **(not exported)**"
        print(f"| {l} | `{sym}`{missing} | {len(users[(l, sym)])} | {marks} |")
    counts = collections.Counter(l for l, _ in users)
    ran = collections.Counter(l for (l, _), v in called.items() if v)
    print()
    print("Totals: " + ", ".join(f"{l} {counts[l]} bound / {ran[l]} called" for l in LIBS))


if __name__ == "__main__":
    main()
