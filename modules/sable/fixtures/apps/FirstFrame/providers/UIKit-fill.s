// SPDX-License-Identifier: MIT
// Original BGRA8 span fill: sable_fill_span(uint32_t *dst, unsigned long count, uint32_t bgra).
// Aligns to 16 bytes with scalar stores, then writes 32 pixels per iteration with
// four post-indexed STP Q stores, then finishes the tail with scalar stores.
.text
.p2align 2
.globl _sable_fill_span
_sable_fill_span:
    cbz x1, 9f
1:  tst x0, #15
    b.eq 2f
    str w2, [x0], #4
    subs x1, x1, #1
    b.ne 1b
    ret
2:  sub sp, sp, #16
    stp w2, w2, [sp]
    stp w2, w2, [sp, #8]
    ldr q0, [sp]
    add sp, sp, #16
    subs x1, x1, #32
    b.lo 4f
3:  stp q0, q0, [x0], #32
    stp q0, q0, [x0], #32
    stp q0, q0, [x0], #32
    stp q0, q0, [x0], #32
    subs x1, x1, #32
    b.hs 3b
4:  adds x1, x1, #32
    b.eq 9f
5:  str w2, [x0], #4
    subs x1, x1, #1
    b.ne 5b
9:  ret
