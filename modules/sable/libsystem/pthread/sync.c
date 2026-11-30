/* libsystem_pthread: mutexes, condition variables, read-write locks and
 * dependencies, all on ulock. Only the signatures and sizes of the public
 * types (pthread/pthread_impl.h) are fixed; the rest is this library's. */
#include "pthread_internal.h"

#define ACQ __ATOMIC_ACQUIRE
#define REL __ATOMIC_RELEASE
#define RLX __ATOMIC_RELAXED

static uint32_t self_port(void) {
  uint32_t p = (uint32_t)(uintptr_t)tsd_get(TSD_MACH_THREAD_SELF);
  if (unlikely(!p)) {
    p = (uint32_t)trap(TRAP_thread_self, 0);
    tsd_set(TSD_MACH_THREAD_SELF, (void *)(uintptr_t)p);
  }
  return p;
}

/* ---- mutexes ---- */

enum { MUTEX_NORMAL = 0, MUTEX_ERRORCHECK = 1, MUTEX_RECURSIVE = 2 };
#define NOWAITERS 1u /* port names have the low bit set; cleared while threads may wait */

struct mutex {
  volatile long sig;
  volatile uint32_t lock; /* owner port, NOWAITERS clear when contended */
  uint32_t type;
  uint32_t count;         /* extra recursive acquisitions */
  uint8_t protocol, policy, pshared, pad;
  uint32_t prioceiling;
};
_Static_assert(sizeof(struct mutex) <= 64, "pthread_mutex_t size");

struct mutexattr {
  long sig;
  uint8_t type, protocol, policy, pshared;
  int prioceiling;
};
_Static_assert(sizeof(struct mutexattr) <= 16, "pthread_mutexattr_t size");

static bool mutex_ready(struct mutex *m) {
  long sig = m->sig;
  if (likely(sig == PTHREAD_MUTEX_SIG)) return true;
  uint32_t type;
  switch (sig) {
  case PTHREAD_MUTEX_SIG_init: type = MUTEX_NORMAL; break;
  case PTHREAD_FIRSTFIT_MUTEX_SIG_init: type = MUTEX_NORMAL; break;
  case PTHREAD_ERRORCHECK_MUTEX_SIG_init: type = MUTEX_ERRORCHECK; break;
  case PTHREAD_RECURSIVE_MUTEX_SIG_init: type = MUTEX_RECURSIVE; break;
  default: return false;
  }
  /* static initializer: every racing thread writes the same values */
  m->type = type;
  m->count = 0;
  __atomic_compare_exchange_n(&m->sig, &sig, PTHREAD_MUTEX_SIG, false, REL, RLX);
  return m->sig == PTHREAD_MUTEX_SIG;
}

static int owner_of(uint32_t v) { return (int)(v | NOWAITERS); }

static void mutex_wait_loop(struct mutex *m, uint32_t self) {
  for (;;) {
    uint32_t cur = __atomic_load_n(&m->lock, RLX);
    if (cur == 0) {
      uint32_t z = 0;
      if (__atomic_compare_exchange_n(&m->lock, &z, self & ~NOWAITERS, false, ACQ, RLX)) return;
      continue;
    }
    if (cur & NOWAITERS) {
      if (!__atomic_compare_exchange_n(&m->lock, &cur, cur & ~NOWAITERS, false, RLX, RLX)) continue;
      cur &= ~NOWAITERS;
    }
    ulock_wait(UL_UNFAIR_LOCK, (void *)&m->lock, cur, 0);
  }
}

