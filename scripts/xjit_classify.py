"""ARM64 instruction classifier for the xjit coverage study (stdlib only).

Input is llvm-objdump's Apple-syntax disassembly (one instruction per line,
`--no-leading-addr`: "<hexword>\t<mnemonic>\t<operands>"). Each instruction
gets one primary translator class ("group.sub") plus optional feature tags
(fp16, bf16, ...). Stats accumulate in a Stats object and merge across
processes. Only counts and mnemonics leave this module, never listings.
"""

import re
from collections import Counter

GPR_RE = re.compile(r"(?<![\w.])(?:([xw])(\d{1,2})|(w?sp)|([xw]zr))(?![\w\[])")
HEXLIT_RE = re.compile(r"#?-?0x[0-9a-f]+|<[^>]*>")
FPREG_RE = re.compile(r"(?<![\w.])([bhsdq])(\d{1,2})(?![\w])")
VREG_RE = re.compile(r"(?<![\w.])v(\d{1,2})(?![\w])")
SVE_RE = re.compile(r"(?<![\w.])(?:z\d{1,2}|p\d{1,2}(?:/[mz])?|za\w*)(?![\w])")

MTE = {"irg", "gmi", "ldg", "stg", "st2g", "stzg", "stz2g", "addg", "subg", "subp", "subps", "ldgm",
       "stgm", "stzgm", "stgp"}
CMPBR_RE = re.compile(r"^cb(b|h)?(gt|ge|hi|hs|eq|ne|lt|le|lo|ls)$")
SVE_NAMES = {"ptrue", "pfalse", "whilelo", "whilelt", "rdvl", "addvl", "addpl", "cntd", "cntw", "cnth",
             "cntb", "incb", "inch", "incw", "incd", "decb", "dech", "decw", "decd", "smstart", "smstop"}
CONDS = {"eq", "ne", "hs", "cs", "lo", "cc", "mi", "pl", "vs", "vc", "hi", "ls", "ge", "lt", "gt", "le", "al", "nv"}

FLAG_SETTERS = {"adds", "subs", "cmp", "cmn", "tst", "ands", "bics", "negs", "ngcs", "adcs", "sbcs",
                "ccmp", "ccmn", "fcmp", "fcmpe", "fccmp", "fccmpe", "setf8", "setf16", "rmif", "cfinv",
                "axflag", "xaflag"}
FLAG_CONSUMERS = {"csel", "csinc", "csinv", "csneg", "cset", "csetm", "cinc", "cinv", "cneg", "fcsel",
                  "adc", "adcs", "sbc", "sbcs", "ngc", "ngcs", "ccmp", "ccmn", "fccmp", "fccmpe", "cfinv", "rmif"}
CALLS = {"bl", "blr", "blraa", "blrab", "blraaz", "blrabz"}
JUMPS = {"cbgt", "cbge", "cbhi", "cbhs", "cbeq", "cbne", "cblt", "cble", "cblo", "cbls", "b", "br", "ret", "cbz", "cbnz", "tbz", "tbnz", "braa", "brab", "braaz", "brabz", "retaa",
         "retab", "eret", "eretaa", "eretab"}
TRAPS = {"svc", "brk", "hlt", "udf"}

ALU = {"add", "sub", "and", "orr", "eor", "bic", "orn", "eon"}
MULDIV = {"mul": "mul", "madd": "madd_msub", "msub": "madd_msub", "mneg": "madd_msub",
          "smull": "long", "umull": "long", "smaddl": "long", "umaddl": "long", "smsubl": "long",
          "umsubl": "long", "smnegl": "long", "umnegl": "long", "smulh": "high", "umulh": "high",
          "sdiv": "div", "udiv": "div"}
BITFIELD = {"ubfx": "extract", "sbfx": "extract", "ubfiz": "insert_zero", "sbfiz": "insert_zero",
            "bfi": "bfi_bfxil", "bfxil": "bfi_bfxil", "bfc": "bfi_bfxil", "bfm": "bfm", "sbfm": "bfm",
            "ubfm": "bfm", "sxtb": "sign_zero_ext", "sxth": "sign_zero_ext", "sxtw": "sign_zero_ext",
            "uxtb": "sign_zero_ext", "uxth": "sign_zero_ext", "extr": "extr", "clz": "clz_cls",
            "cls": "clz_cls", "rev": "rev_rbit", "rev16": "rev_rbit", "rev32": "rev_rbit",
            "rev64": "rev_rbit", "rbit": "rev_rbit", "abs": "csc", "cnt": "csc", "ctz": "csc",
            "smax": "minmax", "smin": "minmax", "umax": "minmax", "umin": "minmax"}
