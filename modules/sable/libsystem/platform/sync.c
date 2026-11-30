/* libsystem_platform: OSAtomic, spin locks, os_unfair_lock, os_once,
 * os_alloc_once and os_sync_wait_on_address. */
#include "sable_libsystem.h"

#define SC __ATOMIC_SEQ_CST
#define RLX __ATOMIC_RELAXED
#define ACQ __ATOMIC_ACQUIRE
#define REL __ATOMIC_RELEASE

/* ---- OSAtomic (libkern/OSAtomic*.h): results are the new value unless
 * the name ends in Orig ---- */

#define ARITH(name, T, op, ret_new)                                         \
  EXPORT T name(T v, volatile T *p) {                                       \
    T old = __atomic_fetch_##op(p, v, SC);                                  \
    return ret_new;                                                         \
  }
ARITH(OSAtomicAdd32, int32_t, add, old + v)
ARITH(OSAtomicAdd32Barrier, int32_t, add, old + v)
ARITH(OSAtomicAdd64, int64_t, add, old + v)
ARITH(OSAtomicAdd64Barrier, int64_t, add, old + v)
#define BITS(name, op, ret)                                                 \
  EXPORT int32_t name(uint32_t v, volatile uint32_t *p) {                   \
    uint32_t old = __atomic_fetch_##op(p, v, SC);                           \
    return (int32_t)(ret);                                                  \
  }
BITS(OSAtomicAnd32, and, old & v)
BITS(OSAtomicAnd32Barrier, and, old & v)
BITS(OSAtomicAnd32Orig, and, old)
BITS(OSAtomicAnd32OrigBarrier, and, old)
BITS(OSAtomicOr32, or, old | v)
BITS(OSAtomicOr32Barrier, or, old | v)
BITS(OSAtomicOr32Orig, or, old)
BITS(OSAtomicOr32OrigBarrier, or, old)
BITS(OSAtomicXor32, xor, old ^ v)
BITS(OSAtomicXor32Barrier, xor, old ^ v)
BITS(OSAtomicXor32Orig, xor, old)
BITS(OSAtomicXor32OrigBarrier, xor, old)

EXPORT int32_t OSAtomicIncrement32(volatile int32_t *p) { return __atomic_add_fetch(p, 1, SC); }
EXPORT int32_t OSAtomicIncrement32Barrier(volatile int32_t *p) { return __atomic_add_fetch(p, 1, SC); }
EXPORT int32_t OSAtomicDecrement32(volatile int32_t *p) { return __atomic_sub_fetch(p, 1, SC); }
EXPORT int32_t OSAtomicDecrement32Barrier(volatile int32_t *p) { return __atomic_sub_fetch(p, 1, SC); }
EXPORT int64_t OSAtomicIncrement64(volatile int64_t *p) { return __atomic_add_fetch(p, 1, SC); }
EXPORT int64_t OSAtomicIncrement64Barrier(volatile int64_t *p) { return __atomic_add_fetch(p, 1, SC); }
EXPORT int64_t OSAtomicDecrement64(volatile int64_t *p) { return __atomic_sub_fetch(p, 1, SC); }
EXPORT int64_t OSAtomicDecrement64Barrier(volatile int64_t *p) { return __atomic_sub_fetch(p, 1, SC); }

#define CAS(name, T)                                                        \
  EXPORT bool name(T old, T new_, volatile T *p) {                          \
    return __atomic_compare_exchange_n(p, &old, new_, false, SC, SC);       \
  }
CAS(OSAtomicCompareAndSwap32, int32_t)
CAS(OSAtomicCompareAndSwap32Barrier, int32_t)
CAS(OSAtomicCompareAndSwapInt, int)
CAS(OSAtomicCompareAndSwapIntBarrier, int)
CAS(OSAtomicCompareAndSwap64, int64_t)
CAS(OSAtomicCompareAndSwap64Barrier, int64_t)
CAS(OSAtomicCompareAndSwapLong, long)
CAS(OSAtomicCompareAndSwapLongBarrier, long)
EXPORT bool OSAtomicCompareAndSwapPtr(void *old, void *new_, void *volatile *p) {
  return __atomic_compare_exchange_n(p, &old, new_, false, SC, SC);
}
EXPORT bool OSAtomicCompareAndSwapPtrBarrier(void *old, void *new_, void *volatile *p) {
  return __atomic_compare_exchange_n(p, &old, new_, false, SC, SC);
}

