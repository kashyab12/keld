#!/usr/bin/env python3
"""A Simulator-style grid video of many concurrent real iOS apps under Sable, from real frames.

Runs on a lab box (`lab video` copies it there). Every cell is one `sable sim` instance of a
real, unmodified app on its own device type, drawn inside an original device frame (our own art:
the geometry of Fin dx's `sabled::frame`, from the device type's screen size, corner radius,
Dynamic Island / notch / home button; no Apple artwork). Every tap or drag sent to an app is
shown as a touch circle, like the Simulator's Show Touches. Each video frame at time t shows,
per cell, the newest frame that instance had presented by t, so playback is real time.

  video_remote.py --cells 24 --seconds 20 --out /lab/out/grid.mp4
"""
import argparse
import json
import math
import mmap
import os
import plistlib
import random
import struct
import subprocess
import sys
import threading
import time

import numpy as np
from PIL import Image, ImageDraw, ImageFont

APPLE = '/lab/apple'
FONT = '/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf'
FONT_B = '/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf'

# device type, safe area top/bottom, status bar height, home affordance allowance
DEVICES = [
    ('iPhone 17 Pro', 62, 34, 54, 21),
    ('iPhone 17', 62, 34, 54, 21),
    ('iPhone 17 Pro Max', 62, 34, 54, 21),
    ('iPhone SE (3rd generation)', 20, 0, 20, 0),
    ('iPhone Air', 68, 34, 54, 21),
    ('iPhone 18 Pro', 62, 34, 54, 21),
]
PADS = [('iPad Pro 11-inch (M5)', 24, 20, 24, 21), ('iPad mini (A17 Pro)', 24, 20, 24, 21)]


def find(o, k):
    if isinstance(o, dict):
        if k in o:
            return o[k]
        o = list(o.values())
    if isinstance(o, list):
        for v in o:
            r = find(v, k)
            if r is not None:
                return r
    return None


def spec(name):
    c = plistlib.load(open(f'{APPLE}/devicetypes/{name}.simdevicetype/Contents/Resources/capabilities.plist', 'rb'))
    s = float(find(c, 'main-screen-scale') or 2)
    idiom = 'pad' if (find(c, 'ArtworkDeviceIdiom') == 'pad' or name.startswith('iPad')) else 'phone'
    home = find(c, 'HomeButtonType') == 1
    radius = float(find(c, 'DeviceCornerRadius') or 0)
    island = bool(find(c, 'DeviceSupportsDynamicIsland'))
    cut = 'island' if island else ('notch' if idiom == 'phone' and not home and radius > 0 else 'none')
    return {'name': name, 'w': find(c, 'main-screen-width') / s, 'h': find(c, 'main-screen-height') / s, 'scale': s,
            'radius': radius, 'home': home, 'idiom': idiom, 'cutout': cut}


def layout(d):
    side, top, bottom = {('phone', False): (10, 10, 10), ('phone', True): (14, 76, 76), ('pad', False): (20, 20, 20), ('pad', True): (26, 64, 64)}[(d['idiom'], d['home'])]
    band, margin = 3.5, 8
    bw, bh = d['w'] + 2 * (side + band), d['h'] + top + bottom + 2 * band
    br = d['radius'] + side + band if d['radius'] > 0 else (56 if d['idiom'] == 'phone' else 24)
    return {'W': bw + 2 * margin, 'H': bh + 2 * margin, 'bx': margin, 'by': margin, 'bw': bw, 'bh': bh, 'br': br, 'band': band,
            'sx': margin + band + side, 'sy': margin + band + top}


