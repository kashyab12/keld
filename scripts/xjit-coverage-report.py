#!/usr/bin/env python3
"""Render the tables of evidence/xjit/coverage.md from the coverage JSONs.

usage: scripts/xjit-coverage-report.py STATIC.json [DYNAMIC.json] > tables.md
The prose of coverage.md is written by hand around this output.
"""

import json
import sys
from collections import Counter

sys.path.insert(0, __import__("os").path.dirname(__file__))
from xjit_classify import group_of  # noqa: E402

st = json.load(open(sys.argv[1]))
dy = json.load(open(sys.argv[2])) if len(sys.argv) > 2 else None
W = st.get("whole_cache") or st["named_total"]
N = st["named_total"]


def pct(n, t):
    return 100.0 * n / t if t else 0.0


def f(x):
    return "%.2f" % x if x >= 0.01 or x == 0 else "<0.01"


def share(d, k):
    return pct(d["classes"].get(k, 0), d["total"] if "total" in d else d["samples"])


def dshare(d, k):
    return pct(d["classes"].get(k, 0), d["samples"]) if d else 0.0


DA = dy["all"] if dy else None
DX = dy["all_excluding_dyld_sim"] if dy else None
out = []
p = out.append

# ---- classes ranked ----
p("### Classes ranked by whole-cache static share\n")
p("| # | class | static % (whole cache) | static % (named images) | dynamic % (all guest) | dynamic % (guest minus dyld_sim) |")
p("|---:|---|---:|---:|---:|---:|")
allk = set(W["classes"]) | set(N["classes"]) | (set(DA["classes"]) if DA else set())
ranked = sorted(allk, key=lambda k: -W["classes"].get(k, 0))
for i, k in enumerate(ranked[:60], 1):
    p("| %d | `%s` | %s | %s | %s | %s |" % (i, k, f(share(W, k)), f(share(N, k)), f(dshare(DA, k)), f(dshare(DX, k))))
rest = ranked[60:]
p("| | %d more classes | %s | %s | %s | %s |\n" % (
    len(rest), f(sum(share(W, k) for k in rest)), f(sum(share(N, k) for k in rest)),
    f(sum(dshare(DA, k) for k in rest)), f(sum(dshare(DX, k) for k in rest))))

if DA:
    p("### Classes ranked by dynamic share (guest samples)\n")
    p("| # | class | dynamic % (all guest) | dynamic % (guest minus dyld_sim) | static % (whole cache) |")
    p("|---:|---|---:|---:|---:|")
    for i, k in enumerate(sorted(DA["classes"], key=lambda k: -DA["classes"][k])[:30], 1):
        p("| %d | `%s` | %s | %s | %s |" % (i, k, f(dshare(DA, k)), f(dshare(DX, k)), f(share(W, k))))
    p("")


def groups(d, tot):
    g = Counter()
    for k, v in d["classes"].items():
        g[group_of(k)] += v
    return {k: pct(v, tot) for k, v in g.items()}


p("### Top-level groups\n")
gw, gn = groups(W, W["total"]), groups(N, N["total"])
gd = groups(DA, DA["samples"]) if DA else {}
gx = groups(DX, DX["samples"]) if DX else {}
p("| group | static % (whole cache) | static % (named) | dynamic % (all guest) | dynamic % (minus dyld_sim) |")
p("|---|---:|---:|---:|---:|")
for k in sorted(set(gw) | set(gd), key=lambda k: -gw.get(k, 0)):
    p("| %s | %s | %s | %s | %s |" % (k, f(gw.get(k, 0)), f(gn.get(k, 0)), f(gd.get(k, 0)), f(gx.get(k, 0))))
p("")

# ---- per image ----
SIMD_FAMS = ["simd.mov_reg", "simd.movi", "simd.dup_ins_umov", "simd.int_arith", "simd.logic", "simd.compare",
             "simd.shift", "simd.widen_narrow", "simd.fp", "simd.by_element", "simd.permute", "simd.tbl_tbx",
             "simd.across_lanes", "simd.struct_ldst", "simd.ldst_q", "simd.scalar_int"]


def fam(k):
    for s in SIMD_FAMS:
        if k == s or k.startswith(s + "."):
            return s
    return None