EXPORT int pthread_mutex_lock(struct mutex *m) {
  if (unlikely(!mutex_ready(m))) return EINVAL;
  uint32_t self = self_port(), z = 0;
  if (likely(__atomic_compare_exchange_n(&m->lock, &z, self, false, ACQ, RLX))) return 0;
  if (owner_of(z) == owner_of(self)) {
    if (m->type == MUTEX_RECURSIVE) {
      if (m->count == 0xffffffffu) return EAGAIN;
      m->count++;
      return 0;
    }
    if (m->type == MUTEX_ERRORCHECK) return EDEADLK;
  }
  mutex_wait_loop(m, self);
  return 0;
}
EXPORT int pthread_mutex_trylock(struct mutex *m) {
  if (unlikely(!mutex_ready(m))) return EINVAL;
  uint32_t self = self_port(), z = 0;
  if (__atomic_compare_exchange_n(&m->lock, &z, self, false, ACQ, RLX)) return 0;
  if (m->type == MUTEX_RECURSIVE && owner_of(z) == owner_of(self)) {
    m->count++;
    return 0;
  }
  return EBUSY;
}
EXPORT int pthread_mutex_unlock(struct mutex *m) {
  if (unlikely(!mutex_ready(m))) return EINVAL;
  uint32_t self = self_port();
  uint32_t cur = __atomic_load_n(&m->lock, RLX);
  if (owner_of(cur) != owner_of(self)) {
    if (m->type != MUTEX_NORMAL) return EPERM;
    if (cur == 0) return 0; /* a normal mutex does not check */
  } else if (m->count) {
    m->count--;
    return 0;
  }
  uint32_t old = __atomic_exchange_n(&m->lock, 0, REL);
  if (!(old & NOWAITERS)) ulock_wake(UL_UNFAIR_LOCK, (void *)&m->lock, 0);
  return 0;
}
EXPORT int pthread_mutex_init(struct mutex *m, const struct mutexattr *a) {
  if (a && a->sig != PTHREAD_MUTEXATTR_SIG) return EINVAL;
  m->lock = 0;
  m->count = 0;
  m->type = a ? a->type : MUTEX_NORMAL;
  m->protocol = a ? a->protocol : 0;
  m->policy = a ? a->policy : 0;
  m->pshared = a ? a->pshared : 2;
  m->prioceiling = a ? (uint32_t)a->prioceiling : 0;
  __atomic_store_n(&m->sig, PTHREAD_MUTEX_SIG, REL);
  return 0;
}
EXPORT int pthread_mutex_destroy(struct mutex *m) {
  long sig = m->sig;
  if (sig != PTHREAD_MUTEX_SIG && sig != PTHREAD_MUTEX_SIG_init && sig != PTHREAD_ERRORCHECK_MUTEX_SIG_init &&
      sig != PTHREAD_RECURSIVE_MUTEX_SIG_init && sig != PTHREAD_FIRSTFIT_MUTEX_SIG_init)
    return EINVAL;
  if (sig == PTHREAD_MUTEX_SIG && m->lock) return EBUSY;
  m->sig = 0;
  return 0;
}
EXPORT int pthread_mutex_getprioceiling(const struct mutex *m, int *c) {
  if (m->sig != PTHREAD_MUTEX_SIG) return EINVAL;
  *c = (int)m->prioceiling;
  return 0;
}
EXPORT int pthread_mutex_setprioceiling(struct mutex *m, int c, int *old) {
  if (m->sig != PTHREAD_MUTEX_SIG) return EINVAL;
  if (old) *old = (int)m->prioceiling;
  m->prioceiling = (uint32_t)c;
  return 0;
}

EXPORT int pthread_mutexattr_init(struct mutexattr *a) {
  a->sig = PTHREAD_MUTEXATTR_SIG;
  a->type = MUTEX_NORMAL;
  a->protocol = 0;
  a->policy = 1;
  a->pshared = 2;
  a->prioceiling = 0;
  return 0;
}
#define ACHECK(a) do { if ((a)->sig != PTHREAD_MUTEXATTR_SIG) return EINVAL; } while (0)
EXPORT int pthread_mutexattr_destroy(struct mutexattr *a) {
  ACHECK(a);
  a->sig = 0;
  return 0;
}
EXPORT int pthread_mutexattr_settype(struct mutexattr *a, int type) {
  ACHECK(a);
  if (type < 0 || type > 2) return EINVAL;
  a->type = (uint8_t)type;
  return 0;
}
EXPORT int pthread_mutexattr_gettype(const struct mutexattr *a, int *type) {
  ACHECK(a);
  *type = a->type;
  return 0;
}
EXPORT int pthread_mutexattr_setprotocol(struct mutexattr *a, int p) {
  ACHECK(a);
  if (p < 0 || p > 2) return EINVAL;
  a->protocol = (uint8_t)p;
  return 0;
}
EXPORT int pthread_mutexattr_getprotocol(const struct mutexattr *a, int *p) {
  ACHECK(a);
  *p = a->protocol;
  return 0;
}
EXPORT int pthread_mutexattr_setpolicy_np(struct mutexattr *a, int p) {
  ACHECK(a);
  if (p != 1 && p != 3) return EINVAL; /* FAIRSHARE, FIRSTFIT */
  a->policy = (uint8_t)p;
  return 0;
}
EXPORT int pthread_mutexattr_getpolicy_np(const struct mutexattr *a, int *p) {
  ACHECK(a);
  *p = a->policy;
  return 0;
}
EXPORT int pthread_mutexattr_setpshared(struct mutexattr *a, int s) {
  ACHECK(a);
  if (s != 1 && s != 2) return EINVAL;
  a->pshared = (uint8_t)s;
  return 0;
}
EXPORT int pthread_mutexattr_getpshared(const struct mutexattr *a, int *s) {
  ACHECK(a);
  *s = a->pshared;
  return 0;
}
EXPORT int pthread_mutexattr_setprioceiling(struct mutexattr *a, int c) {
  ACHECK(a);
  a->prioceiling = c;
  return 0;
}

