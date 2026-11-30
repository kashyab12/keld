// libsystem_platform: the register half of getcontext/setcontext/makecontext
// (more.c has the C half and the layout).

	.text
// int getcontext(ucontext_t *uc): callee-saved registers, sp, fp, lr and
// pc = lr, x0 = 0 (getcontext returns 0 again when the context resumes)
	.globl _getcontext
	.p2align 2
_getcontext:
	stp	x29, x30, [sp, #-16]!
	mov	x29, sp
	add	x1, x0, #56
	str	x1, [x0, #48]
	mov	x2, #816
	str	x2, [x0, #40]
	str	xzr, [x1, #16]
	stp	x19, x20, [x1, #168]
	stp	x21, x22, [x1, #184]
	stp	x23, x24, [x1, #200]
	stp	x25, x26, [x1, #216]
	stp	x27, x28, [x1, #232]
	ldp	x2, x3, [x29]          // the caller's fp and our return address
	str	x2, [x1, #248]
	str	x3, [x1, #256]
	add	x2, x29, #16
	str	x2, [x1, #264]
	str	x3, [x1, #272]
	str	d8, [x1, #416]
	str	d9, [x1, #432]
	str	d10, [x1, #448]
	str	d11, [x1, #464]
	str	d12, [x1, #480]
	str	d13, [x1, #496]
	str	d14, [x1, #512]
	str	d15, [x1, #528]
	mrs	x2, fpsr
	str	w2, [x1, #800]
	mrs	x2, fpcr
	str	w2, [x1, #804]
	bl	___sable_ctx_save_rest
	mov	x0, #0
	ldp	x29, x30, [sp], #16
	ret

// void __sable_ctx_jump(const mcontext64 *mc)
	.globl ___sable_ctx_jump
	.p2align 2
___sable_ctx_jump:
	mov	x16, x0
	ldr	d8, [x16, #416]
	ldr	d9, [x16, #432]
	ldr	d10, [x16, #448]
	ldr	d11, [x16, #464]
	ldr	d12, [x16, #480]
	ldr	d13, [x16, #496]
	ldr	d14, [x16, #512]
	ldr	d15, [x16, #528]
	ldp	x19, x20, [x16, #168]
	ldp	x21, x22, [x16, #184]
	ldp	x23, x24, [x16, #200]
	ldp	x25, x26, [x16, #216]
	ldp	x27, x28, [x16, #232]
	ldr	x29, [x16, #248]
	ldr	x30, [x16, #256]
	ldr	x17, [x16, #264]
	mov	sp, x17
	ldp	x2, x3, [x16, #32]
	ldp	x4, x5, [x16, #48]
	ldp	x6, x7, [x16, #64]
	ldr	x17, [x16, #272]
	ldp	x0, x1, [x16, #16]
	br	x17

// a makecontext function returns here, with its context in x19
	.globl ___sable_ctx_start
	.p2align 2
___sable_ctx_start:
	mov	x0, x19
	b	__ctx_done
