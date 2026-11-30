"""Minimal read-only dyld shared cache reader (stdlib only).

Used by scripts/xjit-coverage.py. Reads the main cache file plus its
numbered subcaches (".01", ".02", ...), the mapping tables of each, the
image list of the main file and, per image, the Mach-O LC_SEGMENT_64
sections. Nothing is written; callers get (vmaddr, bytes) for sections.
"""

import mmap
import os
import re
import struct


class DyldCache:
    def __init__(self, path):
        self.path = path
        self.files = []  # (name, mmap)
        self.maps = []  # (vmaddr, size, fileoff, file_index, initprot)
        base = os.path.basename(path)
        d = os.path.dirname(path)
        names = [path]
        for n in sorted(os.listdir(d)):
            if re.fullmatch(re.escape(base) + r"\.\d+", n):
                names.append(os.path.join(d, n))
        for i, n in enumerate(names):
            f = open(n, "rb")
            m = mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ)
            self.files.append((n, m))
            if m[:4] != b"dyld":
                raise ValueError("not a dyld cache: " + n)
            moff, mcnt = struct.unpack_from("<II", m, 0x10)
            for j in range(mcnt):
                addr, size, foff, maxp, initp = struct.unpack_from("<QQQII", m, moff + 32 * j)
                self.maps.append((addr, size, foff, i, initp))
        self.maps.sort()
        m = self.files[0][1]
        moff = struct.unpack_from("<I", m, 0x10)[0]
        if moff > 0x1C4:
            ioff, icnt = struct.unpack_from("<II", m, 0x1C0)
        else:
            ioff, icnt = struct.unpack_from("<II", m, 0x18)
        self.images = []
        for j in range(icnt):
            addr, _mt, _ino, poff = struct.unpack_from("<QQQI", m, ioff + 32 * j)
            end = m.find(b"\0", poff)
            self.images.append((m[poff:end].decode(), addr))

    def locate(self, addr):
        for a, size, foff, fi, _p in self.maps:
            if a <= addr < a + size:
                return fi, foff + (addr - a), a + size - addr
        return None

    def read(self, addr, n):
        loc = self.locate(addr)
        if loc is None:
            raise KeyError(hex(addr))
        fi, off, avail = loc
        if n > avail:
            raise ValueError("read crosses mapping at %#x" % addr)
        return self.files[fi][1][off:off + n]

    def is_exec(self, addr):
        for a, size, _f, _fi, p in self.maps:
            if a <= addr < a + size:
                return bool(p & 4)
        return False

    def sections(self, addr):
        """Return [(segname, sectname, vmaddr, size, flags)] of the image at addr."""
        hdr = self.read(addr, 32)
        magic, _ct, _st, _ft, ncmds, sizeofcmds = struct.unpack_from("<IiiIII", hdr, 0)
        if magic != 0xFEEDFACF:
            raise ValueError("bad mach-o magic at %#x" % addr)
        cmds = self.read(addr + 32, sizeofcmds)
        out = []
        off = 0
        for _ in range(ncmds):
            cmd, csize = struct.unpack_from("<II", cmds, off)
            if cmd == 0x19:  # LC_SEGMENT_64
                segname = cmds[off + 8:off + 24].rstrip(b"\0").decode()
                nsects = struct.unpack_from("<I", cmds, off + 64)[0]
                so = off + 72
                for _s in range(nsects):
                    sect = cmds[so:so + 16].rstrip(b"\0").decode()
                    seg = cmds[so + 16:so + 32].rstrip(b"\0").decode()
                    saddr, ssize = struct.unpack_from("<QQ", cmds, so + 32)
                    flags = struct.unpack_from("<I", cmds, so + 64)[0]
                    out.append((seg or segname, sect, saddr, ssize, flags))
                    so += 80
            off += csize
        return out

    def text(self, addr):
        for seg, sect, saddr, ssize, _fl in self.sections(addr):
            if seg == "__TEXT" and sect == "__text":
                return saddr, self.read(saddr, ssize)
        return None, b""
