#!/usr/bin/env python3
"""Symbolicate addresses in an iOS Simulator dyld shared cache (unslid, as the
cache's own .map lists them). Reads the runtime installed on this Mac; nothing
is copied anywhere.

  python3 scripts/sim-symbolize.py RUNTIME_ROOT 0x1c012afec 0x1e673ffb8 ...
  sable ... 2>&1 | python3 scripts/sim-symbolize.py RUNTIME_ROOT -   (rewrites a Sable trace)
"""
import bisect
import glob
import os
import re
import struct
import sys

def u32(b, o):
    return struct.unpack_from("<I", b, o)[0]

def u64(b, o):
    return struct.unpack_from("<Q", b, o)[0]

def runtime_build(root):
    import plistlib
    with open(os.path.join(root, "System/Library/CoreServices/SystemVersion.plist"), "rb") as f:
        return plistlib.load(f)["ProductBuildVersion"]


class Cache:
    def __init__(self, root):
        d = os.path.join(root, "System/Library/Caches/com.apple.dyld")
        if not os.path.exists(os.path.join(d, "dyld_sim_shared_cache_arm64")):
            # iOS 26 and earlier: the cache CoreSimulator built on this Mac
            d = os.environ.get("SABLE_SIM_DYLD_CACHE") or (sorted(glob.glob(
                "/Library/Developer/CoreSimulator/Caches/dyld/*/*." + runtime_build(root))) or [d])[-1]
        self.files = []  # (path, fh, mappings[(addr,size,fileoff)])
        for p in sorted(glob.glob(os.path.join(d, "dyld_sim_shared_cache_arm64*"))):
            if p.endswith((".map", ".atlas")):
                continue
            fh = open(p, "rb")
            hdr = fh.read(0x200)
            moff, mcnt = u32(hdr, 0x10), u32(hdr, 0x14)
            fh.seek(moff)
            mb = fh.read(32 * mcnt)
            maps = [(u64(mb, i * 32), u64(mb, i * 32 + 8), u64(mb, i * 32 + 16)) for i in range(mcnt)]
            self.files.append((p, fh, maps))
        self.images = []  # (text_start, text_end, path)
        cur = None
        for line in open(os.path.join(d, "dyld_sim_shared_cache_arm64.map"), errors="replace"):
            if line.startswith("/"):
                cur = line.strip()
            m = re.match(r"\s+__TEXT 0x([0-9A-F]+) -> 0x([0-9A-F]+)", line)
            if m and cur:
                self.images.append((int(m.group(1), 16), int(m.group(2), 16), cur))
        self.images.sort()
        self.starts = [i[0] for i in self.images]
        self.syms = {}

    def read(self, addr, n):
        for _, fh, maps in self.files:
            for a, s, off in maps:
                if a <= addr < a + s:
                    fh.seek(off + addr - a)
                    return fh.read(n)
        return None

    def image(self, addr):
        i = bisect.bisect_right(self.starts, addr) - 1
        if i >= 0 and self.images[i][0] <= addr < self.images[i][1]:
            return self.images[i]
        return None

    def symbols(self, img):
        if img[2] in self.syms:
            return self.syms[img[2]]
        base = img[0]
        hdr = self.read(base, 0x8000)
        ncmds = u32(hdr, 16)
        o = 32
        out = []
        for _ in range(ncmds):
            cmd, size = u32(hdr, o), u32(hdr, o + 4)
            if cmd == 2:  # LC_SYMTAB: offsets are relative to the cache's linkedit
                symoff, nsyms, stroff, strsize = u32(hdr, o + 8), u32(hdr, o + 12), u32(hdr, o + 16), u32(hdr, o + 20)
                le = self.linkedit_base()
                sb = self.read(le + symoff, nsyms * 16) or b""
                st = self.read(le + stroff, strsize) or b""
                for k in range(len(sb) // 16):
                    strx, ntype, sect = struct.unpack_from("<IBB", sb, k * 16)
                    val = u64(sb, k * 16 + 8)
                    if ntype & 0xE0 or sect == 0 or val == 0:
                        continue
                    end = st.find(b"\0", strx)
                    out.append((val, st[strx:end].decode(errors="replace")))
            o += size
        out.sort()
        self.syms[img[2]] = out
        return out

    def linkedit_base(self):
        # file offsets in LC_SYMTAB are relative to the start of the file that
        # holds __LINKEDIT; for split caches that is the mapping whose address
        # is the LINKEDIT segment start in the .map
        if not hasattr(self, "_le"):
            le = None
            for line in open(os.path.join(os.path.dirname(self.files[0][0]), "dyld_sim_shared_cache_arm64.map"), errors="replace"):
                m = re.match(r"\s+__LINKEDIT 0x([0-9A-F]+)", line)
                if m:
                    le = int(m.group(1), 16)
                    break
            # find the file mapping containing it and back out to that file's offset 0
            for _, fh, maps in self.files:
                for a, s, off in maps:
                    if a <= le < a + s:
                        self._le = a - off
            self._le = getattr(self, "_le", 0)
        return self._le

    def lookup(self, addr):
        img = self.image(addr)
        if not img:
            return None
        name = img[2].rsplit("/", 1)[-1]
        syms = self.symbols(img)
        i = bisect.bisect_right([s[0] for s in syms], addr) - 1
        if i >= 0:
            return f"{name}`{syms[i][1]}+{addr - syms[i][0]:#x}"
        return f"{name}+{addr - img[0]:#x}"

def disassemble(c, addr, n):
    """Disassemble with GNU objdump from the arm64 dev container (no host copy is kept)."""
    import subprocess
    import tempfile
    data = c.read(addr, n * 4)
    with tempfile.TemporaryDirectory() as d:
        open(os.path.join(d, "code.bin"), "wb").write(data)
        out = subprocess.run(["docker", "run", "--rm", "--platform", "linux/arm64", "-v", f"{d}:/d:ro",
                              os.environ.get("SABLE_DEV_IMAGE", "sable-arm-dev:latest"), "objdump", "-D", "-b",
                              "binary", "-m", "aarch64", f"--adjust-vma={addr:#x}", "/d/code.bin"],
                             capture_output=True, text=True).stdout
    for line in out.splitlines():
        m = re.match(r"\s*([0-9a-f]+):\s+[0-9a-f]{8}\s+(.*)", line)
        if m:
            a = int(m.group(1), 16)
            ins = re.sub(r"0x([0-9a-f]{9,})", lambda k: f"{k.group(0)}[{c.lookup(int(k.group(1), 16)) or ''}]", m.group(2))
            print(f"{a:#x} {c.lookup(a) or '':<48} {ins}")

def cfstring(c, a):
    d = c.read(a, 32)
    if not d:
        return None
    _isa, _fl, ptr, ln = struct.unpack("<QQQQ", d)
    p = ptr & 0xFFFFFFFFF
    if p < 0x100000000:
        p += 0x1C0000000
    s = c.read(p, min(ln, 400)) if 0 < ln < 4096 else None
    return s.decode(errors="replace") if s else None


def assertion(c, pc):
    """Print the NSString/C-string literals a (cold) assertion path loads."""
    img = c.image(pc)
    syms = c.symbols(img)
    start = max(a for a, _ in syms if a <= pc)
    code = c.read(start, pc - start + 8)
    regs = {}
    for i in range(0, len(code) - 3, 4):
        w = struct.unpack_from("<I", code, i)[0]
        a = start + i
        if (w & 0x9F000000) == 0x90000000:  # adrp
            rd = w & 31
            imm = ((w >> 29) & 3) | (((w >> 5) & 0x7FFFF) << 2)
            if imm & (1 << 20):
                imm -= 1 << 21
            regs[rd] = (a & ~0xFFF) + (imm << 12)
        elif (w & 0xFFC00000) == 0x91000000:  # add imm
            rd, rn, imm = w & 31, (w >> 5) & 31, (w >> 10) & 0xFFF
            if rn in regs:
                t = regs[rn] + imm
                cf = cfstring(c, t)
                raw = c.read(t, 200)
                cstr = raw.split(b"\0")[0].decode(errors="replace") if raw else ""
                print(f"  x{rd} = {t:#x}: {cf!r} / {cstr[:160]!r}")
                regs[rd] = t


def main():
    root = sys.argv[1]
    c = Cache(root)
    if sys.argv[2] == "--assert":
        for a in sys.argv[3:]:
            print(a, c.lookup(int(a, 16)))
            assertion(c, int(a, 16))
        return
    if sys.argv[2] == "--dis":
        disassemble(c, int(sys.argv[3], 16), int(sys.argv[4]) if len(sys.argv) > 4 else 40)
        return
    if sys.argv[2:] == ["-"]:
        pat = re.compile(r"0x([0-9a-f]{9,})")
        for line in sys.stdin:
            def sub(m):
                a = int(m.group(1), 16)
                s = c.lookup(a)
                return f"{m.group(0)}[{s}]" if s else m.group(0)
            sys.stdout.write(pat.sub(sub, line))
        return
    for a in sys.argv[2:]:
        print(a, c.lookup(int(a, 16)))

if __name__ == "__main__":
    main()