EXCL = {"ldxr", "ldxrb", "ldxrh", "ldaxr", "ldaxrb", "ldaxrh", "stxr", "stxrb", "stxrh", "stlxr",
        "stlxrb", "stlxrh", "ldxp", "ldaxp", "stxp", "stlxp", "clrex"}
ACQREL = {"ldar", "ldarb", "ldarh", "stlr", "stlrb", "stlrh", "ldapr", "ldaprb", "ldaprh", "ldapur",
          "ldapurb", "ldapurh", "ldapursb", "ldapursh", "ldapursw", "stlur", "stlurb", "stlurh",
          "ldlar", "ldlarb", "ldlarh", "stllr", "stllrb", "stllrh"}
LSE_OPS = ("add", "clr", "eor", "set", "smax", "smin", "umax", "umin")
LSE_RE = re.compile(r"^(?:(cas)p?|swp|ld(?:%s)|st(?:%s))(a|al|l)?(b|h)?$" % ("|".join(LSE_OPS), "|".join(LSE_OPS)))
PAC_HINT = {"paciasp", "pacibsp", "autiasp", "autibsp", "paciaz", "pacibz", "autiaz", "autibz",
            "pacia1716", "pacib1716", "autia1716", "autib1716", "xpaclri", "bti", "pacm"}
PAC_NONHINT = {"pacia", "pacib", "pacda", "pacdb", "autia", "autib", "autda", "autdb", "paciza",
               "pacizb", "pacdza", "pacdzb", "autiza", "autizb", "autdza", "autdzb", "pacga", "xpaci",
               "xpacd", "braa", "brab", "braaz", "brabz", "blraa", "blrab", "blraaz", "blrabz",
               "retaa", "retab", "eretaa", "eretab", "ldraa", "ldrab"}
BARRIERS = {"dmb", "dsb", "isb", "sb", "csdb", "ssbb", "pssbb", "esb", "tsb", "dgh", "clrbhb"}
SYSTEM_HINTS = {"nop", "yield", "wfe", "wfi", "sev", "sevl", "hint", "wfet", "wfit", "chkfeat"}
SYSTEM_OTHER = {"sys", "sysl", "dc", "ic", "tlbi", "at", "hvc", "smc", "msr", "mrs", "svc", "brk",
                "hlt", "udf", "dcps1", "dcps2", "dcps3", "drps", "eret", "cfp", "dvp", "cpp", "gcsb"}
CRYPTO = {"aese": "aes", "aesd": "aes", "aesmc": "aes", "aesimc": "aes",
          "sha1c": "sha1", "sha1h": "sha1", "sha1m": "sha1", "sha1p": "sha1", "sha1su0": "sha1",
          "sha1su1": "sha1", "sha256h": "sha2", "sha256h2": "sha2", "sha256su0": "sha2",
          "sha256su1": "sha2", "sha512h": "sha512", "sha512h2": "sha512", "sha512su0": "sha512",
          "sha512su1": "sha512", "eor3": "sha3", "bcax": "sha3", "rax1": "sha3", "xar": "sha3",
          "sm3ss1": "sm", "sm3tt1a": "sm", "sm3tt1b": "sm", "sm3tt2a": "sm", "sm3tt2b": "sm",
          "sm3partw1": "sm", "sm3partw2": "sm", "sm4e": "sm", "sm4ekey": "sm",
          "pmull": "pmull", "pmull2": "pmull"}
BF16 = {"bfcvt", "bfcvtn", "bfcvtn2", "bfdot", "bfmmla", "bfmlalb", "bfmlalt", "bfmlal", "bfmlal2"}
DOT = {"sdot": "dotprod", "udot": "dotprod", "usdot": "i8mm", "sudot": "i8mm", "smmla": "i8mm",
       "ummla": "i8mm", "usmmla": "i8mm"}

FP_ARITH = {"fadd", "fsub", "fmul", "fdiv", "fnmul", "fneg", "fabs", "fsqrt", "fabd", "fmulx",
            "frecpe", "frecps", "frecpx", "frsqrte", "frsqrts"}
