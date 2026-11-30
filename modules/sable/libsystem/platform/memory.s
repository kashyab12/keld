// libsystem_platform: memmove/memcpy, memset and bzero for arm64.
// Original code, MIT licensed. Unaligned 16-byte NEON loads and stores,
// 64 bytes per iteration; memcpy has memmove's overlap handling.
	.text

	.globl _memmove
	.globl _memcpy
	.globl __platform_memmove
	.globl __platform_memcpy
	.globl _bcopy
	.globl __platform_bcopy
	.p2align 4
// void bcopy(const void *src, void *dst, size_t n)
_bcopy:
__platform_bcopy:
	mov	x3, x0
	mov	x0, x1
	mov	x1, x3
// void *memmove(void *dst, const void *src, size_t n)
_memmove:
_memcpy:
__platform_memmove:
__platform_memcpy:
	mov	x3, x0
	cbz	x2, 9f
	cmp	x0, x1
	b.eq	9f			// same place: nothing to move
	sub	x4, x0, x1
	cmp	x4, x2
	b.lo	5f			// dst inside [src, src+n): copy backwards
	// forwards
	cmp	x2, #64
	b.lo	2f
1:	ldp	q0, q1, [x1]
	ldp	q2, q3, [x1, #32]
	add	x1, x1, #64
	sub	x2, x2, #64
	stp	q0, q1, [x3]
	stp	q2, q3, [x3, #32]
	add	x3, x3, #64
	cmp	x2, #64
	b.hs	1b
2:	cmp	x2, #16
	b.lo	3f
	ldr	q0, [x1], #16
	str	q0, [x3], #16
	sub	x2, x2, #16
	b	2b
3:	cmp	x2, #8
	b.lo	4f
	ldr	x5, [x1], #8
	str	x5, [x3], #8
	sub	x2, x2, #8
4:	cbz	x2, 9f
	ldrb	w5, [x1], #1
	strb	w5, [x3], #1
	sub	x2, x2, #1
	b	4b
	// backwards
5:	add	x1, x1, x2
	add	x3, x3, x2
	cmp	x2, #64
	b.lo	7f
6:	ldp	q0, q1, [x1, #-32]
	ldp	q2, q3, [x1, #-64]
	sub	x1, x1, #64
	sub	x2, x2, #64
	stp	q0, q1, [x3, #-32]
	stp	q2, q3, [x3, #-64]
	sub	x3, x3, #64
	cmp	x2, #64
	b.hs	6b
7:	cmp	x2, #16
	b.lo	8f
	ldr	q0, [x1, #-16]!
	str	q0, [x3, #-16]!
	sub	x2, x2, #16
	b	7b
8:	cbz	x2, 9f
	ldrb	w5, [x1, #-1]!
	strb	w5, [x3, #-1]!
	sub	x2, x2, #1
	b	8b
9:	ret

	.globl _bzero
	.globl __platform_bzero
	.globl ___bzero
	.p2align 4
// void bzero(void *dst, size_t n)
_bzero:
__platform_bzero:
___bzero:
	mov	x2, x1
	mov	w1, #0
// void *memset(void *dst, int c, size_t n)
	.globl _memset
	.globl __platform_memset
_memset:
__platform_memset:
	mov	x3, x0
	dup	v0.16b, w1
	cmp	x2, #64
	b.lo	2f
1:	stp	q0, q0, [x3]
	stp	q0, q0, [x3, #32]
	add	x3, x3, #64
	sub	x2, x2, #64
	cmp	x2, #64
	b.hs	1b
2:	cmp	x2, #16
	b.lo	3f
	str	q0, [x3], #16
	sub	x2, x2, #16
	b	2b
3:	cbz	x2, 4f
	strb	w1, [x3], #1
	sub	x2, x2, #1
	b	3b
4:	ret
