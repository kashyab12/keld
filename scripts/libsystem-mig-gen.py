#!/usr/bin/env python3
"""Generate Sable's MIG client stubs (modules/sable/libsystem/kernel/mig_gen.c)
from modules/sable/libsystem/kernel/mig.spec (scripts/libsystem-mig-spec.py).
Routines libsystem_kernel already implements by hand (mach.c, which also
serve Sable's kernel) are skipped.

  python3 scripts/libsystem-mig-gen.py modules/sable/libsystem/kernel > modules/sable/libsystem/kernel/mig_gen.c
"""
import os
import re
import sys

DIR = sys.argv[1]
DISP = {"COPY_SEND": 19, "MAKE_SEND": 20, "MOVE_SEND": 17, "MAKE_SEND_ONCE": 21, "MOVE_SEND_ONCE": 18, "MOVE_RECEIVE": 16}
# out-of-line request data: bytes per element of the count argument
OOL_ELEM = {("kmod_control", "data"): 1, ("kext_request", "request_data"): 1, ("mach_port_construct", "options"): 24,
            ("task_set_emulation_vector", "emulation_vector"): 8, ("task_register_dyld_image_infos", "dyld_images"): 40,
            ("task_unregister_dyld_image_infos", "dyld_images"): 40, ("vm_write", "data"): 1, ("mach_vm_write", "data"): 1}
DISP_OVERRIDE = {("clock_alarm", "alarm_port"): "MAKE_SEND_ONCE", ("task_resume2", "suspend_token"): "MOVE_SEND_ONCE"}
# interfaces whose destination is a user's port, not a kernel object
USER_PORT_SUBSYSTEMS = {"exc", "clock_reply"}


def load():
    rs, cur, kind = [], None, None
    for line in open(os.path.join(DIR, "mig.spec")):
        p = line.split()
        if not p or p[0].startswith("#"):
            continue
        if p[0] == "routine":
            cur = {"name": p[1], "id": int(p[2]), "simple": p[3] == "simple", "export": p[4], "params": [],
                   "req": None, "rep": None, "sub": p[5] if len(p) > 5 else ""}
            rs.append(cur)
        elif p[0] == "param":
            cur["params"].append({"type": p[1], "name": p[2], "disp": p[3] if len(p) > 3 else None})
        elif p[0] in ("req", "rep"):
            kind = p[0]
            cur[kind] = {"size": int(p[1]), "fields": []}
        elif p[0] == "field":
            cur[kind]["fields"].append({"name": p[1], "off": int(p[2]), "size": int(p[3]), "type": p[4],
                                        "n": int(p[5]) if len(p) > 5 else None})
    return rs


def existing():
    names = set()
    for f in os.listdir(DIR):
        if f.endswith(".c") and f != "mig_gen.c":
            names |= set(re.findall(r"EXPORT [^;{]*?\b(\w+)\s*\(", open(os.path.join(DIR, f)).read()))
    for line in open(os.path.join(DIR, "syscalls.tab")):
        if line.strip() and not line.startswith("#"):
            names.add(line.split()[0][1:])
    return names


def ctype(p):
    t = p["type"]
    if "*" in t:
        return "void *"
    return None  # resolved by the probe sizes below


