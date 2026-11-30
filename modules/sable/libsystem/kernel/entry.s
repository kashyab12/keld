// libsystem_kernel: system calls with two results or no return.
// Original code, MIT licensed.
	.text
	.p2align 2

// int pipe(int fds[2]): the kernel returns both descriptors in x0/x1
	.globl _pipe
_pipe:
	mov	x9, x0
	mov	x16, #42
	svc	#0x80
	b.cs	1f
	stp	w0, w1, [x9]
	mov	x0, #0
	ret
1:	b	___sable_cerror

// int __gettimeofday(struct timeval *, struct timezone *): the kernel fills
// the timeval, or (older convention) returns seconds and microseconds in
// x0/x1.
	.globl ___gettimeofday
	.p2align 2
___gettimeofday:
	mov	x9, x0
	mov	x2, #0
	mov	x16, #116
	svc	#0x80
	b.cs	1f
	cbz	x0, 2f
	cbz	x9, 2f
	str	x0, [x9]
	str	w1, [x9, #8]
2:	mov	x0, #0
	ret
1:	b	___sable_cerror

	.globl ___exit
	.globl __exit
	.p2align 2
___exit:
__exit:
	mov	x16, #1
	svc	#0x80
	brk	#1

// int __pipe(int fds[2]): as pipe
	.globl ___pipe
	.p2align 2
___pipe:
	b	_pipe

// pid_t __vfork(void): x1 is 1 in the child (no shared address space under
// Sable; XNU's vfork semantics otherwise)
	.globl ___vfork
	.p2align 2
___vfork:
	mov	x16, #66
	svc	#0x80
	b.cs	1f
	cbz	x1, 2f
	mov	x0, #0
2:	ret
1:	b	___sable_cerror