/* bit n counts from the most significant bit of the first byte */
static bool test_and(uint32_t n, volatile void *addr, bool set) {
  volatile uint8_t *b = (volatile uint8_t *)addr + (n >> 3);
  uint8_t mask = (uint8_t)(0x80u >> (n & 7));
  uint8_t old = set ? __atomic_fetch_or(b, mask, SC) : __atomic_fetch_and(b, (uint8_t)~mask, SC);
  return (old & mask) != 0;
}
EXPORT bool OSAtomicTestAndSet(uint32_t n, volatile void *a) { return test_and(n, a, true); }
EXPORT bool OSAtomicTestAndSetBarrier(uint32_t n, volatile void *a) { return test_and(n, a, true); }
EXPORT bool OSAtomicTestAndClear(uint32_t n, volatile void *a) { return test_and(n, a, false); }
EXPORT bool OSAtomicTestAndClearBarrier(uint32_t n, volatile void *a) { return test_and(n, a, false); }
EXPORT void OSMemoryBarrier(void) { __atomic_thread_fence(SC); }

/* Lock-free LIFO (OSQueueHead {first, generation}) with a 16-byte CAS. */
typedef struct { void *volatile first; volatile long gen; } __attribute__((aligned(16))) queue_head;

static bool cas128(queue_head *h, void *of, long og, void *nf, long ng) {
  uint64_t lo, hi;
  uint32_t fail;
  do {
    __asm__ volatile("ldaxp %0, %1, [%2]" : "=&r"(lo), "=&r"(hi) : "r"(h) : "memory");
    if (lo != (uint64_t)of || hi != (uint64_t)og) {
      __asm__ volatile("clrex" ::: "memory");
      return false;
    }
    __asm__ volatile("stlxp %w0, %2, %3, [%1]" : "=&r"(fail) : "r"(h), "r"(nf), "r"(ng) : "memory");
  } while (fail);
  return true;
}
EXPORT void OSAtomicEnqueue(queue_head *h, void *elem, size_t offset) {
  for (;;) {
    void *first = h->first;
    long gen = h->gen;
    *(void **)((char *)elem + offset) = first;
    if (cas128(h, first, gen, elem, gen + 1)) return;
  }
}
EXPORT void *OSAtomicDequeue(queue_head *h, size_t offset) {
  for (;;) {
    void *first = h->first;
    long gen = h->gen;
    if (!first) return NULL;
    void *next = *(void *volatile *)((char *)first + offset);
    if (cas128(h, first, gen, next, gen + 1)) return first;
  }
}

/* ---- spin locks ---- */

static void yield_cpu(void) {
  /* thread_switch(THREAD_NULL, SWITCH_OPTION_DEPRESS, 1 ms) */
  trap(TRAP_thread_switch, 0, 1, 1);
}

EXPORT bool OSSpinLockTry(volatile int32_t *l) {
  int32_t z = 0;
  return __atomic_compare_exchange_n(l, &z, 1, false, ACQ, RLX);
}
EXPORT void OSSpinLockLock(volatile int32_t *l) {
  for (unsigned spins = 0;; spins++) {
    if (__atomic_load_n(l, RLX) == 0 && OSSpinLockTry(l)) return;
    if (spins > 100) yield_cpu();
  }
}
EXPORT void OSSpinLockUnlock(volatile int32_t *l) { __atomic_store_n(l, 0, REL); }
EXPORT bool _spin_lock_try(volatile int32_t *l) { return OSSpinLockTry(l); }
EXPORT void _spin_lock(volatile int32_t *l) { OSSpinLockLock(l); }
EXPORT void _spin_unlock(volatile int32_t *l) { OSSpinLockUnlock(l); }
EXPORT bool spin_lock_try(volatile int32_t *l) { return OSSpinLockTry(l); }
EXPORT void spin_lock(volatile int32_t *l) { OSSpinLockLock(l); }
EXPORT void spin_unlock(volatile int32_t *l) { OSSpinLockUnlock(l); }

/* ---- os_unfair_lock ----
 * The 32-bit lock word holds the owner's thread port. Port names always have
 * the low bit set; the lock clears it while waiters may be blocked in the
 * kernel, so an unlock that sees it clear wakes one. */

#define NOWAITERS 1u