FP_MINMAX = {"fmax", "fmin", "fmaxnm", "fminnm"}
FP_FMA = {"fmadd", "fmsub", "fnmadd", "fnmsub"}
FP_CMP = {"fcmp", "fcmpe", "fccmp", "fccmpe"}
FP_ROUND = {"frinta", "frinti", "frintm", "frintn", "frintp", "frintx", "frintz", "frint32x",
            "frint32z", "frint64x", "frint64z"}
FP_CVT_RE = re.compile(r"^(fcvt[amnpz]?[su]?|fcvtx?n2?|fcvtl2?|fcvtxn|scvtf|ucvtf|fjcvtzs)$")
FP_VEC_CMP = {"fcmeq", "fcmge", "fcmgt", "fcmle", "fcmlt", "facge", "facgt", "facle", "faclt"}

SIMD_INT = {"add", "sub", "mul", "mla", "mls", "neg", "abs", "sqadd", "uqadd", "sqsub", "uqsub",
            "suqadd", "usqadd", "shadd", "uhadd", "shsub", "uhsub", "srhadd", "urhadd", "sabd", "uabd",
            "saba", "uaba", "addp", "smax", "smin", "umax", "umin", "smaxp", "sminp", "umaxp",
            "uminp", "sqdmulh", "sqrdmulh", "sqrdmlah", "sqrdmlsh", "cnt", "clz", "cls", "rbit",
            "sqabs", "sqneg", "urecpe", "ursqrte", "pmul"}
SIMD_LOGIC = {"and", "orr", "eor", "bic", "orn", "not", "mvn", "bsl", "bit", "bif"}
SIMD_CMP = {"cmeq", "cmge", "cmgt", "cmhi", "cmhs", "cmle", "cmlt", "cmtst"}
SIMD_SHIFT = {"shl", "ushr", "sshr", "usra", "ssra", "ushl", "sshl", "urshr", "srshr", "ursra",
              "srsra", "sli", "sri", "sqshl", "uqshl", "sqshlu", "urshl", "srshl", "sqrshl", "uqrshl"}
SIMD_WIDE = {"xtn", "xtn2", "sqxtn", "sqxtn2", "uqxtn", "uqxtn2", "sqxtun", "sqxtun2", "shrn",
             "shrn2", "rshrn", "rshrn2", "sqshrn", "sqshrn2", "uqshrn", "uqshrn2", "sqrshrn",
             "sqrshrn2", "uqrshrn", "uqrshrn2", "sqshrun", "sqshrun2", "sqrshrun", "sqrshrun2",
             "ushll", "ushll2", "sshll", "sshll2", "uxtl", "uxtl2", "sxtl", "sxtl2", "shll", "shll2",
             "saddl", "saddl2", "uaddl", "uaddl2", "ssubl", "ssubl2", "usubl", "usubl2", "saddw",
             "saddw2", "uaddw", "uaddw2", "ssubw", "ssubw2", "usubw", "usubw2", "smull", "smull2",
             "umull", "umull2", "smlal", "smlal2", "umlal", "umlal2", "smlsl", "smlsl2", "umlsl",
             "umlsl2", "sqdmull", "sqdmull2", "sqdmlal", "sqdmlal2", "sqdmlsl", "sqdmlsl2", "addhn",
             "addhn2", "raddhn", "raddhn2", "subhn", "subhn2", "rsubhn", "rsubhn2", "uaddlp",
             "saddlp", "uadalp", "sadalp", "sabal", "sabal2", "uabal", "uabal2", "sabdl", "sabdl2",
             "uabdl", "uabdl2"}
SIMD_PERM = {"zip1", "zip2", "uzp1", "uzp2", "trn1", "trn2", "ext", "rev16", "rev32", "rev64"}
SIMD_ACROSS = {"addv", "saddlv", "uaddlv", "smaxv", "sminv", "umaxv", "uminv", "fmaxv", "fminv",
               "fmaxnmv", "fminnmv"}
SIMD_FP_EXTRA = {"fmla", "fmls", "fmaxp", "fminp", "faddp", "fmaxnmp", "fminnmp", "fcadd", "fcmla"}
SIMD_STRUCT = re.compile(r"^(ld|st)([1-4])(r)?$")
LDST_RE = re.compile(r"^(ld|st)(n?p|p?sw|ur|r|tr)(s?[bhw])?$")


