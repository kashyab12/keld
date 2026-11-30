// libsystem_pthread: entry points the kernel starts threads at, and the
// compiler's stack probe. Original code, MIT licensed.
	.text

// thread_start(pthread_t self, mach_port_t kport, void *(*fun)(void *),
//              void *arg, size_t stacksize, unsigned flags)
// entered by bsdthread_create with sp at the top of the new stack
	.globl _thread_start
	.p2align 2
_thread_start:
	mov	x29, #0
	mov	x30, #0
	b	__pthread_start

// start_wqthread(pthread_t self, mach_port_t kport, void *stackaddr,
//                void *keventlist, int flags, int nkevents)
// entered by the workqueue for new and reused threads
	.globl _start_wqthread
	.p2align 2
_start_wqthread:
	mov	x29, #0
	mov	x30, #0
	b	__pthread_wqthread

// ___chkstk_darwin: touch every page of a large frame below sp before the
// caller moves sp. x15 is the frame size in bytes. Preserves all registers
// except x16 and x17.
	.globl ____chkstk_darwin
	.globl ___chkstk_darwin
	.globl _thread_chkstk_darwin
	.p2align 2
____chkstk_darwin:
___chkstk_darwin:
_thread_chkstk_darwin:
	mov	x16, sp
	mov	x17, x15
1:	cmp	x17, #0x1000
	b.lo	2f
	sub	x16, x16, #0x1000
	ldr	xzr, [x16]
	sub	x17, x17, #0x1000
	b	1b
2:	sub	x16, x16, x17
	ldr	xzr, [x16]
	ret