/* A client bug ends the process as Apple's libraries end it: terminated
 * with a libsystem reason (SIGKILL), the message on stderr; a trap if the
 * kernel refuses. */
static NORETURN void crash(const char *msg) {
  sys3(SYS_write, 2, msg, sable_strlen(msg));
  long pid = sys0(20 /* getpid */).v;
  sys6(520 /* terminate_with_payload */, pid, 18 /* OS_REASON_LIBSYSTEM */, 1, 0, 0, (long)msg);
  __builtin_trap();
}
HIDDEN NORETURN void __sable_platform_crash(const char *msg) { crash(msg); }

static uint32_t self_port(void) {
  uint32_t p = (uint32_t)(uintptr_t)tsd_get(TSD_MACH_THREAD_SELF);
  if (unlikely(!p)) {
    p = (uint32_t)trap(TRAP_thread_self, 0);
    tsd_set(TSD_MACH_THREAD_SELF, (void *)(uintptr_t)p);
  }
  return p;
}

typedef struct { volatile uint32_t v; } ulock_t;

static void lock_slow(ulock_t *l, uint32_t self) {
  for (;;) {
    uint32_t cur = __atomic_load_n(&l->v, RLX);
    if (cur == 0) {
      /* take it with the waiters bit cleared: others may still be blocked */
      uint32_t z = 0;
      if (__atomic_compare_exchange_n(&l->v, &z, self & ~NOWAITERS, false, ACQ, RLX)) return;
      continue;
    }
    if ((cur | NOWAITERS) == (self | NOWAITERS))
      crash("BUG IN CLIENT OF LIBPLATFORM: Trying to recursively lock an os_unfair_lock\n");
    if (cur & NOWAITERS) {
      if (!__atomic_compare_exchange_n(&l->v, &cur, cur & ~NOWAITERS, false, RLX, RLX)) continue;
      cur &= ~NOWAITERS;
    }
    int r = ulock_wait(UL_UNFAIR_LOCK, (void *)&l->v, cur, 0);
    if (r < 0 && r != -EINTR && r != -EFAULT && r != -ETIMEDOUT && r != -EOWNERDEAD && r != -ENOSYS)
      crash("BUG IN LIBPLATFORM: ulock_wait failure\n");
  }
}

static inline void lock_acquire(ulock_t *l) {
  uint32_t self = self_port(), z = 0;
  if (likely(__atomic_compare_exchange_n(&l->v, &z, self, false, ACQ, RLX))) return;
  lock_slow(l, self);
}
static inline bool lock_try(ulock_t *l) {
  uint32_t z = 0;
  return __atomic_compare_exchange_n(&l->v, &z, self_port(), false, ACQ, RLX);
}
static inline void lock_release(ulock_t *l) {
  uint32_t self = self_port();
  uint32_t old = __atomic_exchange_n(&l->v, 0, REL);
  if (likely(old == self)) return;
  if ((old | NOWAITERS) != (self | NOWAITERS))
    crash("BUG IN CLIENT OF LIBPLATFORM: Unlock of an os_unfair_lock not owned by current thread\n");
  ulock_wake(UL_UNFAIR_LOCK, (void *)&l->v, 0);
}

EXPORT void os_unfair_lock_lock(ulock_t *l) { lock_acquire(l); }
EXPORT void os_unfair_lock_lock_with_options(ulock_t *l, uint32_t options) { (void)options; lock_acquire(l); }
EXPORT void os_unfair_lock_lock_with_flags(ulock_t *l, uint32_t flags) { (void)flags; lock_acquire(l); }
EXPORT void os_unfair_lock_lock_no_tsd(ulock_t *l, uint32_t options, uint32_t self) {
  (void)options;
  uint32_t z = 0;
  if (!__atomic_compare_exchange_n(&l->v, &z, self, false, ACQ, RLX)) lock_slow(l, self);
}
EXPORT void os_unfair_lock_unlock_no_tsd(ulock_t *l, uint32_t self) {
  uint32_t old = __atomic_exchange_n(&l->v, 0, REL);
  if (old == self) return;
  if ((old | NOWAITERS) != (self | NOWAITERS))
    crash("BUG IN CLIENT OF LIBPLATFORM: Unlock of an os_unfair_lock not owned by current thread\n");
  ulock_wake(UL_UNFAIR_LOCK, (void *)&l->v, 0);
}
EXPORT bool os_unfair_lock_trylock(ulock_t *l) { return lock_try(l); }
EXPORT void os_unfair_lock_unlock(ulock_t *l) { lock_release(l); }
EXPORT void os_unfair_lock_assert_owner(const ulock_t *l) {
  if ((__atomic_load_n(&l->v, RLX) | NOWAITERS) != (self_port() | NOWAITERS))
    crash("BUG IN CLIENT OF LIBPLATFORM: Assertion failed: Lock unexpectedly not owned by current thread\n");
}
EXPORT void os_unfair_lock_assert_not_owner(const ulock_t *l) {
  if ((__atomic_load_n(&l->v, RLX) | NOWAITERS) == (self_port() | NOWAITERS))
    crash("BUG IN CLIENT OF LIBPLATFORM: Assertion failed: Lock unexpectedly owned by current thread\n");
}