/* ---- condition variables ---- */

struct cond {
  volatile long sig;
  volatile uint32_t seq;
  volatile uint32_t waiters;
  struct mutex *mutex;
  uint8_t pshared;
};
_Static_assert(sizeof(struct cond) <= 48, "pthread_cond_t size");
struct condattr { long sig; uint8_t pshared; };

static bool cond_ready(struct cond *c) {
  long sig = c->sig;
  if (likely(sig == PTHREAD_COND_SIG)) return true;
  if (sig != PTHREAD_COND_SIG_init) return false;
  __atomic_compare_exchange_n(&c->sig, &sig, PTHREAD_COND_SIG, false, REL, RLX);
  return c->sig == PTHREAD_COND_SIG;
}

/* an attribute object that is not one is ignored */
EXPORT int pthread_cond_init(struct cond *c, const struct condattr *a) {
  if (a && a->sig != PTHREAD_CONDATTR_SIG) a = NULL;
  c->seq = 0;
  c->waiters = 0;
  c->mutex = NULL;
  c->pshared = a ? a->pshared : 2;
  __atomic_store_n(&c->sig, PTHREAD_COND_SIG, REL);
  return 0;
}
EXPORT int pthread_cond_destroy(struct cond *c) {
  if (c->sig != PTHREAD_COND_SIG && c->sig != PTHREAD_COND_SIG_init) return EINVAL;
  if (c->sig == PTHREAD_COND_SIG && __atomic_load_n(&c->waiters, RLX)) return EBUSY;
  c->sig = 0;
  return 0;
}

int __gettimeofday(struct timeval *, void *);

/* timeout_ns: 0 waits forever. A cancelable wait is a cancellation point:
 * a pending cancel is acted on before waiting and, with the mutex taken
 * again, after the wait ends; the wait is sliced so a cancel that arrives
 * just before it blocks is still seen. */
