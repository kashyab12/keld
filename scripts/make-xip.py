#!/usr/bin/env python3
"""Pack a directory tree as a .xip in the format Xcode ships: a xar archive
whose Content member is a pbzx stream (16 MiB XZ chunks) of an odc cpio
archive, plus a Metadata member. The result is unsigned (Sable does not check
Apple's signature). For testing `sable runtime import X.xip` / `sable sdk
import X.xip` without downloading Xcode; keep the output out of the repository.

  scripts/make-xip.py OUT.xip ROOT_DIR=ARCHIVE_PREFIX [ROOT_DIR=ARCHIVE_PREFIX ...]

Each ROOT_DIR's files appear in the archive under ARCHIVE_PREFIX, for example
"/path/iOS 27.2.simruntime=Xcode.app/Contents/Developer/Platforms/iPhoneOS.platform/Library/Developer/CoreSimulator/Profiles/Runtimes/iOS 27.2.simruntime".
"""
import concurrent.futures as cf
import lzma
import os
import stat
import struct
import sys
import tempfile
import zlib

CHUNK = 16 << 20


def odc_header(name, st, size):
    name_b = name.encode() + b"\0"
    mode = st.st_mode & 0o177777
    h = "070707%06o%06o%06o%06o%06o%06o%06o%011o%06o%011o" % (
        st.st_dev & 0o777777, st.st_ino & 0o777777, mode, 0, 0, 1, 0,
        int(st.st_mtime) & 0o77777777777, len(name_b), size)
    return h.encode() + name_b


def cpio_stream(roots):
    """Yield the cpio archive as bytes pieces."""
    seen_dirs = set()
    for root, prefix in roots:
        parts = prefix.strip("/").split("/")
        for i in range(1, len(parts)):
            d = "/".join(parts[:i])
            if d not in seen_dirs:
                seen_dirs.add(d)
                yield odc_header("./" + d, os.stat(root), 0)
        for dirpath, dirnames, filenames in os.walk(root):
            dirnames.sort()
            rel = os.path.relpath(dirpath, root)
            arc_dir = prefix if rel == "." else prefix + "/" + rel
            st = os.lstat(dirpath)
            yield odc_header("./" + arc_dir, st, 0)
            for n in sorted(filenames) + [d for d in dirnames if os.path.islink(os.path.join(dirpath, d))]:
                p = os.path.join(dirpath, n)
                st = os.lstat(p)
                name = "./" + arc_dir + "/" + n
                if stat.S_ISLNK(st.st_mode):
                    target = os.readlink(p).encode()
                    yield odc_header(name, st, len(target)) + target
                elif stat.S_ISREG(st.st_mode):
                    yield odc_header(name, st, st.st_size)
                    with open(p, "rb") as f:
                        while True:
                            b = f.read(CHUNK)
                            if not b:
                                break
                            yield b
    yield odc_header("TRAILER!!!", os.stat("/"), 0)


def chunks(stream):
    buf = bytearray()
    for piece in stream:
        buf += piece
        while len(buf) >= CHUNK:
            yield bytes(buf[:CHUNK])
            del buf[:CHUNK]
    if buf:
        yield bytes(buf)


def compress(chunk):
    return lzma.compress(chunk, format=lzma.FORMAT_XZ, preset=0)


def main():
    out, specs = sys.argv[1], sys.argv[2:]
    roots = []
    for s in specs:
        root, prefix = s.split("=", 1)
        roots.append((root, prefix))
    content = tempfile.NamedTemporaryFile(dir=os.path.dirname(os.path.abspath(out)), delete=False)
    content.write(b"pbzx" + struct.pack(">Q", CHUNK))
    with cf.ProcessPoolExecutor() as pool:
        pending = []
        total = 0
        for c in chunks(cpio_stream(roots)):
            pending.append((len(c), pool.submit(compress, c)))
            if len(pending) >= 64:
                for n, fut in pending:
                    z = fut.result()
                    content.write(struct.pack(">QQ", 1 << 24, len(z)) + z)
                    total += n
                pending = []
                print(f"  {total >> 20} MiB", file=sys.stderr)
        for i, (n, fut) in enumerate(pending):
            z = fut.result()
            content.write(struct.pack(">QQ", 1 << 24, len(z)) + z)
            total += n
    # The last chunk header's flags must clear bit 24: rewrite it.
    content.flush()
    size = content.tell()
    # Walk back to the last chunk header by re-reading the chain.
    with open(content.name, "r+b") as f:
        f.seek(12)
        last = None
        while f.tell() < size:
            at = f.tell()
            flags, n = struct.unpack(">QQ", f.read(16))
            last = at
            f.seek(n, 1)
        if last is not None:
            f.seek(last)
            f.write(struct.pack(">Q", 0))
    content.close()
    metadata = b"<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>Version</key><integer>1</integer></dict></plist>"
    meta_off = size
    toc = (
        '<?xml version="1.0" encoding="UTF-8"?><xar><toc>'
        '<file id="1"><data><length>%d</length><offset>0</offset><size>%d</size>'
        '<encoding style="application/octet-stream"/></data><type>file</type><name>Content</name></file>'
        '<file id="2"><data><length>%d</length><offset>%d</offset><size>%d</size>'
        '<encoding style="application/octet-stream"/></data><type>file</type><name>Metadata</name></file>'
        '</toc></xar>' % (size, size, len(metadata), meta_off, len(metadata))
    ).encode()
    ztoc = zlib.compress(toc)
    with open(out, "wb") as f:
        f.write(b"xar!" + struct.pack(">HHQQI", 28, 1, len(ztoc), len(toc), 0))
        f.write(ztoc)
        with open(content.name, "rb") as c:
            while True:
                b = c.read(1 << 24)
                if not b:
                    break
                f.write(b)
        f.write(metadata)
    os.unlink(content.name)
    print(f"{out}: {os.path.getsize(out) >> 20} MiB", file=sys.stderr)


if __name__ == "__main__":
    main()
