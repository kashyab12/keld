"""`lab video`: record the Simulator-style grid video on a lab box (scripts/lab/video_remote.py) and
bring the MP4 back to this Thread's data folder (never into Git: it shows Apple-rendered UI). The
numbers (cells, per-cell presented fps, load) go to evidence/lab/DATE-video.json."""
import datetime
import json
import os
from pathlib import Path
import shlex
import subprocess

HERE = Path(__file__).resolve().parent


def main(o, lab):
    st = lab.load(o.target)
    lab.remote(st, 'mkdir -p /lab/bin /lab/out && cat > /lab/bin/video_remote.py', input=(HERE / 'video_remote.py').read_bytes())
    args = f'--cells {o.cells} --seconds {o.seconds}'
    out = lab.remote(st, f'python3 /lab/bin/video_remote.py {args} --out /lab/out/grid.mp4 2>/lab/out/video.log', check=False).decode()
    try:
        res = json.loads(out)
    except json.JSONDecodeError:
        raise SystemExit('video failed:\n' + lab.remote(st, 'tail -c 3000 /lab/out/video.log', check=False).decode())
    day = datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%d')
    dest = Path(os.environ.get('MAKO_THREAD_DATA_DIR', lab.HOME)) / 'lab' / f'{day}-{o.target}-grid.mp4'
    dest.parent.mkdir(parents=True, exist_ok=True)
    data = lab.remote(st, 'cat /lab/out/grid.mp4')
    dest.write_bytes(data)
    res.update(target=o.target, instance_type=st.get('type'), usd_per_hour=st.get('usd_per_hour'), commit=st.get('synced', {}).get('sha'),
               video_bytes=len(data), local_path=str(dest))
    res['failed'] = [f[:2] + [f[2].strip().splitlines()[-1][:200] if f[2].strip() else ''] for f in map(list, res.get('failed', []))]
    ev = lab.ROOT / 'evidence' / 'lab' / f'{day}-{o.target}-video.json'
    ev.parent.mkdir(parents=True, exist_ok=True)
    ev.write_text(json.dumps({k: v for k, v in res.items() if k not in ('out', 'local_path')}, indent=1) + '\n')
    print(dest)
    print(ev)
