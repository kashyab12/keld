#!/usr/bin/env python3
"""Compose a square grid MP4 (10x10 for 100, 20x20 for 400, ...) from the frames a fleet run's instances actually wrote.

Input is `fleet.py run --thumbs` output: per instance, every presented frame as a
strided 1/5 sample of Sable's own BGRA bytes (no re-rendering), with the time the
driver saw it land. Each output frame at time t shows, per cell, the newest frame
that instance had delivered by t, so playback is real time. The caption carries
the run's measured per-second fps and host CPU.

  python3 compose.py RESULTS_DIR OUT.mp4 --instance-type c7i.16xlarge
"""
import argparse
import bisect
import json
import math
import platform
from pathlib import Path
import struct
import subprocess
import zlib

import numpy as np
from PIL import Image, ImageDraw, ImageFont

W, H, STEP = 390, 844, 5
TW, TH = -(-W // STEP), -(-H // STEP)  # 78 x 169
FPS = 30
CANVAS_W, CANVAS_H = 1080, 1920
GAP = 4
FONT = '/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf'
FONT_BOLD = '/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf'
MONO = '/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf'


def load(path):
    frames = []
    data = path.read_bytes()
    i = 0
    while i < len(data):
        t, n, size = struct.unpack_from('<qII', data, i)
        i += 16
        frames.append((t, n, data[i:i + size]))  # kept compressed; decoded when shown
        i += size
    return frames


def decode(blob):
    px = np.frombuffer(zlib.decompress(blob), np.uint8).reshape(TH, TW, 4)
    return px[:, :, [2, 1, 0]].copy()  # BGRA -> RGB


def fit(text, path, width, start):
    size = start
    while size > 8:
        f = ImageFont.truetype(path, size)
        if f.getlength(text) <= width:
            return f
        size -= 1
    return ImageFont.truetype(path, 8)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('results', type=Path)
    p.add_argument('out', type=Path)
    p.add_argument('--instance-type', required=True)
    p.add_argument('--seconds', type=float, default=None, help='length (default: the whole measured run)')
    o = p.parse_args()
    summary = json.loads((o.results / 'summary.json').read_text())
    timeline = json.loads((o.results / 'timeline.json').read_text())
    n = summary['n']
    cols = math.isqrt(n)
    assert cols * cols == n, 'N must be a perfect square for the grid'
    cells = [load(o.results / f'thumbs-{i:03d}.bin') for i in range(n)]
    # thumbs.bin stamps are absolute monotonic ns; timeline arrivals are relative to
    # tap start (t0). Recover t0 from a frame present in both, so captions, phases
    # and CPU samples line up with the frames.
    rel = {fn: t for t, fn in timeline['arrivals']['0']}
    offset = next(t - rel[fn] for t, fn, _ in cells[0] if fn in rel)
    assert all(t - offset == rel[fn] for t, fn, _ in cells[0] if fn in rel), 'inconsistent thumb timestamps'
    cells = [[(t - offset, fn, px) for t, fn, px in c] for c in cells]
    times = [[f[0] for f in c] for c in cells]
    t_start = min(c[0][0] for c in cells)  # first frame 1 (relative to tap start; negative)
    t_start = max(t_start, -int(0.5e9))
    end = max(c[-1][0] for c in cells)
    if o.seconds:
        end = min(end, t_start + int(o.seconds * 1e9))
    header = f'{n} Sable instances of the FirstFrame UIKit test app, one {o.instance_type}, no GPU, frames produced by guest code'
    engine = {'jit': 'JIT', 'interp': 'interpreter', 'native': 'native ARM64'}[summary['engine']]
    present = 'shared-memory frame ring' if summary.get('present') == 'ring' else 'frame files'
    sub = (f'One tiny test app, not general iOS app support. These are not iPhones. '
           f'Each cell: one sable process, {engine}, {platform.machine()} Linux, {present}.')
    f_head = fit(header, FONT_BOLD, CANVAS_W - 24, 24)
    f_sub = fit(sub, FONT, CANVAS_W - 24, 18)
    f_cell = ImageFont.truetype(MONO, 11 if cols <= 10 else 8)
    f_cap = ImageFont.truetype(MONO, 20)
    # Fit the grid (78x169 cells) into the space below the header.
    header_h, footer_h = 96, 110
    avail_h = CANVAS_H - header_h - footer_h
    cell_w, cell_h = TW, TH
    gap = GAP if cols <= 10 else 2
    scale = min((avail_h - (cols + 1) * gap) / (cols * cell_h), (CANVAS_W - (cols + 1) * gap) / (cols * cell_w))
    if scale >= 1:
        scale = math.floor(scale * 4) / 4
    cw, ch = int(cell_w * scale), int(cell_h * scale)
    grid_w, grid_h = cols * cw + (cols + 1) * gap, cols * ch + (cols + 1) * gap
    gx, gy = (CANVAS_W - grid_w) // 2, header_h + (avail_h - grid_h) // 2
    samples = timeline['samples']
    warm = timeline['warmup_s']
    arrivals_all = sorted(t for c in times for t in c)
    total = int((end - t_start) / 1e9 * FPS)
    ff = subprocess.Popen(['ffmpeg', '-v', 'error', '-y', '-f', 'rawvideo', '-pix_fmt', 'rgb24', '-s', f'{CANVAS_W}x{CANVAS_H}',
                           '-r', str(FPS), '-i', '-', '-c:v', 'libx264', '-preset', 'medium', '-crf', '20', '-pix_fmt', 'yuv420p',
                           '-movflags', '+faststart', str(o.out)], stdin=subprocess.PIPE)
    base = Image.new('RGB', (CANVAS_W, CANVAS_H), (16, 16, 18))
    d = ImageDraw.Draw(base)
    d.text((12, 14), header, font=f_head, fill=(255, 255, 255))
    d.text((12, 52), sub, font=f_sub, fill=(190, 190, 190))
    resized = {}
    for k in range(total):
        t = t_start + int(k * 1e9 / FPS)
        img = base.copy()
        draw = ImageDraw.Draw(img)
        for i in range(n):
            j = bisect.bisect_right(times[i], t) - 1
            x0 = gx + gap + (i % cols) * (cw + gap)
            y0 = gy + gap + (i // cols) * (ch + gap)
            if j < 0:
                draw.rectangle([x0, y0, x0 + cw - 1, y0 + ch - 1], fill=(40, 40, 40))
                label = f'{i:02d} starting'
            else:
                ft, fn, px = cells[i][j]
                key = (i, j)
                im = resized.pop(i, None)
                if im is None or im[0] != key:
                    im = (key, Image.fromarray(decode(px)).resize((cw, ch), Image.NEAREST))
                resized[i] = im
                img.paste(im[1], (x0, y0))
                label = f'{i:02d} f{fn}'
            lh = 14 if cols <= 10 else 10
            draw.rectangle([x0, y0 + ch - lh, x0 + cw - 1, y0 + ch - 1], fill=(0, 0, 0))
            draw.text((x0 + 1, y0 + ch - lh + 1), label if cols <= 10 else f'{i}', font=f_cell, fill=(255, 255, 255))
        ts = t / 1e9
        recent = bisect.bisect_right(arrivals_all, t) - bisect.bisect_right(arrivals_all, t - int(1e9))
        cpu = next((s for s in samples if s['t_s'] >= ts), None)
        phase = 'measured window' if warm <= ts <= warm + timeline['window_s'] else ('warm-up' if ts >= 0 else 'launch')
        line1 = f't={ts:5.1f}s  {phase:15s} frames landed last 1 s: {recent:4d}  = {recent / n:5.1f} fps per instance'
        line2 = f'host CPU (all {summary["vcpus"]} vCPU): {cpu["host_cpu_pct"]:5.1f}%   MemAvailable {cpu["mem_available_mib"] / 1024:6.1f} GiB' if cpu and ts >= warm else 'host CPU: sampled during the measured window only'
        fp = summary['fps_per_instance']
        lat = summary['latency_ms']
        line3 = (f'window: min {fp["min"]:.1f} / mean {fp["mean"]:.1f} fps per instance, tap-to-frame p50 {lat["p50"]:.1f} ms p99 {lat["p99"]:.1f} ms, '
                 f'{summary["frames_verified_pixels_and_hash"]}/{summary["frames_checked"]} frames pixel-checked')
        y = CANVAS_H - footer_h + 8
        draw.text((12, y), line1, font=f_cap, fill=(255, 255, 255))
        draw.text((12, y + 30), line2, font=f_cap, fill=(255, 255, 255))
        draw.text((12, y + 62), line3, font=fit(line3, MONO, CANVAS_W - 24, 18), fill=(190, 190, 190))
        ff.stdin.write(img.tobytes())
    ff.stdin.close()
    if ff.wait():
        raise SystemExit('ffmpeg failed')
    print(json.dumps({'out': str(o.out), 'frames': total, 'seconds': total / FPS, 'cell_px': [cw, ch]}))


if __name__ == '__main__':
    main()