p("### Per image: totals, FP/SIMD share, block length\n")
p("| image | instructions | AdvSIMD % | FP scalar % | FP/SIMD ld/st (fp+q) % | LSE | excl | ldar/ldapr/stlr | insns per branch (all / excl. calls) |")
p("|---|---:|---:|---:|---:|---:|---:|---:|---|")
imgs = st["images"]
order = sorted(imgs, key=lambda n: -imgs[n]["total"])
for n in order:
    d = imgs[n]
    t = d["total"]
    if not t:
        p("| %s | 0 (empty __text in the sim cache: the host copy is loaded instead) | | | | | | | |" % n)
        continue
    c = d["classes"]
    simd = sum(v for k, v in c.items() if k.startswith("simd.") and not k.startswith(("simd.ldst_q", "simd.struct")))
    fps = sum(v for k, v in c.items() if k.startswith("fp_scalar"))
    fpl = sum(v for k, v in c.items() if k.startswith(("ldst.fp", "simd.ldst_q", "simd.struct")))
    lse = sum(v for k, v in c.items() if k.startswith("lse"))
    ex = sum(v for k, v in c.items() if k.startswith("excl"))
    ar = sum(v for k, v in c.items() if k.startswith("acqrel"))
    p("| %s | %d | %s | %s | %s | %d | %d | %d | %.2f / %.2f |" % (
        n, t, f(pct(simd, t)), f(pct(fps, t)), f(pct(fpl, t)), lse, ex, ar,
        t / max(d["cf_all"], 1), t / max(d["cf_term"], 1)))
p("| **whole cache** (%d images) | %d | | | | %d | %d | %d | %.2f / %.2f |\n" % (
    W.get("images", 0), W["total"], sum(v for k, v in W["classes"].items() if k.startswith("lse")),
    sum(v for k, v in W["classes"].items() if k.startswith("excl")),
    sum(v for k, v in W["classes"].items() if k.startswith("acqrel")),
    W["total"] / W["cf_all"], W["total"] / W["cf_term"]))

p("### AdvSIMD families per image (% of the image's instructions)\n")
simd_imgs = sorted([n for n in order if imgs[n]["total"]],
                   key=lambda n: -sum(v for k, v in imgs[n]["classes"].items() if k.startswith("simd.")) / imgs[n]["total"])
p("| family | " + " | ".join(simd_imgs) + " | whole cache |")
p("|---|" + "---:|" * (len(simd_imgs) + 1))
for s in SIMD_FAMS:
    row = []
    for n in simd_imgs + [None]:
        d = imgs[n] if n else W
        v = sum(c for k, c in d["classes"].items() if fam(k) == s)
        row.append(f(pct(v, d["total"])))
    p("| `%s` | %s |" % (s, " | ".join(row)))
p("")

# ---- registers ----
p("### General-register operand frequency (whole cache, w and x views merged)\n")
regs = W["regs"]
tot = sum(regs.values())
base = W["base_regs"]
btot = sum(base.values())
p("| rank | register | % of GPR operands | cumulative % | % of address bases |")
p("|---:|---|---:|---:|---:|")
cum = 0
for i, (r, v) in enumerate(sorted(regs.items(), key=lambda x: -x[1]), 1):
    cum += pct(v, tot)
    p("| %d | %s | %s | %s | %s |" % (i, r, f(pct(v, tot)), f(cum), f(pct(base.get(r, 0), btot))))
p("\nGPR operands per instruction: %.2f. `zr` is xzr/wzr, `sp` is sp/wsp; x29 = fp, x30 = lr.\n" % (tot / W["total"]))
if DA:
    dr = DA["regs"]
    dt = sum(dr.values())
    p("Dynamic register ranking (all guest samples): " + ", ".join(
        "%s %s%%" % (r, f(pct(v, dt))) for r, v in sorted(dr.items(), key=lambda x: -x[1])[:16]) + ".\n")

# ---- flags ----
p("### Flags\n")
for name, d in (("whole cache", W), ("named images", N)):
    s = d["setters"]
    sn = d["setter_next_consumer"]
    fate = d["setter_fate"]
    ft = sum(fate.values())
    p("- %s: %d flag setters (%d integer, %d FP compare); %s%% of integer setters and %s%% of FP setters are "
      "immediately followed by a flag consumer; %s%% of consumers immediately follow a setter. "
      "Setter fate within its block: consumed %s%%, overwritten by another setter before any read %s%%, "
      "block ends with flags unread %s%%. Distance setter -> first consumer: %s." % (
          name, s.get("int", 0) + s.get("fp", 0), s.get("int", 0), s.get("fp", 0),
          f(pct(sn.get("int", 0), s.get("int", 0))), f(pct(sn.get("fp", 0), s.get("fp", 0))),
          f(pct(d["consumer_prev_setter"], d["consumers"])),
          f(pct(fate.get("live", 0), ft)), f(pct(fate.get("dead_overwritten", 0), ft)),
          f(pct(fate.get("escape_at_branch", 0) + fate.get("escape_at_end", 0), ft)),
          ", ".join("%s: %s%%" % (k if k != "8" else ">=8", f(pct(v, fate.get("live", 1))))
                    for k, v in sorted(d["setter_dist"].items(), key=lambda x: int(x[0])))))
p("")

# ---- features ----
p("### Feature presence (whole cache, static counts)\n")
c = W["classes"]


def sumc(*pre):
    return sum(v for k, v in c.items() if k.startswith(pre))