/* os_unfair_recursive_lock {lock, count} */
typedef struct { ulock_t lock; uint32_t count; } recursive_lock;

static bool owns(const ulock_t *l) {
  return (__atomic_load_n(&l->v, RLX) | NOWAITERS) == (self_port() | NOWAITERS);
}
EXPORT void os_unfair_recursive_lock_lock_with_options(recursive_lock *l, uint32_t options) {
  (void)options;
  if (owns(&l->lock)) {
    l->count++;
    return;
  }
  lock_acquire(&l->lock);
}
EXPORT bool os_unfair_recursive_lock_trylock(recursive_lock *l) {
  if (owns(&l->lock)) {
    l->count++;
    return true;
  }
  return lock_try(&l->lock);
}
EXPORT void os_unfair_recursive_lock_unlock(recursive_lock *l) {
  if (!owns(&l->lock))
    crash("BUG IN CLIENT OF LIBPLATFORM: Unlock of an os_unfair_recursive_lock not owned by current thread\n");
  if (l->count) {
    l->count--;
    return;
  }
  lock_release(&l->lock);
}
EXPORT bool os_unfair_recursive_lock_tryunlock4objc(recursive_lock *l) {
  if (!owns(&l->lock)) return false;
  if (l->count) {
    l->count--;
    return true;
  }
  lock_release(&l->lock);
  return true;
}
EXPORT void os_unfair_recursive_lock_unlock_forked_child(recursive_lock *l) {
  if (__atomic_load_n(&l->lock.v, RLX) == 0)
    crash("BUG IN CLIENT OF LIBPLATFORM: Lock was not held\n");
  /* the child's single thread has a new port: take ownership */
  __atomic_store_n(&l->lock.v, self_port(), REL);
}
EXPORT bool os_unfair_recursive_lock_owned(const recursive_lock *l) { return owns(&l->lock); }

/* os_nospin_lock (deprecated OSSpinLock replacement): an unfair lock
 * without ownership checks */
EXPORT void _os_nospin_lock_lock(ulock_t *l) { lock_acquire(l); }
EXPORT bool _os_nospin_lock_trylock(ulock_t *l) { return lock_try(l); }
EXPORT void _os_nospin_lock_unlock(ulock_t *l) {
  uint32_t old = __atomic_exchange_n(&l->v, 0, REL);
  if (!(old & NOWAITERS)) ulock_wake(UL_UNFAIR_LOCK, (void *)&l->v, 0);
}

/* ---- os_once: 0 untouched, 1 running, 2 running with waiters, ~0 done ---- */

typedef void (*os_function_t)(void *);
#define ONCE_DONE (~0l)

EXPORT void _os_once(volatile long *pred, void *ctxt, os_function_t fn) {
  long z = 0;
  if (__atomic_compare_exchange_n(pred, &z, 1, false, ACQ, ACQ)) {
    fn(ctxt);
    long old = __atomic_exchange_n(pred, ONCE_DONE, REL);
    if (old == 2) ulock_wake(UL_COMPARE_AND_WAIT | ULF_WAKE_ALL, (void *)pred, 0);
    return;
  }
  for (;;) {
    long cur = __atomic_load_n(pred, ACQ);
    if (cur == ONCE_DONE) return;
    if (cur == 1 && !__atomic_compare_exchange_n(pred, &cur, 2, false, RLX, RLX)) continue;
    ulock_wait(UL_COMPARE_AND_WAIT, (void *)pred, 2, 0);
  }
}
/* only a finished once can be reset */
EXPORT void __os_once_reset(volatile long *pred) {
  if (*pred != ~0l) crash("BUG IN CLIENT OF LIBPLATFORM: Resetting an os_once that is not done\n");
  *pred = 0;
}

