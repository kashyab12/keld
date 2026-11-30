// Original freestanding entry for fixtures/escape.c (no Apple code).
.section __TEXT,__text,regular,pure_instructions
.globl _start
.p2align 2
_start:
    bl _escape_start
    mov x16, #1
    svc #0x80