def gen(r, sizes):
    params = r["params"]
    pmap = {p["name"]: p for p in params}
    out = []
    sig = []
    for p in params:
        t = sizes.get(p["name"])
        sig.append(f"{t} {p['name']}")
    out.append(f"EXPORT kern_return_t {r['export']}({', '.join(sig) if sig else 'void'}) {{")
    req, rep = r["req"], r["rep"]
    bufsize = max(req["size"], rep["size"] if rep else 0) + 68 + 8
    out.append(f"  union {{ mach_msg_header_t h; unsigned char b[{bufsize}]; }} __attribute__((aligned(8))) m;")
    out.append("  sable_bzero(&m, sizeof(m));")
    out.append("  long d = 0; (void)d;")
    dest = params[0]["name"]
    ndesc = sum(1 for f in req["fields"] if f["type"].endswith("descriptor_t"))
    for f in req["fields"][1:]:
        n, o, sz, t = f["name"], f["off"], f["size"], f["type"]
        at = f"m.b + {o} + d"
        if t == "mach_msg_body_t":
            out.append(f"  {{ uint32_t c = {ndesc}; sable_copy({at}, &c, 4); }}")
        elif t == "NDR_record_t":
            out.append(f"  sable_copy({at}, &NDR_record, 8);")
        elif t == "mach_msg_port_descriptor_t":
            disp = DISP_OVERRIDE.get((r["name"], n)) or (pmap.get(n, {}).get("disp")) or "COPY_SEND"
            if n + "Poly" in pmap:
                disp = "POLY"
            dv = f"((uint32_t){n}Poly & 0xff)" if disp == "POLY" else str(DISP[disp])
            val = f"*(const uint32_t *){n}" if "*" in pmap.get(n, {}).get("type", "") else f"(uint32_t){n}"
            out.append(f"  {{ uint32_t w[3] = {{{val}, 0, ({dv}) << 16}}; sable_copy({at}, w, 12); }}")
        elif t == "mach_msg_ool_descriptor_t":
            el = OOL_ELEM.get((r["name"], n), 1)
            if n + "Cnt" not in pmap:
                cv = "1"  # a single fixed-size object: el is its size
            elif "*" in pmap[n + "Cnt"]["type"]:
                cv = f"*(const uint32_t *){n}Cnt"
            else:
                cv = f"(uint32_t){n}Cnt"
            out.append(f"  {{ uint64_t a = (uint64_t)(uintptr_t){n}; uint32_t w[2] = {{(1u << 24) | (1u << 8), {cv} * {el}}};"
                       f" sable_copy({at}, &a, 8); sable_copy({at} + 8, w, 8); }}")
        elif t == "mach_msg_ool_ports_descriptor_t":
            out.append(f"  {{ uint64_t a = (uint64_t)(uintptr_t){n}; uint32_t w[2] = {{(2u << 24) | ({DISP['COPY_SEND']}u << 16) | (1u << 8), (uint32_t){n}Cnt}};"
                       f" sable_copy({at}, &a, 8); sable_copy({at} + 8, w, 8); }}")
        elif f["n"] is not None and n not in pmap:
            out.append(f"  /* {n}: padding */")
        elif f["n"] is not None:
            # inline array of n elements; only the count given is sent and later fields move down
            el = sz // f["n"]
            cnt = f"{n}Cnt" if f"{n}Cnt" in pmap else str(f["n"])
            if t == "char":
                if f"{n}Cnt" in pmap:
                    out.append(f"  {{ size_t c = {cnt} > {f['n']} ? {f['n']} : {cnt}; sable_copy({at}, {n}, c);"
                               f" d -= ({f['n']} - (long)((c + 3) & ~3ul)); }}")
                else:
                    out.append(f"  {{ size_t c = 0; while (c < {f['n'] - 1} && ((const char *){n})[c]) c++; sable_copy({at}, {n}, c);"
                               f" }}")
            else:
                out.append(f"  {{ uint32_t c = (uint32_t)({cnt}); if (c > {f['n']}) return MIG_ARRAY_TOO_LARGE;"
                           f" sable_copy({at}, {n}, (size_t)c * {el}); d -= (long)({f['n']} - c) * {el}; }}")
        elif n in pmap:
            p = pmap[n]
            if "*" in p["type"]:
                out.append(f"  sable_copy({at}, {n}, {sz});")
            else:
                out.append(f"  {{ __typeof__({n}) v = {n}; sable_copy({at}, &v, {sz}); }}")
        elif n.endswith("Offset"):
            pass  # variable strings start at offset 0
        elif n.endswith("Cnt") and n[:-3] in pmap and pmap[n[:-3]]["type"] in ("char*", "constchar*"):
            out.append(f"  {{ uint32_t c = 0; while (c < 1023 && ((const char *){n[:-3]})[c]) c++; c++; sable_copy({at}, &c, 4); }}")
        else:
            out.append(f"  /* {n}: not an argument */")
    ddisp = DISP_OVERRIDE.get((r["name"], dest)) or params[0]["disp"] or "COPY_SEND"
    if dest + "Poly" in pmap:
        ddisp = "POLY"
    dbits = f"((uint32_t){dest}Poly & 0xff)" if ddisp == "POLY" else str(DISP[ddisp])
    bits = f"MACH_MSGH_BITS({dbits}, {0 if r['simple'] else 21})"
    if ndesc:
        bits += " | MACH_MSGH_BITS_COMPLEX"
    out.append(f"  m.h.msgh_bits = {bits};")
    out.append(f"  m.h.msgh_remote_port = {dest};")
    out.append(f"  m.h.msgh_id = {r['id']};")
    out.append(f"  m.h.msgh_size = (mach_msg_size_t)({req['size']} + d);")
    mq = 1 if r.get("sub") in USER_PORT_SUBSYSTEMS else 0
    if r["simple"]:
        out.append(f"  return __sable_mig_send(&m.h, {mq});")
        out.append("}")
        return out
    out.append(f"  kern_return_t kr = __sable_mig_rpc(&m.h, sizeof(m), {r['id'] + 100}, {mq});")
    out.append("  if (kr) return kr;")
    out.append("  d = 0;")
    rf = rep["fields"]
    cnt_fields = {f["name"] for f in rf}
    for f in rf[1:]:
        n, o, sz, t = f["name"], f["off"], f["size"], f["type"]
        at = f"m.b + {o} + d"
        if n in ("NDR", "RetCode", "msgh_body"):
            continue
        p = pmap.get(n)
        if t == "mach_msg_port_descriptor_t":
            if p:
                out.append(f"  sable_copy({n}, {at}, 4);")
            if n + "Poly" in pmap:
                # a polymorphic port: its type is the descriptor's disposition
                out.append(f"  {{ uint32_t t = *(m.b + {o} + d + 10); sable_copy({n}Poly, &t, 4); }}")
        elif t in ("mach_msg_ool_descriptor_t", "mach_msg_ool_ports_descriptor_t"):
            if p:
                out.append(f"  {{ uint64_t a; sable_copy(&a, {at}, 8); *(void **){n} = (void *)(uintptr_t)a; }}")
                if t == "mach_msg_ool_ports_descriptor_t" and f"{n}Cnt" in pmap and f"{n}Cnt" not in cnt_fields:
                    out.append(f"  sable_copy({n}Cnt, {at} + 12, 4);")
        elif f["n"] is not None and p:
            el = sz // f["n"]
            if f"{n}Cnt" in cnt_fields and f"{n}Cnt" not in pmap:
                # an out string: as many bytes as the reply holds, terminated
                out.append(f"  {{ uint32_t c; sable_copy(&c, m.b + __cnt_{n} , 4); if (c > {f['n']}) c = {f['n']};"
                           f" sable_copy({n}, {at}, c); if (c < {f['n']}) ((char *){n})[c] = 0; else ((char *){n})[{f['n']} - 1] = 0;"
                           f" d -= (long)({f['n']} - ((c + 3) & ~3u)); }}")
            elif f"{n}Cnt" in cnt_fields:
                out.append(f"  {{ uint32_t c; sable_copy(&c, m.b + __cnt_{n} , 4); uint32_t cap = *(uint32_t *){n}Cnt;"
                           f" if (c > cap) {{ sable_copy({n}, {at}, (size_t)cap * {el}); *(uint32_t *){n}Cnt = c; return MIG_ARRAY_TOO_LARGE; }}"
                           f" sable_copy({n}, {at}, (size_t)c * {el}); *(uint32_t *){n}Cnt = c; d -= (long)({f['n']} - c) * {el}; }}")
            else:
                out.append(f"  sable_copy({n}, {at}, {sz});")
        elif p and "*" in p["type"]:
            out.append(f"  sable_copy({n}, {at}, {sz});")
        elif n.endswith("Cnt") and n in pmap and n[:-3] not in [x["name"] for x in rf if x["n"] is not None]:
            out.append(f"  sable_copy({n}, {at}, 4);")
    out.append("  return KERN_SUCCESS;")
    out.append("}")
    # the count of a reply array precedes it at a fixed place: record it
    text = "\n".join(out)
    for f in rf:
        if f["n"] is not None:
            cf = next((x for x in rf if x["name"] == f["name"] + "Cnt"), None)
            text = text.replace(f"__cnt_{f['name']} ", f"{cf['off'] if cf else 0} + d")
    return text.split("\n")


