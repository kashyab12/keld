#!/usr/bin/env python3
"""Frame utilities for Sable's CPU frames (no third-party packages).

  frame-tool.py png FRAME.bgra W H OUT.png        BGRA8 premultiplied -> PNG (sRGB)
  frame-tool.py diff A.png B.png [DIFF.png] [--rows=Y0:Y1]   per-pixel comparison of two PNGs
  frame-tool.py ring RING_FILE OUT_DIR            dump every slot of a frame ring

PNG decoding supports 8-bit RGB/RGBA (what simctl screenshots and this tool
write). `diff` reports the share of identical pixels, the mean and max
per-channel absolute difference and the share within +-2 and +-8.
"""
import struct
import sys
import zlib


def write_png(path, w, h, rgba):
    raw = b"".join(b"\0" + rgba[y * w * 4:(y + 1) * w * 4] for y in range(h))
    def chunk(t, d):
        c = struct.pack(">I", len(d)) + t + d
        return c + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0))
    # sRGB chunk: rendering intent perceptual
    png += chunk(b"sRGB", b"\0") + chunk(b"IDAT", zlib.compress(raw, 6)) + chunk(b"IEND", b"")
    open(path, "wb").write(png)


def bgra_to_rgba(b):
    out = bytearray(len(b))
    out[0::4], out[1::4], out[2::4], out[3::4] = b[2::4], b[1::4], b[0::4], b[3::4]
    # premultiplied -> straight alpha
    for i in range(3, len(out), 4):
        a = out[i]
        if a not in (0, 255):
            for k in (1, 2, 3):
                out[i - k] = min(255, out[i - k] * 255 // a)
    return bytes(out)


def read_png(path):
    d = open(path, "rb").read()
    assert d[:8] == b"\x89PNG\r\n\x1a\n", path
    o, idat, info = 8, b"", None
    while o < len(d):
        n, t = struct.unpack(">I4s", d[o:o + 8])
        body = d[o + 8:o + 8 + n]
        if t == b"IHDR":
            info = struct.unpack(">IIBBBBB", body)
        elif t == b"IDAT":
            idat += body
        o += 12 + n
    w, h, depth, ctype = info[0], info[1], info[2], info[3]
    assert depth == 8 and ctype in (2, 6), f"unsupported PNG {info}"
    bpp = 4 if ctype == 6 else 3
    raw = zlib.decompress(idat)
    stride = w * bpp
    rows, prev = [], bytearray(stride)
    i = 0
    for _ in range(h):
        f = raw[i]
        line = bytearray(raw[i + 1:i + 1 + stride])
        i += 1 + stride
        for x in range(stride):
            a = line[x - bpp] if x >= bpp else 0
            b = prev[x]
            c = prev[x - bpp] if x >= bpp else 0
            if f == 1:
                line[x] = (line[x] + a) & 255
            elif f == 2:
                line[x] = (line[x] + b) & 255
            elif f == 3:
                line[x] = (line[x] + (a + b) // 2) & 255
            elif f == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                line[x] = (line[x] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        rows.append(bytes(line))
        prev = line
    px = b"".join(rows)
    if bpp == 3:
        px = b"".join(px[k:k + 3] + b"\xff" for k in range(0, len(px), 3))
    return w, h, px


def diff(a, b, out=None, y0=0, y1=None):
    wa, ha, pa = read_png(a)
    wb, hb, pb = read_png(b)
    if (wa, ha) != (wb, hb):
        print(f"size differs: {wa}x{ha} vs {wb}x{hb}")
        return 2
    y1 = ha if y1 is None else y1
    n = wa * (y1 - y0)
    same = within2 = within8 = 0
    total = 0
    mx = 0
    dimg = bytearray(n * 4) if out else None
    for p in range(wa * y0, wa * y1):
        o = p * 4
        d = max(abs(pa[o + k] - pb[o + k]) for k in range(3))
        total += sum(abs(pa[o + k] - pb[o + k]) for k in range(3))
        mx = max(mx, d)
        same += d == 0
        within2 += d <= 2
        within8 += d <= 8
        if dimg is not None:
            v = min(255, d * 8)
            dimg[o:o + 4] = bytes((v, 0 if d else 0, 0, 255)) if d else bytes((pa[o] // 4, pa[o + 1] // 4, pa[o + 2] // 4, 255))
    print(f"{wa}x{ha} rows {y0}..{y1}: identical {same / n:.4%}, within 2 {within2 / n:.4%}, within 8 {within8 / n:.4%}, "
          f"mean abs diff {total / (3 * n):.4f}/255, max {mx}")
    if out:
        write_png(out, wa, ha, bytes(dimg))
    return 0


def main():
    cmd = sys.argv[1]
    if cmd == "png":
        b = open(sys.argv[2], "rb").read()
        w, h = int(sys.argv[3]), int(sys.argv[4])
        write_png(sys.argv[5], w, h, bgra_to_rgba(b))
    elif cmd == "diff":
        rows = [a for a in sys.argv[4:] if a.startswith("--rows=")]
        rest = [a for a in sys.argv[4:] if not a.startswith("--rows=")]
        y0, y1 = (map(int, rows[0][7:].split(":")) if rows else (0, None))
        sys.exit(diff(sys.argv[2], sys.argv[3], rest[0] if rest else None, y0, y1))
    elif cmd == "ring":
        d = open(sys.argv[2], "rb").read()
        assert d[:8] == b"SABLRING"
        _v, w, h, stride, slots = struct.unpack_from("<5I", d, 8)
        for k in range(slots):
            n = struct.unpack_from("<Q", d, 64 + 8 * k)[0]
            if n:
                at = 4096 + k * stride * h
                write_png(f"{sys.argv[3]}/frame{n:04d}.png", w, h, bgra_to_rgba(d[at:at + stride * h]))
                print(f"slot {k}: frame {n}")


if __name__ == "__main__":
    main()
