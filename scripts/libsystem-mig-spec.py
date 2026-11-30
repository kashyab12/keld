#!/usr/bin/env python3
"""Extract the wire layout of the kernel MIG interfaces from the macOS SDK into
modules/sable/libsystem/kernel/mig.spec: for each routine its message id, whether
it is one-way, its parameters, and the offset, size and kind of every request and
reply field. Facts only (numbers and names): the SDK's MIG-generated headers give
the fields, a probe compiled against them gives offsets and sizes, and the .defs
give port dispositions. scripts/libsystem-mig-gen.py turns the spec into Sable's
own client code. Runs on a Mac with Xcode.

  python3 scripts/libsystem-mig-spec.py > modules/sable/libsystem/kernel/mig.spec
"""
import os
import re
import subprocess
import sys
import tempfile

DEV = os.environ.get("DEVELOPER_DIR", "/Applications/Xcode.app/Contents/Developer")
SDK = subprocess.run(["xcrun", "--sdk", "macosx", "--show-sdk-path"], capture_output=True, text=True,
                     env=dict(os.environ, DEVELOPER_DIR=DEV), check=True).stdout.strip()
INC = os.path.join(SDK, "usr/include/mach")
# kernel-object interfaces libsystem_kernel carries client stubs for
HEADERS = ["mach_port", "task", "thread_act", "mach_host", "host_priv", "host_security", "mach_vm", "vm_map",
           "clock", "clock_priv", "processor", "processor_set", "mach_voucher", "memory_entry", "exc", "notify", "clock_reply"]


def read(p):
    with open(p, errors="replace") as f:
        return f.read()


def parse_header(name):
    h = read(os.path.join(INC, name + ".h"))
    ids = dict((n, int(i)) for n, i in re.findall(r'\{ "(\w+)", (\d+) \}', h))
    protos = {}
    for m in re.finditer(r"/\* (Routine|SimpleRoutine) (\w+) \*/.*?\n(?:kern_return_t|mig_external kern_return_t) (\w+)\s*\((.*?)\);", h, re.S):
        kind, rname, fname, args = m.groups()
        params = []
        for a in args.split(","):
            a = " ".join(a.split())
            if not a or a == "void":
                continue
            t, n = a.rsplit(" ", 1)
            while n.startswith("*"):
                t, n = t + " *", n[1:]
            params.append((t, n))
        protos[rname] = (kind == "SimpleRoutine", fname, params)
    structs = {}
    for m in re.finditer(r"typedef struct \{((?:(?!typedef struct).)*?)\} __(Request|Reply)__(\w+)_t __attribute__", h, re.S):
        body, kind, rname = m.groups()
        fields = []
        for line in body.splitlines():
            line = line.strip().rstrip(";")
            if not line or line.startswith("/*"):
                continue
            mm = re.match(r"(.+?)\s+(\w+)(\[(\d+)\])?$", line)
            if mm:
                fields.append((mm.group(1), mm.group(2), int(mm.group(4)) if mm.group(4) else None))
        structs[(kind, rname)] = fields
    return ids, protos, structs


def probe(routines):
    """offsetof/sizeof for every field, compiled against the SDK headers."""
    src = ["#include <mach/mach.h>", "#include <mach/mach_vm.h>", "#include <mach/host_priv.h>",
           "#include <mach/host_security.h>", "#include <mach/clock_priv.h>", "#include <mach/processor.h>",
           "#include <mach/processor_set.h>", "#include <mach/mach_voucher.h>", "#include <mach/memory_entry.h>", "#include <mach/exc.h>", "#include <mach/notify.h>", "#include <mach/clock_reply.h>",
           "#include <stdio.h>", "#include <stddef.h>"]
    for h in HEADERS:
        src.append(f'#define __MigTypeCheck 1\n#include <mach/{h}.h>')
    src.append("int main(void) {")
    for r, (structs) in routines.items():
        for kind in ("Request", "Reply"):
            fields = structs.get(kind)
            if fields is None:
                continue
            t = f"__{kind}__{r}_t"
            src.append(f'printf("S {kind} {r} %zu\\n", sizeof({t}));')
            for _, fname, _ in fields:
                src.append(f'printf("F {kind} {r} {fname} %zu %zu\\n", offsetof({t}, {fname}), sizeof((({t} *)0)->{fname}));')
    src.append("return 0; }")
    with tempfile.TemporaryDirectory() as d:
        c = os.path.join(d, "p.c")
        open(c, "w").write("\n".join(src))
        exe = os.path.join(d, "p")
        r = subprocess.run(["xcrun", "--sdk", "macosx", "clang", "-arch", "arm64", "-w", c, "-o", exe],
                           capture_output=True, text=True, env=dict(os.environ, DEVELOPER_DIR=DEV))
        if r.returncode:
            sys.stderr.write(r.stderr[-6000:])
            raise SystemExit("probe failed")
        out = subprocess.run([exe], capture_output=True, text=True, check=True).stdout
    sizes, offs = {}, {}
    for line in out.splitlines():
        p = line.split()
        if p[0] == "S":
            sizes[(p[1], p[2])] = int(p[3])
        else:
            offs[(p[1], p[2], p[3])] = (int(p[4]), int(p[5]))
    return sizes, offs