#define CANCEL_SLICE_NS 50000000ull
void pthread_testcancel(void);
static bool cancel_pending(void) {
  pthread_t self = pthread_self();
  return self && (self->cancel & (CANCELED | CANCEL_DISABLE)) == CANCELED;
}
static int cond_wait_impl(struct cond *c, struct mutex *m, uint64_t timeout_ns, bool cancelable) {
  if (!cond_ready(c) || !mutex_ready(m)) return EINVAL;
  uint32_t self = self_port();
  if (owner_of(__atomic_load_n(&m->lock, RLX)) != owner_of(self) && m->type != MUTEX_NORMAL) return EPERM;
  if (cancelable) pthread_testcancel();
  uint32_t seq = __atomic_load_n(&c->seq, ACQ);
  __atomic_fetch_add(&c->waiters, 1, __ATOMIC_SEQ_CST);
  c->mutex = m;
  uint32_t count = m->count;
  m->count = 0;
  uint32_t old = __atomic_exchange_n(&m->lock, 0, REL);
  if (!(old & NOWAITERS)) ulock_wake(UL_UNFAIR_LOCK, (void *)&m->lock, 0);
  int r;
  uint64_t left = timeout_ns;
  for (;;) {
    uint64_t slice = cancelable && (!left || left > CANCEL_SLICE_NS) ? CANCEL_SLICE_NS : left;
    r = ulock_wait(UL_COMPARE_AND_WAIT, (void *)&c->seq, seq, slice);
    if (r != -ETIMEDOUT || slice == left) break;
    if (__atomic_load_n(&c->seq, RLX) != seq || (cancelable && cancel_pending())) break;
    if (left) left -= slice;
  }
  __atomic_fetch_sub(&c->waiters, 1, __ATOMIC_SEQ_CST);
  uint32_t z = 0;
  if (!__atomic_compare_exchange_n(&m->lock, &z, self, false, ACQ, RLX)) mutex_wait_loop(m, self);
  m->count = count;
  if (cancelable) pthread_testcancel();
  return (r == -ETIMEDOUT && __atomic_load_n(&c->seq, RLX) == seq) ? ETIMEDOUT : 0;
}
static int cond_wait(struct cond *c, struct mutex *m, uint64_t timeout_ns) {
  return cond_wait_impl(c, m, timeout_ns, true);
}
EXPORT int pthread_cond_wait(struct cond *c, struct mutex *m) { return cond_wait(c, m, 0); }
EXPORT int pthread_cond_wait$NOCANCEL(struct cond *c, struct mutex *m) { return cond_wait_impl(c, m, 0, false); }
EXPORT int pthread_cond_timedwait_relative_np(struct cond *c, struct mutex *m, const struct timespec *rel) {
  if (!cond_ready(c) || !mutex_ready(m)) return EINVAL;
  if (!rel || rel->tv_nsec < 0 || rel->tv_nsec >= 1000000000) return EINVAL;
  if (rel->tv_sec < 0 || (rel->tv_sec == 0 && rel->tv_nsec == 0)) return ETIMEDOUT;
  uint64_t ns = (uint64_t)rel->tv_sec * 1000000000ull + (uint64_t)rel->tv_nsec;
  return cond_wait(c, m, ns);
}
EXPORT int pthread_cond_timedwait(struct cond *c, struct mutex *m, const struct timespec *abs) {
  if (!cond_ready(c) || !mutex_ready(m)) return EINVAL;
  if (!abs || abs->tv_nsec < 0 || abs->tv_nsec >= 1000000000) return EINVAL;
  struct timeval now;
  __gettimeofday(&now, NULL);
  int64_t ns = ((int64_t)abs->tv_sec - now.tv_sec) * 1000000000ll + (abs->tv_nsec - (int64_t)now.tv_usec * 1000);
  if (ns <= 0) return ETIMEDOUT;
  return cond_wait(c, m, (uint64_t)ns);
}
EXPORT int pthread_cond_timedwait$NOCANCEL(struct cond *c, struct mutex *m, const struct timespec *abs) {
  if (!cond_ready(c) || !mutex_ready(m)) return EINVAL;
  if (!abs || abs->tv_nsec < 0 || abs->tv_nsec >= 1000000000) return EINVAL;
  struct timeval now;
  __gettimeofday(&now, NULL);
  int64_t ns = ((int64_t)abs->tv_sec - now.tv_sec) * 1000000000ll + (abs->tv_nsec - (int64_t)now.tv_usec * 1000);
  if (ns <= 0) return ETIMEDOUT;
  return cond_wait_impl(c, m, (uint64_t)ns, false);
}
EXPORT int pthread_cond_signal(struct cond *c) {
  if (!cond_ready(c)) return EINVAL;
  __atomic_fetch_add(&c->seq, 1, __ATOMIC_SEQ_CST);
  if (__atomic_load_n(&c->waiters, __ATOMIC_SEQ_CST)) ulock_wake(UL_COMPARE_AND_WAIT, (void *)&c->seq, 0);
  return 0;
}
EXPORT int pthread_cond_broadcast(struct cond *c) {
  if (!cond_ready(c)) return EINVAL;
  __atomic_fetch_add(&c->seq, 1, __ATOMIC_SEQ_CST);
  if (__atomic_load_n(&c->waiters, __ATOMIC_SEQ_CST))
    ulock_wake(UL_COMPARE_AND_WAIT | ULF_WAKE_ALL, (void *)&c->seq, 0);
  return 0;
}
/* waking one particular waiter: wake them all, the rest see a spurious wakeup */
EXPORT int pthread_cond_signal_thread_np(struct cond *c, pthread_t t) {
  (void)t;
  return pthread_cond_broadcast(c);
}