def _fp_prec(ops):
    m = FPREG_RE.search(ops)
    return m.group(1) if m else "?"


def _addr_form(mn, ops):
    """Addressing form of a load/store whose operands are `ops`."""
    i = ops.find("[")
    if i < 0:
        return "literal"
    tail = ops[i:]
    if tail.endswith("]!"):
        return "pre"
    if "], " in tail:
        return "post"
    inner = tail[1:tail.find("]")]
    parts = inner.split(", ")
    if len(parts) >= 2 and not parts[1].startswith("#"):
        return "regoff"
    if "ur" in mn[2:5] and mn not in ("ldr", "str"):
        return "unscaled"
    return "imm"


def classify(mn, ops):
    """Return (primary_class, tags_tuple) for one instruction."""
    if mn == "<unknown>":
        return "unknown", ()
    base, _, suf = mn.partition(".")
    tags = []
    if SVE_RE.search(ops) or base in SVE_NAMES:
        return "sve_sme", ("sve",)
    if base in MTE:
        return "mte", ("mte",)
    if CMPBR_RE.match(base):
        return "branch.cmpbr", ("cmpbr",)
    if base == "b" and suf in CONDS or base == "bc":
        return "flag_use.bcond", ()
    has_v = bool(VREG_RE.search(ops)) or (suf != "" and base not in ("b",))

    # --- integer / control ---
    if not has_v:
        if base in ("b", "bl", "br", "blr", "ret", "cbz", "cbnz", "tbz", "tbnz"):
            return "branch." + {"cbnz": "cbz", "tbnz": "tbz"}.get(base, base), ()
        if base in ("adr", "adrp"):
            return "int_alu.pcrel", ()
        if base in ("movz", "movn", "movk"):
            return "int_alu.movwide", ()
        if base == "mov":
            if FPREG_RE.search(ops):
                pass  # fall through to FP handling (mov d0, v1[1] handled with has_v)
            elif "#" in ops:
                return "int_alu.mov_imm", ()
            else:
                return "int_alu.mov_reg", ()
        if base in ALU or base in ("mvn", "neg"):
            if FPREG_RE.search(ops):
                return "simd.int_arith", ("scalar",)
            parts = ops.split(", ")
            if base in ("mvn", "neg"):
                return "int_alu.shifted" if len(parts) > 2 else "int_alu.reg", ()
            if len(parts) >= 3 and parts[2].startswith("#"):
                return "int_alu.imm", ()
            if len(parts) >= 4:
                return "int_alu.extended" if parts[3][:3] in ("uxt", "sxt") else "int_alu.shifted", ()
            return "int_alu.reg", ()
        if base in ("lsl", "lsr", "asr", "ror"):
            if FPREG_RE.search(ops):
                return "simd.shift", ("scalar",)
            if "#" in ops:
                return "bitfield.shift_imm", ()
            return "int_alu.shift_reg", ()
        if base in ("lslv", "lsrv", "asrv", "rorv"):
            return "int_alu.shift_reg", ()
        if base in ("cmp", "cmn"):
            parts = ops.split(", ")
            if parts[1].startswith("#"):
                return "flag_set.cmp_imm", ()
            if len(parts) >= 3:
                return ("flag_set.cmp_extended" if parts[2][:3] in ("uxt", "sxt") else "flag_set.cmp_shifted"), ()
            return "flag_set.cmp_reg", ()
        if base in ("tst", "ands", "bics"):
            return "flag_set.tst_ands", ()
        if base in ("adds", "subs", "negs"):
            return "flag_set.adds_subs", ()
        if base in ("ccmp", "ccmn"):
            return "flag_set.ccmp", ()
        if base in ("setf8", "setf16", "rmif", "cfinv", "axflag", "xaflag"):
            return "flag_set.flagm", ()
        if base in ("csel", "csinc", "csinv", "csneg"):
            return "flag_use.csel", ()
        if base in ("cset", "csetm"):
            return "flag_use.cset", ()
        if base in ("cinc", "cinv", "cneg"):
            return "flag_use.cinc_cneg", ()
        if base in ("adc", "adcs", "sbc", "sbcs", "ngc", "ngcs"):
            return "flag_use.adc_sbc", ()
        if base in MULDIV:
            return "muldiv." + MULDIV[base], ()
        if base in BITFIELD and not FPREG_RE.search(ops):
            return "bitfield." + BITFIELD[base], ()
        if base in EXCL:
            return "excl." + ("clrex" if base == "clrex" else ("pair" if base.endswith("p") else ("load" if base.startswith("ld") else "store"))), ()
        if base in ACQREL:
            if base.startswith("ldap"):
                return "acqrel.ldapr", ()
            return "acqrel." + ("ldar" if base.startswith("ld") else "stlr"), ()
        if base.startswith("crc32"):
            return "crc32." + ("crc32c" if base.startswith("crc32c") else "crc32"), ()
        lm = LSE_RE.match(base)
        if lm and "[" in ops:
            if base.startswith("casp"):
                return "lse.casp", ()
            if lm.group(1):
                return "lse.cas", ()
            if base.startswith("swp"):
                return "lse.swp", ()
            return "lse." + ("ldop" if base.startswith("ld") else "stop"), ()
        if base in PAC_HINT:
            return "pac.hint", ()
        if base in PAC_NONHINT:
            return "pac.nonhint", ()
        if base in BARRIERS:
            return "barrier." + base + ((" " + ops.split(",")[0]) if ops else ""), ()
        if base in SYSTEM_HINTS:
            return "system." + base, ()
        if base in ("mrs", "msr"):
            parts = ops.split(", ")
            reg = parts[1] if base == "mrs" else parts[0]
            if GPR_RE.fullmatch(reg):
                reg = "?"
            return "system.%s %s" % (base, reg), ()
        if base == "udf":
            return ("padding.udf0" if ops in ("#0x0", "#0") else "system.udf"), ()
        if base in SYSTEM_OTHER:
            return "system." + base, ()
        if base == "prfm" or base == "prfum":
            return "ldst.prfm", ()

    # --- loads / stores (integer, FP and q registers) ---
    lm = LDST_RE.match(base)
    if lm:
        regs = ops.split("[")[0]
        fm = FPREG_RE.match(regs.strip())
        if fm:
            kind = "q" if fm.group(1) == "q" else "fp"
        else:
            kind = "gpr_sext" if (lm.group(3) or "").startswith("s") or lm.group(2) in ("sw", "psw") else "gpr"
        form = _addr_form(base, ops)
        if lm.group(2) in ("p", "np", "psw"):
            form = "pair_" + ({"imm": "off", "unscaled": "off"}.get(form, form))
            if lm.group(2) == "np":
                form = "pair_nontemporal"
        if lm.group(2) == "tr":
            form = "unpriv"
        if kind == "q":
            return "simd.ldst_q." + form, ()
        tg = ("fp16_ldst",) if kind == "fp" and fm.group(1) == "h" else ()
        return "ldst.%s.%s" % (kind, form), tg
    sm = SIMD_STRUCT.match(base)
    if sm and "{" in ops:
        if sm.group(3):
            return "simd.struct_ldst.ld1r_replicate", ()
        if "}[" in ops:
            return "simd.struct_ldst.single_lane", ()
        return "simd.struct_ldst." + ("ld1_st1" if sm.group(2) == "1" else "ld2_4_st2_4"), ()

    arr = suf  # Apple-syntax arrangement ("4s", "16b", "d", ...)
    half = arr in ("4h", "8h", "h") or (not arr and bool(re.match(r"h\d", ops)))
    # --- extension groups ---
    if base in CRYPTO:
        if base.startswith("pmull") and arr in ("8b", "16b"):
            return "simd.widen_narrow", ()
        return "crypto." + CRYPTO[base], ()
    if base in BF16:
        return "bf16", ("bf16",)
    if base in DOT:
        return DOT[base], (DOT[base],)

    # --- scalar FP (no vector register, no arrangement) ---
    if not has_v:
        p = _fp_prec(ops)
        if base in FP_ARITH:
            cls = "fp_scalar.arith." + p
        elif base in FP_MINMAX:
            cls = "fp_scalar.minmax." + p
        elif base in FP_FMA:
            cls = "fp_scalar.fma." + p
        elif base in FP_CMP:
            cls = "fp_scalar.compare." + p
        elif base in FP_ROUND:
            cls = "fp_scalar.round." + p
        elif FP_CVT_RE.match(base):
            cls = "fp_scalar.convert"
            if "h" in [m.group(1) for m in FPREG_RE.finditer(ops)]:
                tags.append("fp16_convert")
            return cls, tuple(tags)
        elif base == "fmov":
            g = GPR_RE.search(ops)
            cls = "fp_scalar.fmov_" + ("gpr" if g else ("imm" if "#" in ops else "reg")) + "." + p
        elif base == "fcsel":
            cls = "flag_use.fcsel"
        elif base in ("movi", "mvni"):
            return "simd.movi", ()
        elif base == "mov" or base in ("dup", "ins", "umov", "smov"):
            return "simd.dup_ins_umov", ()
        elif base in SIMD_SHIFT or base in SIMD_WIDE or base in SIMD_CMP or base in SIMD_INT or base in SIMD_LOGIC or base in BITFIELD:
            return "simd.scalar_int", ("scalar",)
        else:
            return "other." + base, ()
        if p == "h" and not cls.startswith("flag_use"):
            tags.append("fp16")
        return cls, tuple(tags)

    # --- AdvSIMD (vector or element-indexed) ---
    elem = bool(re.search(r"v\d+\[\d+\]$", ops)) or bool(re.search(r"v\d+\.\w+\[\d+\]$", ops))
    if base in ("dup", "ins", "umov", "smov", "mov") and ("[" in ops or GPR_RE.search(ops)):
        return "simd.dup_ins_umov", ()
    if base == "mov":
        return "simd.mov_reg", ()
    if base in ("movi", "mvni") or (base in ("fmov", "orr", "bic") and "#" in ops):
        return "simd.movi", ()
    if base == "fmov":
        return "simd.dup_ins_umov", ()
    isfp = base.startswith("f") or base in ("scvtf", "ucvtf") or FP_CVT_RE.match(base)
    if isfp and half and not FP_CVT_RE.match(base):
        tags.append("fp16")
    if FP_CVT_RE.match(base) and (half or (base.startswith(("fcvtl", "fcvtn")) and arr in ("4h", "8h", "4s"))):
        tags.append("fp16_convert")
    if elem and base not in SIMD_PERM:
        return "simd.by_element" + (".fp" if isfp else ".int"), tuple(tags)
    if base in SIMD_ACROSS or (base in ("addp", "faddp", "fmaxp", "fminp", "fmaxnmp", "fminnmp")
                               and FPREG_RE.match(ops)):
        return "simd.across_lanes", tuple(tags)
    if base in ("tbl", "tbx"):
        return "simd.tbl_tbx", ()
    if base in SIMD_PERM:
        return "simd.permute", ()
    if isfp:
        if base in FP_VEC_CMP:
            return "simd.fp.compare", tuple(tags)
        if FP_CVT_RE.match(base) or base in FP_ROUND:
            return "simd.fp.convert_round", tuple(tags)
        return "simd.fp.arith", tuple(tags)
    if base in SIMD_CMP:
        return "simd.compare", ()
    if base in SIMD_SHIFT:
        return "simd.shift", ()
    if base in SIMD_WIDE:
        return "simd.widen_narrow", ()
    if base in SIMD_LOGIC:
        return "simd.logic", ()
    if base in SIMD_INT:
        return "simd.int_arith", ()
    return "other." + mn, ()