# On LP64 the vm_* calls of vm_map.defs are the mach_vm.defs routines under
# their old names (the 32-bit vm_map subsystem takes 32-bit addresses).
VM_ALIAS = {"vm_region_64": "mach_vm_region", "vm_region_recurse_64": "mach_vm_region_recurse",
            "vm_map_page_query": "mach_vm_page_query", "vm_map_64": "mach_vm_map"}


def lp64_aliases(rs):
    by = {r["name"]: r for r in rs}
    out = []
    for r in rs:
        if r["sub"] != "vm_map":
            out.append(r)
            continue
        m = by.get(VM_ALIAS.get(r["name"], "mach_" + r["name"]))
        if m and m["sub"] == "mach_vm" and len(m["params"]) == len(r["params"]):
            out.append(dict(m, name=r["name"], export=r["export"], sub="vm_map"))
        else:
            out.append(r)
    return out


def main():
    rs = lp64_aliases(load())
    have = existing()
    # parameter C types: pointer or the size the probe found for the type
    sizes_file = os.path.join(DIR, "mig.types")
    psize = {}
    seen_struct = set()
    for line in open(sizes_file):
        p = line.split()
        if len(p) == 3:
            psize[p[0]] = (int(p[1]), int(p[2]))
    print("/* MIG client stubs generated by scripts/libsystem-mig-gen.py from mig.spec. Do not edit. */")
    print('#include "sable_libsystem.h"')
    print("extern const NDR_record_t NDR_record;")
    print("kern_return_t __sable_mig_rpc(mach_msg_header_t *m, mach_msg_size_t max, int reply_id, int mq);")
    print("kern_return_t __sable_mig_send(mach_msg_header_t *m, int mq);")
    for line in open(sizes_file):
        p = line.split()
        if len(p) == 3 and p[2] == "12":
            print(f"struct sable_mig_s{p[1]} {{ unsigned char b[{p[1]}]; }};")
    apple = set()
    exports = os.path.join(DIR, "..", "conformance", "apple-exports.txt")
    for line in open(exports):
        if line.startswith("kernel "):
            apple.add(line.split()[1][1:])
    # libsystem_kernel also exports the plain MIG stubs behind the wrappers
    # that try a trap first, as _kernelrpc_NAME
    extra = []
    for r in rs:
        k = "_kernelrpc_" + r["name"]
        if k in apple and k not in have:
            extra.append(dict(r, export=k))
    n = 0
    for r in rs + extra:
        if r["export"] in have or not r["rep"] and not r["simple"]:
            continue
        sizes = {}
        ok = True
        for p in r["params"]:
            t = p["type"]
            if t.endswith("*"):
                sizes[p["name"]] = "void *"
                continue
            sz, cls = psize.get(t, psize.get(t[5:], (None, None)) if t.startswith("const") else (None, None))
            if sz is None:
                ok = False
                break
            if cls == 5:
                sizes[p["name"]] = "void *"
            elif cls in (1, 2, 4) or (cls == 0 and sz in (4, 8)):
                sizes[p["name"]] = "uint64_t" if sz == 8 else "uint32_t"
            elif cls == 12:
                sizes[p["name"]] = f"struct sable_mig_s{sz}"
            else:
                ok = False
                break
        if not ok:
            print(f"/* {r['export']}: parameter types not resolved */")
            continue
        print("\n".join(gen(r, sizes)))
        print()
        n += 1
    sys.stderr.write(f"{n} routines generated\n")


if __name__ == "__main__":
    main()