EXPORT int pthread_condattr_init(struct condattr *a) {
  a->sig = PTHREAD_CONDATTR_SIG;
  a->pshared = 2;
  return 0;
}
EXPORT int pthread_condattr_destroy(struct condattr *a) {
  a->sig = 0;
  return 0;
}
EXPORT int pthread_condattr_setpshared(struct condattr *a, int s) {
  if (a->sig != PTHREAD_CONDATTR_SIG || (s != 1 && s != 2)) return EINVAL;
  a->pshared = (uint8_t)s;
  return 0;
}
EXPORT int pthread_condattr_getpshared(const struct condattr *a, int *s) {
  if (a->sig != PTHREAD_CONDATTR_SIG) return EINVAL;
  *s = a->pshared;
  return 0;
}

/* ---- read-write locks ---- */

#define RW_WRITER 0x40000000u
#define RW_READERS 0x3fffffffu

struct rwlock {
  volatile long sig;
  volatile uint32_t state;
  volatile uint32_t seq;
  volatile uint32_t waiters;
  uint32_t owner;
  uint8_t pshared;
};
_Static_assert(sizeof(struct rwlock) <= 200, "pthread_rwlock_t size");
struct rwlockattr { long sig; uint8_t pshared; };

static bool rw_ready(struct rwlock *l) {
  long sig = l->sig;
  if (likely(sig == PTHREAD_RWLOCK_SIG)) return true;
  if (sig != PTHREAD_RWLOCK_SIG_init) return false;
  __atomic_compare_exchange_n(&l->sig, &sig, PTHREAD_RWLOCK_SIG, false, REL, RLX);
  return l->sig == PTHREAD_RWLOCK_SIG;
}
EXPORT int pthread_rwlock_init(struct rwlock *l, const struct rwlockattr *a) {
  if (a && a->sig != PTHREAD_RWLOCKATTR_SIG) return EINVAL;
  l->state = 0;
  l->seq = 0;
  l->waiters = 0;
  l->owner = 0;
  l->pshared = a ? a->pshared : 2;
  __atomic_store_n(&l->sig, PTHREAD_RWLOCK_SIG, REL);
  return 0;
}
EXPORT int pthread_rwlock_destroy(struct rwlock *l) {
  if (l->sig != PTHREAD_RWLOCK_SIG && l->sig != PTHREAD_RWLOCK_SIG_init) return EINVAL;
  if (l->sig == PTHREAD_RWLOCK_SIG && l->state) return EBUSY;
  l->sig = 0;
  return 0;
}
static void rw_wait(struct rwlock *l, uint32_t seq) {
  __atomic_fetch_add(&l->waiters, 1, __ATOMIC_SEQ_CST);
  ulock_wait(UL_COMPARE_AND_WAIT, (void *)&l->seq, seq, 0);
  __atomic_fetch_sub(&l->waiters, 1, __ATOMIC_SEQ_CST);
}
static int rd_try(struct rwlock *l, bool block) {
  if (!rw_ready(l)) return EINVAL;
  for (;;) {
    uint32_t seq = __atomic_load_n(&l->seq, ACQ);
    uint32_t s = __atomic_load_n(&l->state, ACQ);
    if (!(s & RW_WRITER)) {
      if ((s & RW_READERS) == RW_READERS) return EAGAIN;
      if (__atomic_compare_exchange_n(&l->state, &s, s + 1, false, ACQ, RLX)) return 0;
      continue;
    }
    if (l->owner == self_port()) return EDEADLK;
    if (!block) return EBUSY;
    rw_wait(l, seq);
  }
}
static int wr_try(struct rwlock *l, bool block) {
  if (!rw_ready(l)) return EINVAL;
  uint32_t self = self_port();
  for (;;) {
    uint32_t seq = __atomic_load_n(&l->seq, ACQ);
    uint32_t s = __atomic_load_n(&l->state, ACQ);
    if (s == 0) {
      if (__atomic_compare_exchange_n(&l->state, &s, RW_WRITER, false, ACQ, RLX)) {
        l->owner = self;
        return 0;
      }
      continue;
    }
    if ((s & RW_WRITER) && l->owner == self) return EDEADLK;
    if (!block) return EBUSY;
    rw_wait(l, seq);
  }
}
EXPORT int pthread_rwlock_rdlock(struct rwlock *l) { return rd_try(l, true); }
EXPORT int pthread_rwlock_tryrdlock(struct rwlock *l) { return rd_try(l, false); }
EXPORT int pthread_rwlock_wrlock(struct rwlock *l) { return wr_try(l, true); }
EXPORT int pthread_rwlock_trywrlock(struct rwlock *l) { return wr_try(l, false); }
EXPORT int pthread_rwlock_unlock(struct rwlock *l) {
  if (!rw_ready(l)) return EINVAL;
  uint32_t s = __atomic_load_n(&l->state, ACQ);
  if (s & RW_WRITER) {
    if (l->owner != self_port()) return EPERM;
    l->owner = 0;
    __atomic_store_n(&l->state, 0, REL);
  } else if (s & RW_READERS) {
    __atomic_fetch_sub(&l->state, 1, REL);
  } else {
    return 0; /* not locked: nothing to release, as Apple's answers */
  }
  __atomic_fetch_add(&l->seq, 1, __ATOMIC_SEQ_CST);
  if (__atomic_load_n(&l->waiters, __ATOMIC_SEQ_CST))
    ulock_wake(UL_COMPARE_AND_WAIT | ULF_WAKE_ALL, (void *)&l->seq, 0);
  return 0;
}
EXPORT int pthread_rwlockattr_init(struct rwlockattr *a) {
  a->sig = PTHREAD_RWLOCKATTR_SIG;
  a->pshared = 2;
  return 0;
}
EXPORT int pthread_rwlockattr_destroy(struct rwlockattr *a) {
  a->sig = 0;
  return 0;
}
EXPORT int pthread_rwlockattr_setpshared(struct rwlockattr *a, int s) {
  if (a->sig != PTHREAD_RWLOCKATTR_SIG || (s != 1 && s != 2)) return EINVAL;
  a->pshared = (uint8_t)s;
  return 0;
}
EXPORT int pthread_rwlockattr_getpshared(const struct rwlockattr *a, int *s) {
  if (a->sig != PTHREAD_RWLOCKATTR_SIG) return EINVAL;
  *s = a->pshared;
  return 0;
}