/* ---- os_alloc_once: a zeroed allocation per key, made once ---- */

struct alloc_once_slot { volatile long once; void *ptr; };
struct alloc_ctx { struct alloc_once_slot *slot; size_t size; os_function_t init; };

kern_return_t mach_vm_allocate(mach_port_t, mach_vm_address_t *, mach_vm_size_t, int);
extern mach_port_t mach_task_self_;

static void alloc_once_init(void *c) {
  struct alloc_ctx *a = c;
  mach_vm_address_t p = 0;
  size_t size = (a->size + PAGE16K - 1) & ~(PAGE16K - 1);
  if (mach_vm_allocate(mach_task_self_, &p, size ? size : PAGE16K, 1 | (99 << 24)))
    crash("BUG IN LIBPLATFORM: os_alloc_once allocation failed\n");
  a->slot->ptr = (void *)(uintptr_t)p;
  if (a->init) a->init(a->slot->ptr);
}
EXPORT void *_os_alloc_once(struct alloc_once_slot *slot, size_t size, os_function_t init) {
  struct alloc_ctx c = {slot, size, init};
  _os_once(&slot->once, &c, alloc_once_init);
  return slot->ptr;
}

/* ---- os_sync_wait_on_address (os/os_sync_wait_on_address.h) ---- */

#define OS_SYNC_SHARED 1u

static uint32_t wait_op(size_t size, uint32_t flags) {
  bool shared = flags & OS_SYNC_SHARED;
  if (size == 8) return shared ? UL_COMPARE_AND_WAIT64_SHARED : UL_COMPARE_AND_WAIT64;
  return shared ? UL_COMPARE_AND_WAIT_SHARED : UL_COMPARE_AND_WAIT;
}
static int wait_result(int r) {
  if (r >= 0) return r;
  errno = -r;
  return -1;
}
static bool bad_size(void *addr, size_t size) {
  return (size != 4 && size != 8) || ((uintptr_t)addr & (size - 1));
}
EXPORT int os_sync_wait_on_address(void *addr, uint64_t value, size_t size, uint32_t flags) {
  if (bad_size(addr, size)) { errno = EINVAL; return -1; }
  return wait_result(ulock_wait(wait_op(size, flags), addr, value, 0));
}
EXPORT int os_sync_wait_on_address_with_timeout(void *addr, uint64_t value, size_t size, uint32_t flags,
                                                uint32_t clockid, uint64_t timeout_ns) {
  (void)clockid;
  if (bad_size(addr, size) || timeout_ns == 0) { errno = EINVAL; return -1; }
  return wait_result(ulock_wait(wait_op(size, flags), addr, value, timeout_ns));
}
uint64_t mach_absolute_time(void);
kern_return_t mach_timebase_info(uint32_t *);
EXPORT int os_sync_wait_on_address_with_deadline(void *addr, uint64_t value, size_t size, uint32_t flags,
                                                 uint32_t clockid, uint64_t deadline) {
  (void)clockid;
  if (bad_size(addr, size) || deadline == 0) { errno = EINVAL; return -1; }
  uint64_t now = mach_absolute_time();
  if (deadline <= now) { errno = ETIMEDOUT; return -1; }
  uint32_t tb[2];
  mach_timebase_info(tb);
  uint64_t d = deadline - now;
  uint64_t ns = d / tb[1] * tb[0] + d % tb[1] * tb[0] / tb[1];
  return wait_result(ulock_wait(wait_op(size, flags), addr, value, ns ? ns : 1));
}
EXPORT int os_sync_wake_by_address_any(void *addr, size_t size, uint32_t flags) {
  if (bad_size(addr, size)) { errno = EINVAL; return -1; }
  return wait_result(ulock_wake(wait_op(size, flags), addr, 0));
}
EXPORT int os_sync_wake_by_address_all(void *addr, size_t size, uint32_t flags) {
  if (bad_size(addr, size)) { errno = EINVAL; return -1; }
  return wait_result(ulock_wake(wait_op(size, flags) | ULF_WAKE_ALL, addr, 0));
}