# .defs: port dispositions of arguments
DISP = {"mach_port_copy_send_t": "COPY_SEND", "mach_port_make_send_t": "MAKE_SEND", "mach_port_move_send_t": "MOVE_SEND",
        "mach_port_make_send_once_t": "MAKE_SEND_ONCE", "mach_port_move_send_once_t": "MOVE_SEND_ONCE",
        "mach_port_move_receive_t": "MOVE_RECEIVE", "mach_port_receive_t": "MOVE_RECEIVE", "mach_port_send_t": "COPY_SEND",
        "mach_port_send_once_t": "MOVE_SEND_ONCE", "mach_port_poly_t": "POLY", "mach_port_t": "COPY_SEND"}


def defs_types():
    alias = {}
    for f in os.listdir(INC):
        if f.endswith(".defs"):
            for m in re.finditer(r"\btype\s+(\w+)\s*=\s*(\w+)", read(os.path.join(INC, f))):
                alias.setdefault(m.group(1), m.group(2))
    return alias


def disposition(t, alias):
    seen = 0
    while t not in DISP and t in alias and seen < 20:
        t = alias[t]
        seen += 1
    return DISP.get(t)


def defs_args(alias):
    out = {}
    for f in os.listdir(INC):
        if not f.endswith(".defs"):
            continue
        txt = re.sub(r"/\*.*?\*/", "", read(os.path.join(INC, f)), flags=re.S)
        for m in re.finditer(r"\b(routine|simpleroutine)\s+(\w+)\s*\((.*?)\)\s*;", txt, re.S):
            args = {}
            for a in m.group(3).split(";"):
                a = " ".join(a.split())
                mm = re.match(r"(?:(in|out|inout|requestport|replyport|sreplyport|ureplyport|waittime|msgoption|msgseqno|serveraudittoken|servertoken)\s+)?(\w+)\s*:\s*(\w+)", a)
                if mm:
                    args[mm.group(2)] = disposition(mm.group(3), alias)
            out[m.group(2)] = args
    return out


def probe_types(types):
    """size and __builtin_classify_type of each parameter type"""
    src = ["#include <mach/mach.h>", "#include <mach/mach_vm.h>", "#include <mach/host_priv.h>",
           "#include <mach/host_security.h>", "#include <mach/clock_priv.h>", "#include <mach/processor.h>",
           "#include <mach/processor_set.h>", "#include <mach/mach_voucher.h>", "#include <mach/memory_entry.h>", "#include <mach/exc.h>", "#include <mach/notify.h>", "#include <mach/clock_reply.h>",
           "#include <stdio.h>", "int main(void) {"]
    for t in sorted(types):
        src.append(f'{{ {t} *p = 0; printf("{t} %zu %d\\n", sizeof(*p), __builtin_classify_type(*p)); }}')
    src.append("return 0; }")
    with tempfile.TemporaryDirectory() as d:
        c = os.path.join(d, "t.c")
        open(c, "w").write("\n".join(src))
        exe = os.path.join(d, "t")
        r = subprocess.run(["xcrun", "--sdk", "macosx", "clang", "-arch", "arm64", "-w", c, "-o", exe],
                           capture_output=True, text=True, env=dict(os.environ, DEVELOPER_DIR=DEV))
        if r.returncode:
            sys.stderr.write(r.stderr[-4000:])
            raise SystemExit("type probe failed")
        return subprocess.run([exe], capture_output=True, text=True, check=True).stdout


def main():
    if sys.argv[1:] == ["--types"]:
        types = set()
        for h in HEADERS:
            for _, (_, _, params) in parse_header(h)[1].items():
                types |= {t for t, _ in params if "*" not in t}
        print("# parameter types: name, size, __builtin_classify_type (generated by scripts/libsystem-mig-spec.py --types)")
        print(probe_types(types), end="")
        return
    alias = defs_types()
    dargs = defs_args(alias)
    allr = {}
    meta = {}
    for h in HEADERS:
        ids, protos, structs = parse_header(h)
        for r, (simple, fname, params) in protos.items():
            if r not in ids:
                continue
            st = {k: structs.get((k, r)) for k in ("Request", "Reply")}
            allr[r] = st
            meta[r] = (h, ids[r], simple, fname, params)
    sizes, offs = probe(allr)
    print("# MIG client layouts of the kernel interfaces (generated by scripts/libsystem-mig-spec.py")
    print("# from the macOS SDK; numbers and names only). Lines:")
    print("#   routine NAME ID simple|routine EXPORTED_NAME SUBSYSTEM")
    print("#   param TYPE NAME [disposition]")
    print("#   req|rep SIZE / field NAME OFFSET SIZE CTYPE [ARRAY_LEN]")
    for r in sorted(meta, key=lambda r: meta[r][1]):
        h, rid, simple, fname, params = meta[r]
        print(f"routine {r} {rid} {'simple' if simple else 'routine'} {fname} {h}")
        for t, n in params:
            d = dargs.get(r, {}).get(n)
            print(f"param {t.replace(' ', '')} {n}" + (f" {d}" if d else ""))
        for kind, tag in (("Request", "req"), ("Reply", "rep")):
            fields = allr[r].get(kind)
            if fields is None:
                continue
            print(f"{tag} {sizes[(kind, r)]}")
            for ctype, fname2, alen in fields:
                o, sz = offs[(kind, r, fname2)]
                print(f"field {fname2} {o} {sz} {ctype.replace(' ', '')}" + (f" {alen}" if alen else ""))
        print("end")


if __name__ == "__main__":
    main()