/* ---- dependencies: one value handed from its owner to waiters ---- */

struct dependency { uint32_t owner; volatile uint32_t state; void *value; };
EXPORT void pthread_dependency_init_np(struct dependency *d, pthread_t owner, void *attr) {
  (void)attr;
  d->owner = owner->kport ? owner->kport : self_port();
  d->state = 0;
  d->value = NULL;
}
/* any thread fulfills; only the owner waits */
EXPORT void pthread_dependency_fulfill_np(struct dependency *d, void *value) {
  d->value = value;
  uint32_t old = __atomic_exchange_n(&d->state, 1, __ATOMIC_SEQ_CST);
  if (old == 1) pthread_crash("BUG IN CLIENT OF LIBPTHREAD: Fulfilling a dependency twice\n");
  if (old == 2) ulock_wake(UL_COMPARE_AND_WAIT | ULF_WAKE_ALL, (void *)&d->state, 0);
}
EXPORT void *pthread_dependency_wait_np(struct dependency *d) {
  if (d->owner != self_port())
    pthread_crash("BUG IN CLIENT OF LIBPTHREAD: Waiting on a dependency not owned by current thread\n");
  for (;;) {
    uint32_t s = __atomic_load_n(&d->state, ACQ);
    if (s == 1) return d->value;
    if (s == 0 && !__atomic_compare_exchange_n(&d->state, &s, 2, false, RLX, RLX)) continue;
    ulock_wait(UL_COMPARE_AND_WAIT, (void *)&d->state, 2, 0);
  }
}
