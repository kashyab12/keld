// libsystem_platform: setjmp/longjmp, the signal trampoline, cache
// maintenance. Original code, MIT licensed.
//
// jmp_buf (192 bytes; sigjmp_buf 196), this library's own layout:
//   0 x19..x28, 80 x29, 88 x30, 96 sp, 104 mask-saved flag,
//   112 d8..d15, 176 signal mask
// fp, lr and sp are stored XORed with the process's pointer-munge token
// (TSD slot 7), as Apple's are, so a forged or stale buffer does not jump
// anywhere useful.
	.text

.macro MUNGE_TOKEN
	mrs	x10, tpidrro_el0
	bic	x10, x10, #7
	ldr	x10, [x10, #56]
.endm

.macro SAVE_REGS
	stp	x19, x20, [x0]
	stp	x21, x22, [x0, #16]
	stp	x23, x24, [x0, #32]
	stp	x25, x26, [x0, #48]
	stp	x27, x28, [x0, #64]
	MUNGE_TOKEN
	eor	x11, x29, x10
	eor	x12, x30, x10
	stp	x11, x12, [x0, #80]
	mov	x9, sp
	eor	x9, x9, x10
	str	x9, [x0, #96]
	stp	d8, d9, [x0, #112]
	stp	d10, d11, [x0, #128]
	stp	d12, d13, [x0, #144]
	stp	d14, d15, [x0, #160]
.endm

.macro RESTORE_AND_RETURN
	ldp	x19, x20, [x0]
	ldp	x21, x22, [x0, #16]
	ldp	x23, x24, [x0, #32]
	ldp	x25, x26, [x0, #48]
	ldp	x27, x28, [x0, #64]
	MUNGE_TOKEN
	ldp	x11, x12, [x0, #80]
	eor	x29, x11, x10
	eor	x30, x12, x10
	ldr	x9, [x0, #96]
	eor	x9, x9, x10
	mov	sp, x9
	ldp	d8, d9, [x0, #112]
	ldp	d10, d11, [x0, #128]
	ldp	d12, d13, [x0, #144]
	ldp	d14, d15, [x0, #160]
	cmp	w1, #0
	csinc	w0, w1, wzr, ne		// longjmp(env, 0) returns 1
	ret
.endm

// int _setjmp(jmp_buf), no signal mask
	.globl __setjmp
	.globl ___setjmp
	.p2align 2
__setjmp:
___setjmp:
	SAVE_REGS
	str	xzr, [x0, #104]
	mov	w0, #0
	ret

// void _longjmp(jmp_buf, int)
	.globl __longjmp
	.globl ___longjmp
	.p2align 2
__longjmp:
___longjmp:
	RESTORE_AND_RETURN

// int sigsetjmp(sigjmp_buf, int savemask)
	.globl _sigsetjmp
	.p2align 2
_sigsetjmp:
	cbz	w1, __setjmp
// int setjmp(jmp_buf): saves the signal mask
	.globl _setjmp
_setjmp:
	SAVE_REGS
	mov	x9, #1
	str	x9, [x0, #104]
	// sigprocmask(SIG_BLOCK, NULL, &env->mask)
	mov	x19, x0
	mov	x0, #1
	mov	x1, #0
	add	x2, x19, #176
	mov	x16, #48
	svc	#0x80
	mov	x0, x19
	ldr	x19, [x0]
	mov	w0, #0
	ret

// void siglongjmp(sigjmp_buf, int) / longjmp(jmp_buf, int)
	.globl _siglongjmp
	.globl _longjmp
	.p2align 2
_siglongjmp:
_longjmp:
	ldr	x9, [x0, #104]
	cbz	x9, 1f
	// sigprocmask(SIG_SETMASK, &env->mask, NULL)
	mov	x19, x0
	mov	w20, w1
	mov	x0, #3
	add	x1, x19, #176
	mov	x2, #0
	mov	x16, #48
	svc	#0x80
	mov	x0, x19
	mov	w1, w20
1:	RESTORE_AND_RETURN

// Signal trampoline the kernel enters with
//   x0 handler, w1 infostyle, w2 signal, x3 siginfo, x4 ucontext, x5 token;
// calls handler(sig, info, uap), then sigreturn(uap, infostyle, token).
	.globl __sigtramp
	.p2align 2
__sigtramp:
	mov	x19, x1
	mov	x20, x4
	mov	x21, x5
	mov	x9, x0
	mov	w0, w2
	mov	x1, x3
	mov	x2, x4
	blr	x9
	mov	x0, x20
	mov	w1, w19
	mov	x2, x21
	mov	x16, #184
	svc	#0x80
	brk	#1

// The cache line size comes from the commpage (_COMM_PAGE_CACHE_LINESIZE,
// 0x026); XNU does not let user code read CTR_EL0. 64 if it is not set.
	.p2align 2
Lline_size:
	movz	x6, #0xc026
	movk	x6, #0xffff, lsl #16
	movk	x6, #0xf, lsl #32
	ldrh	w6, [x6]
	cbnz	w6, 1f
	mov	x6, #64
1:	ret

// void sys_icache_invalidate(void *start, size_t len): clean the data cache
// and invalidate the instruction cache to the point of unification
	.globl _sys_icache_invalidate
	.p2align 2
_sys_icache_invalidate:
	cbz	x1, 3f
	mov	x9, x30
	bl	Lline_size
	mov	x30, x9
	add	x2, x0, x1
	sub	x7, x6, #1
	bic	x7, x0, x7
1:	dc	cvau, x7
	add	x7, x7, x6
	cmp	x7, x2
	b.lo	1b
	dsb	ish
	sub	x7, x6, #1
	bic	x7, x0, x7
2:	ic	ivau, x7
	add	x7, x7, x6
	cmp	x7, x2
	b.lo	2b
	dsb	ish
	isb
3:	ret

// void sys_dcache_flush(void *start, size_t len): the data cache is
// coherent with every agent user code talks to; order the writes.
	.globl _sys_dcache_flush
	.p2align 2
_sys_dcache_flush:
	dsb	sy
	ret
