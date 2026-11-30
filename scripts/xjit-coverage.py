#!/usr/bin/env python3
"""Static ARM64 instruction-class coverage of the installed iOS Simulator runtime.

Reads the simulator dyld shared cache (read-only), extracts each image's
__TEXT,__text, wraps the bytes into an arm64 object with `.incbin` in a
scratch directory, disassembles it with Xcode's llvm-objdump (all features
enabled), and classifies every instruction into translator classes
(scripts/xjit_classify.py). Also measures the macOS host copies of
libsystem_{kernel,platform,pthread} (arm64 slice) that dyld_sim loads.

Only counts and mnemonics are written (evidence/xjit/coverage-static.json);
no Apple bytes or listings leave the scratch directory, which is removed.

usage: scripts/xjit-coverage.py [--all] [--jobs N] [--out FILE] [--scratch DIR]
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ProcessPoolExecutor

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from xjit_classify import Stats  # noqa: E402
from xjit_dyldcache import DyldCache  # noqa: E402

DEV = os.environ.get("DEVELOPER_DIR", "/Applications/Xcode.app/Contents/Developer")
MATTR = "+all"

NAMED = {
    "libsystem_c": "/usr/lib/system/libsystem_c.dylib",
    "libsystem_malloc": "/usr/lib/system/libsystem_malloc.dylib",
    "libsystem_platform": "/usr/lib/system/libsystem_platform.dylib",
    "libsystem_pthread": "/usr/lib/system/libsystem_pthread.dylib",
    "libsystem_kernel": "/usr/lib/system/libsystem_kernel.dylib",
    "libobjc.A": "/usr/lib/libobjc.A.dylib",
    "libdispatch": "/usr/lib/system/libdispatch.dylib",
    "CoreFoundation": "/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation",
    "Foundation": "/System/Library/Frameworks/Foundation.framework/Foundation",
    "UIKitCore": "/System/Library/PrivateFrameworks/UIKitCore.framework/UIKitCore",
    "QuartzCore": "/System/Library/Frameworks/QuartzCore.framework/QuartzCore",
    "CoreGraphics": "/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics",
    "CoreText": "/System/Library/Frameworks/CoreText.framework/CoreText",
    "libswiftCore": "/usr/lib/swift/libswiftCore.dylib",
    "SwiftUI": "/System/Library/Frameworks/SwiftUI.framework/SwiftUI",
    "SwiftUICore": "/System/Library/Frameworks/SwiftUICore.framework/SwiftUICore",
    "libz": "/usr/lib/libz.1.dylib",
}
HOST_LIBS = ["libsystem_kernel", "libsystem_platform", "libsystem_pthread"]


def xcrun(*args):
    return ["xcrun"] + list(args)


def runtime_root():
    out = subprocess.run(xcrun("simctl", "list", "runtimes", "-j"), check=True, capture_output=True,
                         text=True, env=dict(os.environ, DEVELOPER_DIR=DEV)).stdout
    rts = [r for r in json.loads(out)["runtimes"] if r.get("isAvailable") and "iOS" in r["name"]]
    rts.sort(key=lambda r: [int(x) for x in r["version"].split(".")])
    r = rts[-1]
    return r["runtimeRoot"], r["version"], r["buildversion"]


def objdump_cmd(path, extra=()):
    return xcrun("llvm-objdump", "-d", "--mattr=" + MATTR, "--no-leading-addr", *extra, path)


def classify_stream(cmd, st):
    p = subprocess.Popen(cmd, stdout=subprocess.PIPE, text=True, bufsize=1 << 20,
                         env=dict(os.environ, DEVELOPER_DIR=DEV))
    st.feed_objdump(p.stdout)
    if p.wait() != 0:
        raise RuntimeError("objdump failed: %s" % " ".join(cmd))
    st.reset_flow()


def job_cache(args):
    """Disassemble and classify the __text of one cache image."""
    cache_path, path, addr, scratch = args
    cache = DyldCache(cache_path)
    saddr, data = cache.text(addr)
    st = Stats()
    if not data:
        return path, st.to_json()
    d = tempfile.mkdtemp(dir=scratch)
    try:
        b = os.path.join(d, "t.bin")
        with open(b, "wb") as f:
            f.write(data)
        with open(os.path.join(d, "t.s"), "w") as f:
            f.write('.text\n.incbin "%s"\n' % b)
        subprocess.run(xcrun("clang", "-arch", "arm64", "-c", os.path.join(d, "t.s"), "-o",
                             os.path.join(d, "t.o")), check=True, env=dict(os.environ, DEVELOPER_DIR=DEV))
        del data
        classify_stream(objdump_cmd(os.path.join(d, "t.o")), st)
        st.sections_bytes = os.path.getsize(b)
    finally:
        shutil.rmtree(d, ignore_errors=True)
    return path, st.to_json()


def job_host(path, label=None):
    st = Stats()
    classify_stream(objdump_cmd(path, ("--arch=arm64", "--section=__text")), st)
    st.sections_bytes = st.total * 4
    return label or "host:" + path, st.to_json()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--all", action="store_true", help="also classify every image in the cache")
    ap.add_argument("--jobs", type=int, default=os.cpu_count())
    ap.add_argument("--out", default=os.path.join(os.path.dirname(__file__), "..", "evidence", "xjit",
                                                  "coverage-static.json"))
    ap.add_argument("--scratch", default=os.environ.get("MAKO_THREAD_SCRATCH_DIR") or tempfile.gettempdir())
    a = ap.parse_args()

    root, ver, build = runtime_root()
    cache_path = os.path.join(root, "System/Library/Caches/com.apple.dyld/dyld_sim_shared_cache_arm64")
    cache = DyldCache(cache_path)
    by_path = dict(cache.images)
    scratch = tempfile.mkdtemp(prefix="xjit-cov-", dir=a.scratch)
    t0 = time.time()

    named_paths = {n: p for n, p in NAMED.items() if p in by_path}
    if a.all:
        todo = list(cache.images)
    else:
        todo = [(p, by_path[p]) for p in named_paths.values()]
    sizes = {}
    for p, addr in todo:
        for seg, sect, _sa, sz, _fl in cache.sections(addr):
            if seg == "__TEXT" and sect == "__text":
                sizes[p] = sz
    todo.sort(key=lambda t: -sizes.get(t[0], 0))
    results = {}
    try:
        with ProcessPoolExecutor(a.jobs) as ex:
            futs = [ex.submit(job_cache, (cache_path, p, addr, scratch)) for p, addr in todo]
            futs += [ex.submit(job_host, "/usr/lib/system/%s.dylib" % h) for h in HOST_LIBS
                     if os.path.exists("/usr/lib/system/%s.dylib" % h)]
            futs.append(ex.submit(job_host, os.path.join(root, "usr/lib/dyld_sim"), "file:dyld_sim"))
            for i, f in enumerate(futs):
                p, js = f.result()
                results[p] = js
                if i % 50 == 0 or i == len(futs) - 1:
                    print("[%5.0fs] %d/%d %s" % (time.time() - t0, i + 1, len(futs), p), file=sys.stderr)
    finally:
        shutil.rmtree(scratch, ignore_errors=True)

    named = {}
    for n, p in named_paths.items():
        named[n] = results[p]
    for h in HOST_LIBS:
        hp = "host:/usr/lib/system/%s.dylib" % h
        if hp in results:
            named["host:" + h] = results[hp]
    named["dyld_sim"] = results["file:dyld_sim"]
    cache_results = [v for k, v in results.items() if k in by_path]
    out = {
        "tool": "scripts/xjit-coverage.py",
        "runtime": {"version": ver, "build": build, "cache": "dyld_sim_shared_cache_arm64",
                    "cache_images": len(cache.images)},
        "disassembler": subprocess.run(xcrun("llvm-objdump", "--version"), capture_output=True,
                                       text=True).stdout.splitlines()[0].strip(),
        "mattr": MATTR,
        "scope": "__TEXT,__text of each image; host:* are the macOS arm64 slices dyld_sim loads; "
                 "dyld_sim is RuntimeRoot/usr/lib/dyld_sim (not in the cache)",
        "images": named,
        "named_total": Stats.merge(v for k, v in named.items() if not k.startswith("host:")),
    }
    if a.all:
        out["whole_cache"] = Stats.merge(cache_results)
        out["whole_cache"]["images"] = len(cache_results)
        out["per_image_totals"] = {k: {"total": v["total"]} for k, v in results.items() if k in by_path}
    os.makedirs(os.path.dirname(os.path.abspath(a.out)), exist_ok=True)
    with open(a.out, "w") as f:
        json.dump(out, f, indent=1, sort_keys=True)
    print("wrote %s in %.0fs" % (a.out, time.time() - t0), file=sys.stderr)


if __name__ == "__main__":
    main()
