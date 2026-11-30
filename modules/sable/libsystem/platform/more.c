/* libsystem_platform: os_lock, the FIFO queue, os_semaphore, contexts'
 * C half, cache control and the os_log_simple helpers, with the behaviour
 * the conformance tests observe in the Simulator's library. */
#include "sable_libsystem.h"

#define TOUCH(p) ((void)*(volatile const char *)(p))

void OSSpinLockLock(volatile int32_t *l);
bool OSSpinLockTry(volatile int32_t *l);
void OSSpinLockUnlock(volatile int32_t *l);
void os_unfair_lock_lock(void *l);
bool os_unfair_lock_trylock(void *l);
void os_unfair_lock_unlock(void *l);
void sys_icache_invalidate(void *start, size_t len);
void sys_dcache_flush(void *start, size_t len);
uint64_t mach_continuous_time(void);
kern_return_t semaphore_create(mach_port_t, mach_port_t *, int, int);
kern_return_t semaphore_destroy(mach_port_t, mach_port_t);
kern_return_t semaphore_signal(mach_port_t);
kern_return_t semaphore_wait(mach_port_t);
extern mach_port_t mach_task_self_;
void abort_with_reason(uint32_t ns, uint64_t code, const char *msg, uint64_t flags);

/* a client bug: the process ends as Apple's library ends it (SIGKILL with
 * a libsystem reason) */
static NORETURN void client_crash(const char *msg) {
  abort_with_reason(18 /* OS_REASON_LIBSYSTEM */, 1, msg, 0);
  __builtin_trap();
}

EXPORT void _OSSpinLockLockSlow(volatile int32_t *l) { OSSpinLockLock(l); }

/* ---- os_lock: a type with lock/trylock/unlock, then the lock word ---- */

struct os_lock_s;
struct os_lock_type {
  const char *kind;
  void (*lock)(struct os_lock_s *);
  bool (*trylock)(struct os_lock_s *);
  void (*unlock)(struct os_lock_s *);
};
struct os_lock_s { const struct os_lock_type *type; uint32_t word; };

static void spin_lock(struct os_lock_s *l) { OSSpinLockLock((volatile int32_t *)&l->word); }
static bool spin_trylock(struct os_lock_s *l) { return OSSpinLockTry((volatile int32_t *)&l->word); }
static void spin_unlock(struct os_lock_s *l) { OSSpinLockUnlock((volatile int32_t *)&l->word); }
static void unfair_lock(struct os_lock_s *l) { os_unfair_lock_lock(&l->word); }
static bool unfair_trylock(struct os_lock_s *l) { return os_unfair_lock_trylock(&l->word); }
static void unfair_unlock(struct os_lock_s *l) { os_unfair_lock_unlock(&l->word); }

EXPORT const struct os_lock_type os_lock_type_spin __asm__("__os_lock_type_spin") = {"spin", spin_lock, spin_trylock, spin_unlock};
EXPORT const struct os_lock_type os_lock_type_eliding __asm__("__os_lock_type_eliding") = {"spin", spin_lock, spin_trylock, spin_unlock};
EXPORT const struct os_lock_type os_lock_type_transactional __asm__("__os_lock_type_transactional") = {"spin", spin_lock, spin_trylock, spin_unlock};
EXPORT const struct os_lock_type os_lock_type_handoff __asm__("__os_lock_type_handoff") = {"handoff", unfair_lock, unfair_trylock, unfair_unlock};
EXPORT const struct os_lock_type os_lock_type_unfair __asm__("__os_lock_type_unfair") = {"unfair", unfair_lock, unfair_trylock, unfair_unlock};
EXPORT const struct os_lock_type os_lock_type_nospin __asm__("__os_lock_type_nospin") = {"nospin", unfair_lock, unfair_trylock, unfair_unlock};

EXPORT void os_lock_lock(struct os_lock_s *l) { l->type->lock(l); }
EXPORT bool os_lock_trylock(struct os_lock_s *l) { return l->type->trylock(l); }
EXPORT void os_lock_unlock(struct os_lock_s *l) { l->type->unlock(l); }

/* ---- OSAtomicFifo: {head, tail, lock}; elements link through offset ---- */