def frame_art(d, k):
    """The device body at k pixels per point (RGBA) and the screen mask (L)."""
    L = layout(d)
    W, H = math.ceil(L['W'] * k), math.ceil(L['H'] * k)
    im = Image.new('RGBA', (W, H), (0, 0, 0, 0))
    g = ImageDraw.Draw(im)
    def rr(x, y, w, h, r, c):
        # whole pixels, radius below half the short side (PIL inverts its inner rectangles otherwise)
        x0, y0 = round(x * k), round(y * k)
        x1, y1 = max(x0 + 2, round((x + w) * k)), max(y0 + 2, round((y + h) * k))
        rad = max(0, min(int(r * k), (min(x1 - x0, y1 - y0) - 1) // 2))
        g.rounded_rectangle([x0, y0, x1, y1], radius=rad, fill=c)
    bx, by, bw, bh, br, band = L['bx'], L['by'], L['bw'], L['bh'], L['br'], L['band']
    q = d['h'] / 874
    btn = (0x48, 0x48, 0x4c, 255)
    if d['idiom'] == 'phone':
        for left, y0, ln in [(1, 120, 30), (1, 190, 58), (1, 262, 58), (0, 215, 92)]:
            rr(bx - 3 if left else bx + bw - 3, by + y0 * q, 6, ln * q, 2, btn)
    else:
        rr(bx + bw - 120, by - 3, 52, 6, 2, btn)
        rr(bx + bw - 3, by + 70, 6, 52, 2, btn)
        rr(bx + bw - 3, by + 134, 6, 52, 2, btn)
    rr(bx, by, bw, bh, br, (0x2c, 0x2c, 0x2e, 255))
    rr(bx + .8, by + .8, bw - 1.6, bh - 1.6, br - .8, (0x5a, 0x5a, 0x5e, 255))
    rr(bx + band, by + band, bw - 2 * band, bh - 2 * band, br - band, (0x08, 0x08, 0x0a, 255))
    if d['home']:
        cx = bx + bw / 2
        cy = L['sy'] + d['h'] + (by + bh - band - (L['sy'] + d['h'])) / 2
        g.ellipse([(cx - 26) * k, (cy - 26) * k, (cx + 26) * k, (cy + 26) * k], outline=(0x3a, 0x3a, 0x3c, 255), width=max(1, round(2.5 * k)))
        tm = by + band + (L['sy'] - by - band) / 2
        rr(cx - 24, tm - 3, 48, 6, 3, (0x22, 0x22, 0x24, 255))
    mask = Image.new('L', (math.ceil(d['w'] * k), math.ceil(d['h'] * k)), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, mask.width - 1, mask.height - 1], radius=d['radius'] * k, fill=255)
    return im, mask, L


def cutout(g, d, L, k, ox, oy):
    cx = L['sx'] + d['w'] / 2
    if d['cutout'] == 'island':
        w, h = 125, 37
        g.rounded_rectangle([ox + (cx - w / 2) * k, oy + (L['sy'] + 11) * k, ox + (cx + w / 2) * k, oy + (L['sy'] + 11 + h) * k], radius=h / 2 * k, fill=(0, 0, 0))
    elif d['cutout'] == 'notch':
        w = min(210, max(150, d['w'] * .42))
        g.rounded_rectangle([ox + (cx - w / 2) * k, oy + (L['sy'] - 20) * k, ox + (cx + w / 2) * k, oy + (L['sy'] + 32) * k], radius=20 * k, fill=(0, 0, 0))


class Cell:
    def __init__(self, i, dev, app, a, rt=None):
        rt = rt or f'{APPLE}/runtime'
        self.rt = rt
        self.ios = open(f'{rt}/VERSION').read().strip()
        self.build = open(f'{rt}/BUILD').read().strip()
        name, top, bottom, status, home = dev
        self.d = spec(name)
        self.app = app
        self.i = i
        self.dir = f'/tmp/lab-video/{i}'
        os.makedirs(self.dir, exist_ok=True)
        self.ring, self.notify, self.input = (f'{self.dir}/{n}' for n in ('ring', 'notify', 'input'))
        for p in (self.notify, self.input):
            if os.path.exists(p):
                os.unlink(p)
            os.mkfifo(p)
        sc = a.render_scale
        env = dict(os.environ, SABLE_SIM_CACHE='/lab/cache', SABLE_EXIT_AFTER=str(a.seconds + 120),
                   SABLE_SIM_HOME=f'{self.dir}/home')
        env.pop('SABLE_SIM_HOST_LIBS', None)  # Sable's own host libraries (docs/libsystem.md)
        for k, v in {'SABLE_SCREEN_WIDTH': round(self.d['w'] * sc), 'SABLE_SCREEN_HEIGHT': round(self.d['h'] * sc), 'SABLE_SCREEN_SCALE': sc,
                     'SABLE_SAFE_TOP': top, 'SABLE_SAFE_BOTTOM': bottom, 'SABLE_STATUS_BAR_HEIGHT': status,
                     'SABLE_HOME_AFFORDANCE_ALLOWANCE': home, 'SABLE_CORNER_RADIUS': self.d['radius']}.items():
            env['SIMCTL_CHILD_' + k] = str(v)
        if os.path.isdir(f'{rt}/dyld-cache'):  # iOS 26 ships no dyld cache: the one CoreSimulator built on the Mac
            env['SABLE_SIM_DYLD_CACHE'] = f'{rt}/dyld-cache'
        if app.get('animation'):
            env['SIMCTL_CHILD_SABLE_AGENT_TEST_ANIMATION'] = app['animation']
        exe = f'{APPLE}/apps/{app["name"]}.app/' + plistlib.load(open(f'{APPLE}/apps/{app["name"]}.app/Info.plist', 'rb'))['CFBundleExecutable']
        self.log = open(f'{self.dir}/log.txt', 'w')
        self.proc = subprocess.Popen([a.sable, 'sim', '--root', f'{rt}/RuntimeRoot', '--device-type', f'{APPLE}/devicetypes/{name}.simdevicetype',
                                      '--agent', f'{APPLE}/agent/libSableAgent.dylib', '--frame-ring', self.ring, '--frame-notify', self.notify,
                                      '--frame-slots', '2', '--input', self.input, exe], env=env, stdout=self.log, stderr=subprocess.STDOUT)
        self.frames = 0
        self.fd = None
        self.mm = None
        self.touches = []  # (t, x, y, phase)
        threading.Thread(target=self._count, daemon=True).start()
        threading.Thread(target=self._open, daemon=True).start()

    def _open(self):
        self.fd = os.open(self.input, os.O_WRONLY)

    def _count(self):
        with open(self.notify) as f:
            for _ in f:
                self.frames += 1

    def touch(self, phase, x, y):
        if self.fd is None:
            return
        self.touches.append((time.monotonic(), x, y, phase))
        os.write(self.fd, (json.dumps({'type': 'touch', 'phase': phase, 'x': x, 'y': y}) + '\n').encode())

    def grab(self, step):
        """The newest presented frame, subsampled by `step` (no re-rendering): an RGB array."""
        if self.mm is None:
            if not self.frames:
                return None
            f = open(self.ring, 'rb')
            self.mm = mmap.mmap(f.fileno(), 0, prot=mmap.PROT_READ)
            _v, self.w, self.h, self.stride, self.slots = struct.unpack_from('<5I', self.mm, 8)
        best = max(range(self.slots), key=lambda k: struct.unpack_from('<Q', self.mm, 64 + 8 * k)[0])
        a = np.frombuffer(self.mm, dtype=np.uint8, count=self.stride * self.h, offset=4096 + best * self.stride * self.h)
        a = a.reshape(self.h, self.stride // 4, 4)[::step, :self.w:step, :3]
        return a[:, :, ::-1].copy()  # BGRA -> RGB

    def stop(self):
        try:
            if self.fd is not None:
                os.write(self.fd, b'{"type":"quit"}\n')
            self.proc.wait(2)
        except Exception:
            self.proc.kill()


def script(cell, t0, seconds, rnd):
    """What a person might do: taps on the app's control, and drags across the screen."""
    d = cell.d
    end = t0 + seconds
    while time.monotonic() < end:
        time.sleep(rnd.uniform(0.6, 1.6))
        if cell.app.get('tap') and (cell.app.get('taps_only') or rnd.random() < 0.7):
            x, y = cell.app['tap'](d)
            cell.touch('began', x, y)
            time.sleep(0.12)
            cell.touch('ended', x, y)
        else:
            x0, y0 = d['w'] * rnd.uniform(.25, .75), d['h'] * rnd.uniform(.35, .6)
            dx, dy = rnd.choice([(0, -1), (0, 1), (1, 0), (-1, 0)])
            n = 14
            cell.touch('began', x0, y0)
            for s in range(1, n + 1):
                time.sleep(0.016)
                cell.touch('moved', x0 + dx * s * d['w'] * .025, y0 + dy * s * d['h'] * .012)
            cell.touch('ended', x0 + dx * n * d['w'] * .025, y0 + dy * n * d['h'] * .012)


def _nav_y(d):  # the navigation bar's middle: below the status bar
    return {'island': 84, 'notch': 70}.get(d['cutout'], 42 if d['idiom'] == 'phone' else 50)


APPS = [
    {'name': 'SandboxDemo', 'tap': lambda d: (d['w'] / 2 + 50, d['h'] * 449 / 874)},
    {'name': 'SwiftDataTemplate', 'tap': lambda d: (d['w'] - 113, _nav_y(d)), 'taps_only': True},  # "+" adds a row (SwiftData on SQLite)
    {'name': 'InputLab'},
    {'name': 'Hackers'},
    {'name': 'SandboxDemo', 'animation': 'small', 'tap': lambda d: (d['w'] / 2 + 50, d['h'] * 449 / 874)},
    {'name': 'SimpleLogin', 'tap': lambda d: (d['w'] / 2, d['h'] * 411 / 874)},
    # UIKitTemplate (an empty screen by design) and Forecast (crashes at launch in its own code) are left out
]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--sable', default='/lab/target/release/sable')
    ap.add_argument('--cells', type=int, default=24)
    ap.add_argument('--seconds', type=float, default=20)
    ap.add_argument('--fps', type=int, default=30)
    ap.add_argument('--canvas', default='2560x1440')
    ap.add_argument('--render-scale', type=float, default=1, help='Sable renders each screen at this many pixels per point')
    ap.add_argument('--pads', type=int, default=2)
    ap.add_argument('--title', default='')
    ap.add_argument('--versions', action='store_true', help='cycle the cells through every runtime on the box (/lab/apple/runtime*)')
    ap.add_argument('--out', default='/lab/out/grid.mp4')
    a = ap.parse_args()
    CW, CH = (int(v) for v in a.canvas.split('x'))
    subprocess.run(['rm', '-rf', '/tmp/lab-video'])
    rnd = random.Random(7)
    devs = [PADS[i % len(PADS)] for i in range(a.pads)] + [DEVICES[i % len(DEVICES)] for i in range(a.cells - a.pads)]
    rts = sorted(d for d in (os.path.join(APPLE, n) for n in os.listdir(APPLE) if n.startswith('runtime')) if os.path.exists(f'{d}/VERSION')) if a.versions else [f'{APPLE}/runtime']
    PAD_APPS = [x for x in APPS if x['name'] in ('SandboxDemo', 'InputLab', 'SwiftDataTemplate')]
    cells = [Cell(i, dv, (PAD_APPS[i % len(PAD_APPS)] if dv in PADS else APPS[i % len(APPS)]), a, rts[(i // len(APPS) + i) % len(rts)])
             for i, dv in enumerate(devs)]
    t_launch = time.monotonic()
    while time.monotonic() - t_launch < 90 and not all(c.frames or c.proc.poll() is not None for c in cells):
        time.sleep(0.1)
    failed = [(c.d['name'], c.app['name'], open(c.log.name).read()[-300:]) for c in cells if not c.frames]
    cells = [c for c in cells if c.frames]
    launched_s = round(time.monotonic() - t_launch, 2)
    print(f'{len(cells)} cells up in {launched_s} s; {len(failed)} failed', file=sys.stderr, flush=True)

    # layout: one points-to-pixels scale k for every device (an iPad is drawn larger than an iPhone, as on
    # a desk), rows packed greedily with gutters and an outer margin; k is the largest that fits the canvas
    MARGIN, GUTTER, ROWGAP, label_h, head_h = 28, 22, 18, 58, 78
    n = len(cells)
    def pack(k):
        rows, cur, w = [], [], 0
        for c in cells:
            cw = layout(c.d)['W'] * k + GUTTER
            if cur and w + cw > CW - 2 * MARGIN + GUTTER:
                rows.append(cur); cur, w = [], 0
            cur.append(c); w += cw
        if cur:
            rows.append(cur)
        hs = [max(layout(c.d)['H'] * k for c in r) + label_h for r in rows]
        return rows, hs, sum(hs) + ROWGAP * (len(rows) - 1) <= CH - head_h - MARGIN
    lo, hi = 0.05, 2.0
    for _ in range(40):
        mid = (lo + hi) / 2
        lo, hi = (mid, hi) if pack(mid)[2] else (lo, mid)
    k_all = lo
    grid, row_h, _ = pack(k_all)
    arts, ks = {}, {}
    for c in cells:
        if c.d['name'] not in arts:
            ks[c.d['name']] = k_all
            arts[c.d['name']] = frame_art(c.d, k_all)
    steps = {c.i: max(1, int(a.render_scale / k_all)) for c in cells}
    font = ImageFont.truetype(FONT, 15)
    fontb = ImageFont.truetype(FONT_B, 26)
    fonts = ImageFont.truetype(FONT, 18)

    # capture: at each tick keep the newest frame of every cell (subsampled), and the touches
    t0 = time.monotonic()
    ths = [threading.Thread(target=script, args=(c, t0, a.seconds, random.Random(c.i)), daemon=True) for c in cells]
    for t in ths:
        t.start()
    shots = []
    nticks = int(a.seconds * a.fps)
    f0 = {c.i: c.frames for c in cells}
    load = []
    for tick in range(nticks):
        due = t0 + tick / a.fps
        time.sleep(max(0, due - time.monotonic()))
        shots.append([c.grab(steps[c.i]) for c in cells])
        if tick % a.fps == 0:
            load.append(open('/proc/loadavg').read().split()[0])
    t1 = time.monotonic()
    fps = {c.i: (c.frames - f0[c.i]) / (t1 - t0) for c in cells}
    for c in cells:
        c.stop()

    host = f'{os.cpu_count()} vCPUs'
    with open('/proc/cpuinfo') as f:
        cpu = next((l.split(':', 1)[1].strip() for l in f if l.startswith(('model name', 'CPU part'))), '?')
    versions = sorted({(c.ios, c.build) for c in cells}, key=lambda v: [int(x) for x in v[0].split('.')])
    runtimes = ', '.join(f'{v} ({b})' for v, b in versions)
    title = a.title or f'{n} real iOS apps at once under Sable on one Linux server'
    sub = f'unmodified Simulator apps on iOS {runtimes}, {os.uname().machine} Linux, {host}; real frames, real time; circles are the touches sent.'
    ff = subprocess.Popen(['ffmpeg', '-loglevel', 'error', '-y', '-f', 'rawvideo', '-pix_fmt', 'rgb24', '-s', f'{CW}x{CH}', '-r', str(a.fps), '-i', '-',
                           '-c:v', 'libx264', '-preset', 'medium', '-crf', '20', '-pix_fmt', 'yuv420p', '-movflags', '+faststart', a.out], stdin=subprocess.PIPE)
    base = Image.new('RGB', (CW, CH), (24, 24, 27))
    g = ImageDraw.Draw(base)
    g.text((24, 10), title, font=fontb, fill=(245, 245, 247))
    g.text((24, 42), sub, font=fonts, fill=(160, 160, 166))
    pos = {}
    def fit(text, width, size, bold=False):
        """The largest font from `size` down to 10 px that fits `width`, else ellipsized at 10 px."""
        for sz in range(size, 9, -1):
            f = ImageFont.truetype(FONT_B if bold else FONT, sz)
            if g.textlength(text, font=f) <= width:
                return text, f
        f = ImageFont.truetype(FONT, 10)
        while text and g.textlength(text + '…', font=f) > width:
            text = text[:-1]
        return text + '…', f
    total_h = sum(row_h) + ROWGAP * (len(row_h) - 1)
    y_row = head_h + (CH - head_h - MARGIN - total_h) / 2
    for row, rh in zip(grid, row_h):
        widths = [layout(c.d)['W'] * k_all for c in row]
        x = (CW - (sum(widths) + GUTTER * (len(row) - 1))) / 2
        for c, w in zip(row, widths):
            art, mask, L = arts[c.d['name']]
            k = k_all
            ax, ay = int(x), int(y_row + rh - label_h - art.height)  # bottoms aligned within the row
            base.paste(art, (ax, ay), art)
            cell_w = w + GUTTER - 6
            cx = ax + art.width / 2
            for li, (text, size, bold, color) in enumerate([(c.d['name'], 14, True, (230, 230, 234)), (f'iOS {c.ios}', 13, False, (190, 190, 196)),
                                                             (c.app['name'] + (' + animation' if c.app.get('animation') else ''), 12, False, (130, 130, 136))]):
                t, f = fit(text, cell_w, size, bold)
                g.text((cx - g.textlength(t, font=f) / 2, ay + art.height + 3 + li * 17), t, font=f, fill=color)
            pos[c.i] = (ax + L['sx'] * k, ay + L['sy'] * k, mask, L, k)
            x += w + GUTTER
        y_row += rh + ROWGAP
    for tick in range(nticks):
        im = base.copy()
        g = ImageDraw.Draw(im)
        t = t0 + tick / a.fps
        for c, shot in zip(cells, shots[tick]):
            sx, sy, mask, L, k = pos[c.i]
            if shot is not None:
                scr = Image.fromarray(shot).resize(mask.size, Image.BILINEAR)
                im.paste(scr, (round(sx), round(sy)), mask)
            cutout(g, c.d, L, k, sx - L['sx'] * k, sy - L['sy'] * k)
            # Show Touches: a grey circle while the finger is down, fading for 0.25 s after it lifts
            down = None
            for (tt, x, y, ph) in c.touches:
                if tt > t:
                    break
                down = None if ph == 'ended' else (x, y)
                last = (tt, x, y, ph)
            if c.touches and c.touches[0][0] <= t:
                tt, x, y, ph = last
                alpha = 1.0 if down else max(0.0, 1 - (t - tt) / 0.25)
                if alpha > 0:
                    rad = 22 * k
                    cx, cy = sx + x * k, sy + y * k
                    ov = Image.new('RGBA', (int(2 * rad + 4), int(2 * rad + 4)), (0, 0, 0, 0))
                    ImageDraw.Draw(ov).ellipse([2, 2, 2 * rad + 2, 2 * rad + 2], fill=(210, 210, 215, int(150 * alpha)), outline=(255, 255, 255, int(220 * alpha)), width=2)
                    im.paste(ov, (int(cx - rad - 2), int(cy - rad - 2)), ov)
        ff.stdin.write(im.tobytes())
    ff.stdin.close()
    ff.wait()
    print(json.dumps({'out': a.out, 'cells': n, 'failed': failed, 'all_up_s': launched_s, 'seconds': a.seconds, 'canvas': a.canvas,
                      'render_scale': a.render_scale, 'presented_fps_per_cell': {f'{c.i} {c.d["name"]} iOS {c.ios} {c.app["name"]}': round(fps[c.i], 1) for c in cells},
                      'loadavg_during': load, 'cpu': cpu, 'cpus': os.cpu_count()}, indent=1))


if __name__ == '__main__':
    main()
