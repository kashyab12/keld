#!/usr/bin/env python3
"""Compare two PNG screenshots without third-party modules.

usage: png-diff.py A.png B.png [DIFF.png] [--tolerance N]

Prints JSON: size, differing pixel count and fraction (a pixel differs when
any channel differs by more than the tolerance, default 8), and writes a diff
image (B dimmed, differing pixels red) when DIFF.png is given.
"""
import json
import struct
import sys
import zlib


def read_png(path):
    data = open(path, "rb").read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise SystemExit(f"{path}: not a PNG")
    pos, idat, width = 8, b"", None
    while pos < len(data):
        (length,) = struct.unpack(">I", data[pos : pos + 4])
        kind = data[pos + 4 : pos + 8]
        body = data[pos + 8 : pos + 8 + length]
        pos += 12 + length
        if kind == b"IHDR":
            width, height, depth, ctype, _, _, interlace = struct.unpack(">IIBBBBB", body)
            if depth != 8 or interlace != 0 or ctype not in (2, 6):
                raise SystemExit(f"{path}: only 8-bit RGB/RGBA non-interlaced PNGs are supported")
            bpp = 4 if ctype == 6 else 3
        elif kind == b"IDAT":
            idat += body
        elif kind == b"IEND":
            break
    raw = zlib.decompress(idat)
    stride = width * bpp
    out = bytearray(width * height * 3)
    prev = bytearray(stride)
    i = 0
    for y in range(height):
        f = raw[i]
        line = bytearray(raw[i + 1 : i + 1 + stride])
        i += 1 + stride
        if f == 1:
            for x in range(bpp, stride):
                line[x] = (line[x] + line[x - bpp]) & 255
        elif f == 2:
            for x in range(stride):
                line[x] = (line[x] + prev[x]) & 255
        elif f == 3:
            for x in range(stride):
                left = line[x - bpp] if x >= bpp else 0
                line[x] = (line[x] + ((left + prev[x]) >> 1)) & 255
        elif f == 4:
            for x in range(stride):
                a = line[x - bpp] if x >= bpp else 0
                b = prev[x]
                c = prev[x - bpp] if x >= bpp else 0
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                pred = a if pa <= pb and pa <= pc else (b if pb <= pc else c)
                line[x] = (line[x] + pred) & 255
        prev = line
        o = y * width * 3
        if bpp == 3:
            out[o : o + width * 3] = line
        else:
            for x in range(width):
                out[o + 3 * x : o + 3 * x + 3] = line[4 * x : 4 * x + 3]
    return width, height, out


def write_png(path, width, height, rgb):
    raw = bytearray()
    for y in range(height):
        raw.append(0)
        raw += rgb[y * width * 3 : (y + 1) * width * 3]

    def chunk(kind, body):
        c = struct.pack(">I", len(body)) + kind + body
        return c + struct.pack(">I", zlib.crc32(kind + body) & 0xFFFFFFFF)

    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
    png += chunk(b"IDAT", zlib.compress(bytes(raw), 6)) + chunk(b"IEND", b"")
    open(path, "wb").write(png)


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    tol = 8
    if "--tolerance" in sys.argv:
        tol = int(sys.argv[sys.argv.index("--tolerance") + 1])
        args = [a for a in args if a != str(tol)]
    a, b = args[0], args[1]
    wa, ha, pa = read_png(a)
    wb, hb, pb = read_png(b)
    if (wa, ha) != (wb, hb):
        print(json.dumps({"a": a, "b": b, "error": f"size differs: {wa}x{ha} vs {wb}x{hb}"}))
        return 1
    diff = 0
    img = bytearray(len(pb)) if len(args) > 2 else None
    for i in range(0, len(pa), 3):
        d = max(abs(pa[i] - pb[i]), abs(pa[i + 1] - pb[i + 1]), abs(pa[i + 2] - pb[i + 2]))
        if d > tol:
            diff += 1
            if img is not None:
                img[i : i + 3] = b"\xff\x00\x00"
        elif img is not None:
            img[i] = 128 + pb[i] // 2
            img[i + 1] = 128 + pb[i + 1] // 2
            img[i + 2] = 128 + pb[i + 2] // 2
    if img is not None:
        write_png(args[2], wa, ha, img)
    total = wa * ha
    print(json.dumps({"a": a, "b": b, "width": wa, "height": ha, "differing_pixels": diff,
                      "fraction": round(diff / total, 6), "tolerance": tol}))
    return 0


if __name__ == "__main__":
    sys.exit(main())