typedef struct { void *volatile head; void *volatile tail; volatile int32_t lock; } fifo_head;
#define LINK(e, off) (*(void **)((char *)(e) + (off)))
EXPORT void OSAtomicFifoEnqueue(fifo_head *q, void *e, size_t off) {
  LINK(e, off) = NULL;
  OSSpinLockLock(&q->lock);
  if (q->tail) LINK(q->tail, off) = e;
  else q->head = e;
  q->tail = e;
  OSSpinLockUnlock(&q->lock);
}
EXPORT void *OSAtomicFifoDequeue(fifo_head *q, size_t off) {
  if (!q->head) return NULL;
  OSSpinLockLock(&q->lock);
  void *e = q->head;
  if (e) {
    q->head = LINK(e, off);
    if (!q->head) q->tail = NULL;
  }
  OSSpinLockUnlock(&q->lock);
  return e;
}

/* ---- os_semaphore: a Mach semaphore ---- */

EXPORT mach_port_t _os_semaphore_create(void) {
  mach_port_t s = 0;
  if (semaphore_create(mach_task_self_, &s, 0 /* SYNC_POLICY_FIFO */, 0)) client_crash("os_semaphore_create");
  return s;
}
EXPORT void _os_semaphore_dispose(mach_port_t s) {
  if (semaphore_destroy(mach_task_self_, s)) client_crash("os_semaphore_dispose");
}
EXPORT void _os_semaphore_signal(mach_port_t s) {
  if (semaphore_signal(s)) client_crash("os_semaphore_signal");
}
EXPORT void _os_semaphore_wait(mach_port_t s) {
  kern_return_t kr;
  do kr = semaphore_wait(s);
  while (kr == 14 /* KERN_ABORTED */);
  if (kr) client_crash("os_semaphore_wait");
}

/* ---- cache control ---- */

EXPORT int sys_cache_control(int function, void *start, size_t len) {
  switch (function) {
  case 1: sys_icache_invalidate(start, len); return 0; /* kCacheFunctionPrepareForExecution */
  case 2: sys_dcache_flush(start, len); return 0;      /* kCacheFunctionFlushDcache */
  default: return ENOTSUP;
  }
}

/* ---- os_log_simple helpers ---- */

EXPORT uint64_t os_log_simple_now(void) { return mach_continuous_time(); }
/* ASL levels 0..3 are errors, 4..5 default, 6 info, 7 and above debug */
EXPORT uint8_t os_log_simple_type_from_asl(int level) {
  if (level <= 3) return 0x10;
  if (level <= 5) return 0;
  if (level == 6) return 1;
  return 2;
}
static int asl_fd = -1;
EXPORT int _simple_asl_get_fd(void) {
  if (asl_fd >= 0) return asl_fd;
  struct sys_ret s = sys3(97 /* socket */, 1 /* AF_UNIX */, 2 /* SOCK_DGRAM */, 0);
  if (s.err) return -1;
  sys3(92 /* fcntl */, s.v, 2 /* F_SETFD */, 1 /* FD_CLOEXEC */);
  asl_fd = (int)s.v;
  return asl_fd;
}
EXPORT int _os_log_simple_reinit_4launchd(void) {
  if (asl_fd >= 0) sys1(SYS_close, asl_fd);
  asl_fd = -1;
  return _simple_asl_get_fd();
}
/* The wire format between os_log_simple and logd: Sable has no logd, so a
 * message is never sent and nothing parses one; these read their argument
 * (a NULL message faults, as in Apple's library) and decline. */
struct simple_msg { const void *buf; size_t len; };
EXPORT int _os_log_simple_parse(const struct simple_msg *m, size_t len, void *out) {
  (void)out;
  if (!m) return 94; /* EBADMSG */
  (void)len;
  return EINVAL;
}
EXPORT int _os_log_simple_parse_identifiers(const struct simple_msg *m, void *out) { TOUCH(m); (void)out; return EINVAL; }
EXPORT int _os_log_simple_parse_message(const struct simple_msg *m, void *out) { TOUCH(m); (void)out; return EINVAL; }
EXPORT int _os_log_simple_parse_timestamp(const struct simple_msg *m, void *out) { TOUCH(m); (void)out; return EINVAL; }
EXPORT int _os_log_simple_parse_subsystem(const struct simple_msg *m, void *out) { TOUCH(m); (void)out; return 0; }
EXPORT int _os_log_simple_parse_type(const struct simple_msg *m, void *out) { TOUCH(m); (void)out; return 0; }
EXPORT size_t __os_log_simple_offset(const struct simple_msg *m) { TOUCH(m); return 0; }
EXPORT int _os_log_simple_send(const struct simple_msg *m) {
  TOUCH(m);
  const struct simple_msg *inner = m->buf;
  TOUCH(inner);
  return 0;
}