rows = [
    ("LSE atomics (cas/casp/swp/ld<op>/st<op>)", sumc("lse")),
    ("  of which casp", sumc("lse.casp")),
    ("exclusives (ldxr/stxr/ldaxr/stlxr/ldxp/stxp/clrex)", sumc("excl")),
    ("acquire/release (ldar/stlr)", sumc("acqrel.ldar", "acqrel.stlr")),
    ("RCpc ldapr/ldapur", sumc("acqrel.ldapr")),
    ("barriers", sumc("barrier")),
    ("PAC hint-space (paciasp/autiasp/bti/xpaclri...)", sumc("pac.hint")),
    ("PAC non-hint (retab/braa/blraa/ldraa/pacia...)", sumc("pac.nonhint")),
    ("crypto (aes/sha/sha3/pmull.1q)", sumc("crypto")),
    ("crc32", sumc("crc32")),
    ("dotprod (sdot/udot)", c.get("dotprod", 0)),
    ("i8mm", c.get("i8mm", 0)),
    ("bf16", c.get("bf16", 0)),
    ("FP16 arithmetic (h-register or .4h/.8h FP ops; tag)", W["tags"].get("fp16", 0)),
    ("FP16 conversions (fcvt to/from h, fcvtl/fcvtn .4h/.8h; tag)", W["tags"].get("fp16_convert", 0)),
    ("h-register FP loads/stores (tag)", W["tags"].get("fp16_ldst", 0)),
    ("SVE/SME", c.get("sve_sme", 0)),
    ("MTE (irg/gmi/ldg/stg/st2g)", c.get("mte", 0)),
    ("compare-and-branch cb<cc> (FEAT_CMPBR)", c.get("branch.cmpbr", 0)),
    ("brk (traps: Swift/ObjC runtime checks)", c.get("system.brk", 0)),
    ("udf non-zero", c.get("system.udf", 0)),
    ("udf #0 (padding)", c.get("padding.udf0", 0)),
    ("svc", c.get("system.svc", 0)),
    ("<unknown> (undecodable with +all)", c.get("unknown", 0)),
    ("other.* (decoded, unclassified)", sumc("other")),
]
p("| feature | whole cache | % of whole cache |\n|---|---:|---:|")
for name, v in rows:
    nk = name
    p("| %s | %d | %s |" % (nk, v, f(pct(v, W["total"]))))
p("")
host = {k: v for k, v in imgs.items() if k.startswith("host:")}
if host:
    p("Host libraries (macOS arm64 slices dyld_sim loads): " + "; ".join(
        "%s %d insns, %s" % (k[5:], v["total"], ", ".join(
            "%s %d" % (kk, vv) for kk, vv in sorted(v["classes"].items(), key=lambda x: -x[1])
            if kk.startswith(("lse", "excl", "acqrel", "barrier", "system.svc", "system.mrs", "system.msr", "sve", "mte", "pac", "branch.cmpbr"))))
        for k, v in sorted(host.items())) + ".\n")

p("### System registers (mrs/msr, whole cache + host libraries)\n")
sr = Counter()
for d in [W] + list(host.values()):
    for k, v in d["classes"].items():
        if k.startswith(("system.mrs", "system.msr")):
            sr[k[7:]] += v
p(", ".join("`%s` %d" % (k, v) for k, v in sr.most_common()) + ".\n")

p("### Top 60 mnemonics (whole cache; Apple syntax, arrangement suffix kept)\n")
m = W["mnemonics"]
p(", ".join("`%s` %s" % (k, f(pct(v, W["total"]))) for k, v in sorted(m.items(), key=lambda x: -x[1])[:60]) + ".\n")

# ---- tiers ----
p("### Tiered priority list\n")
dyn = DA["classes"] if DA else {}
dt = DA["samples"] if DA else 1
dxs = DX["classes"] if DX else {}
dxt = DX["samples"] if DX else 1
score = {k: max(share(W, k), pct(dyn.get(k, 0), dt), pct(dxs.get(k, 0), dxt)) for k in allk}
seq = sorted(allk, key=lambda k: -score[k])
cum_s = cum_d = 0.0
tier = 1
p("Order: by the larger of whole-cache static share and dynamic share. Tier 1 runs until 95% of static "
  "instructions and 95% of dynamic samples are covered; tier 2 until 99.9% of both; tier 3 is the rest "
  "(rare, but most of it is needed for correctness: atomics, barriers, system registers, traps).\n")
p("| tier | class | static % | cum. static % | dynamic % | cum. dynamic % |\n|---|---|---:|---:|---:|---:|")
for k in seq:
    s1 = share(W, k)
    d1 = pct(dyn.get(k, 0), dt)
    cum_s += s1
    cum_d += d1
    p("| %d | `%s` | %s | %s | %s | %s |" % (tier, k, f(s1), f(cum_s), f(d1), f(cum_d)))
    if tier == 1 and cum_s >= 95 and cum_d >= 95:
        tier = 2
    elif tier == 2 and cum_s >= 99.9 and cum_d >= 99.9:
        tier = 3
p("")
print("\n".join(out))