def group_of(cls):
    """Top-level translator group of a class."""
    g = cls.split(".")[0]
    if cls.startswith("ldst.") or cls.startswith("simd.ldst_q") or cls.startswith("simd.struct_ldst"):
        return "loadstore"
    return g


class Stats:
    def __init__(self):
        self.classes = Counter()
        self.mnemonics = Counter()
        self.mnclass = Counter()
        self.tags = Counter()
        self.regs = Counter()
        self.base_regs = Counter()
        self.total = 0
        self.cf_all = 0
        self.cf_term = 0
        self.setters = Counter()  # int / fp
        self.setter_next_consumer = Counter()
        self.consumers = 0
        self.consumer_prev_setter = 0
        self.setter_fate = Counter()  # live / dead / escape
        self.setter_dist = Counter()
        self.sections_bytes = 0
        self._cache = {}
        self._pending = None  # (kind, distance)
        self._prev_setter = False

    def _parse(self, mn, ops):
        key = mn + "\t" + HEXLIT_RE.sub("", ops)
        hit = self._cache.get(key)
        if hit is not None:
            return hit
        cls, tags = classify(mn, ops)
        regs = []
        base = []
        for m in GPR_RE.finditer(ops):
            if m.group(2) is not None:
                regs.append(m.group(1) and "x" + m.group(2))
            elif m.group(3):
                regs.append("sp")
            else:
                regs.append("zr")
        i = ops.find("[")
        if i >= 0:
            bm = GPR_RE.match(ops, i + 1)
            if bm:
                base.append("x" + bm.group(2) if bm.group(2) else ("sp" if bm.group(3) else "zr"))
        b = mn.partition(".")[0]
        bcond = cls == "flag_use.bcond"
        setter = b in FLAG_SETTERS
        consumer = b in FLAG_CONSUMERS or bcond
        fpset = b in FP_CMP
        cf = 0
        if b in CALLS:
            cf = 1
        elif b in JUMPS or bcond or b in TRAPS and cls != "padding.udf0":
            cf = 2
        hit = (cls, tags, tuple(regs), tuple(base), setter, consumer, fpset, cf)
        if len(self._cache) < 400000:
            self._cache[key] = hit
        return hit

    def feed(self, mn, ops):
        cls, tags, regs, base, setter, consumer, fpset, cf = self._parse(mn, ops)
        self.total += 1
        self.classes[cls] += 1
        self.mnemonics[mn] += 1
        self.mnclass[mn + " " + cls] += 1
        for t in tags:
            self.tags[t] += 1
        for r in regs:
            self.regs[r] += 1
        for r in base:
            self.base_regs[r] += 1
        if consumer:
            self.consumers += 1
            if self._prev_setter:
                self.consumer_prev_setter += 1
        if self._pending is not None:
            kind, dist = self._pending
            if consumer:
                self.setter_fate["live"] += 1
                self.setter_dist[min(dist, 8)] += 1
                self._pending = None
            elif setter:
                self.setter_fate["dead_overwritten"] += 1
                self._pending = None
            elif cf:
                self.setter_fate["escape_at_branch"] += 1
                self._pending = None
            else:
                self._pending = (kind, dist + 1)
        if setter:
            k = "fp" if fpset else "int"
            self.setters[k] += 1
            self._pending = (k, 1)
        if self._prev_setter and consumer:
            self.setter_next_consumer[self._prev_k] += 1
        self._prev_setter = setter
        self._prev_k = "fp" if fpset else "int"
        if cf:
            self.cf_all += 1
            if cf == 2:
                self.cf_term += 1

    def feed_objdump(self, stream):
        for line in stream:
            parts = line.rstrip("\n").split("\t")
            if parts and not parts[0].strip():
                parts = parts[1:]
            if len(parts) < 2:
                continue
            w = parts[0].replace(" ", "")
            if len(w) != 8:
                continue
            mn = parts[1].strip()
            if not mn:
                continue
            self.feed(mn, parts[2].strip() if len(parts) > 2 else "")

    def reset_flow(self):
        if self._pending is not None:
            self.setter_fate["escape_at_end"] += 1
        self._pending = None
        self._prev_setter = False

    def to_json(self):
        return {
            "total": self.total,
            "text_bytes": self.sections_bytes,
            "classes": dict(self.classes),
            "mnemonics": dict(self.mnemonics),
            "mnemonic_class": dict(self.mnclass),
            "tags": dict(self.tags),
            "regs": dict(self.regs),
            "base_regs": dict(self.base_regs),
            "cf_all": self.cf_all,
            "cf_term": self.cf_term,
            "setters": dict(self.setters),
            "setter_next_consumer": dict(self.setter_next_consumer),
            "consumers": self.consumers,
            "consumer_prev_setter": self.consumer_prev_setter,
            "setter_fate": dict(self.setter_fate),
            "setter_dist": {str(k): v for k, v in self.setter_dist.items()},
        }

    @staticmethod
    def merge(dicts):
        out = None
        for d in dicts:
            if out is None:
                out = {k: (dict(v) if isinstance(v, dict) else v) for k, v in d.items()}
                continue
            for k, v in d.items():
                if isinstance(v, dict):
                    t = out.setdefault(k, {})
                    for kk, vv in v.items():
                        t[kk] = t.get(kk, 0) + vv
                else:
                    out[k] = out.get(k, 0) + v
        return out or {}