/* ---- ucontext (the register half is context.s) ----
 * ucontext_t: onstack 0, sigmask 4, stack {sp 8, size 16, flags 24},
 * link 32, mcsize 40, mcontext 48, the mcontext's storage 56.
 * mcontext64: es 0, ss 16 (x0..x28, fp 248, lr 256, sp 264, pc 272,
 * cpsr 280), ns 288 (v0..v31, fpsr 800, fpcr 804); 816 bytes. */
struct uc_stack { void *sp; size_t size; int flags; };
struct ucontext {
  int onstack;
  uint32_t sigmask;
  struct uc_stack stack;
  struct ucontext *link;
  size_t mcsize;
  uint64_t *mcontext;
  uint64_t mcdata[102];
};
#define MC_X(mc, i) ((mc)[2 + (i)])
#define MC_FP 31
#define MC_LR 32
#define MC_SP 33
#define MC_PC 34
#define MCSIZE 816

/* the rest of getcontext once the registers are saved */
HIDDEN void __sable_ctx_save_rest(struct ucontext *uc) {
  sys3(SYS_sigprocmask, 1 /* SIG_BLOCK */, 0, &uc->sigmask);
  struct uc_stack ss;
  sable_bzero(&ss, sizeof(ss));
  sys2(53 /* sigaltstack */, 0, &ss);
  uc->onstack = (ss.flags & 1 /* SS_ONSTACK */) != 0;
}
NORETURN void __sable_ctx_jump(const uint64_t *mc);
EXPORT int setcontext(const struct ucontext *uc) {
  const uint64_t *mc = uc->mcontext;
  if (!mc || uc->mcsize < MCSIZE) {
    errno = EINVAL;
    return -1;
  }
  sys3(SYS_sigprocmask, 3 /* SIG_SETMASK */, &uc->sigmask, 0);
  __sable_ctx_jump(mc);
}
__attribute__((returns_twice)) int getcontext(struct ucontext *uc);
EXPORT int swapcontext(struct ucontext *old, const struct ucontext *uc) {
  if (!old || !uc) {
    errno = EINVAL;
    return -1;
  }
  volatile int resumed = 0;
  getcontext(old);
  if (resumed) return 0;
  resumed = 1;
  return setcontext(uc);
}
void __sable_ctx_start(void);
EXPORT void makecontext(struct ucontext *uc, void (*fn)(void), int argc, ...) {
  if (!uc || !uc->mcontext) return;
  uint64_t *mc = uc->mcontext;
  uintptr_t sp = ((uintptr_t)uc->stack.sp + uc->stack.size) & ~(uintptr_t)15;
  va_list ap;
  va_start(ap, argc);
  int nstack = argc > 8 ? argc - 8 : 0;
  sp -= ((uintptr_t)nstack * 8 + 15) & ~(uintptr_t)15;
  for (int i = 0; i < argc; i++) {
    long v = va_arg(ap, long);
    if (i < 8) MC_X(mc, i) = (uint64_t)v;
    else ((long *)sp)[i - 8] = v;
  }
  va_end(ap);
  MC_X(mc, 19) = (uint64_t)(uintptr_t)uc;
  mc[MC_FP] = 0;
  mc[MC_LR] = (uint64_t)(uintptr_t)__sable_ctx_start;
  mc[MC_SP] = sp;
  mc[MC_PC] = (uint64_t)(uintptr_t)fn;
}
/* where a makecontext function returns to: the linked context, or exit */
EXPORT NORETURN void _ctx_done(struct ucontext *uc) {
  if (uc->link) setcontext(uc->link);
  sys1(SYS_exit, 0);
  __builtin_trap();
}
