/* libsystem_pthread: thread attributes, keys and TSD, pthread_once, QoS
 * calls, and the workqueue interface libdispatch uses. */
#include "pthread_internal.h"

#define A(attr) ((struct pthread_attr_impl *)(attr))
/* no NULL check: a NULL attribute faults, as in Apple's library */
#define CHECK(attr) do { if (A(attr)->sig != PTHREAD_ATTR_SIG) return EINVAL; } while (0)

enum {
  WL_SCHED_PRI = 1, WL_SCHED_POL = 2, WL_CPU_PERCENT = 4, WL_WORK_INTERVAL = 8, WL_BOUND_THREAD = 16,
};

/* ---- attributes ---- */

EXPORT int pthread_attr_init(pthread_attr_t *attr) {
  *A(attr) = default_attr;
  return 0;
}
EXPORT int pthread_attr_destroy(pthread_attr_t *attr) {
  CHECK(attr);
  A(attr)->sig = 0;
  return 0;
}
EXPORT int pthread_attr_setdetachstate(pthread_attr_t *attr, int state) {
  CHECK(attr);
  if (state != 1 /* JOINABLE */ && state != 2 /* DETACHED */) return EINVAL;
  A(attr)->detached = state == 2;
  return 0;
}
EXPORT int pthread_attr_getdetachstate(const pthread_attr_t *attr, int *state) {
  CHECK(attr);
  *state = A(attr)->detached ? 2 : 1;
  return 0;
}
EXPORT int pthread_attr_setinheritsched(pthread_attr_t *attr, int v) {
  CHECK(attr);
  if (v != 1 && v != 2) return EINVAL;
  A(attr)->inherit = (uint32_t)v;
  return 0;
}
EXPORT int pthread_attr_getinheritsched(const pthread_attr_t *attr, int *v) {
  CHECK(attr);
  *v = (int)A(attr)->inherit;
  return 0;
}
EXPORT int pthread_attr_setschedpolicy(pthread_attr_t *attr, int policy) {
  CHECK(attr);
  if (policy != 1 && policy != 2 && policy != 4) return EINVAL; /* OTHER, RR, FIFO */
  A(attr)->policy = (uint32_t)policy;
  A(attr)->workloop_flags |= WL_SCHED_POL;
  return 0;
}
EXPORT int pthread_attr_getschedpolicy(const pthread_attr_t *attr, int *policy) {
  CHECK(attr);
  *policy = (int)A(attr)->policy;
  return 0;
}
struct sched_param { int sched_priority; char opaque[4]; };
EXPORT int pthread_attr_setschedparam(pthread_attr_t *attr, const struct sched_param *p) {
  CHECK(attr);
  A(attr)->priority = p->sched_priority;
  A(attr)->workloop_flags |= WL_SCHED_PRI;
  return 0;
}
EXPORT int pthread_attr_getschedparam(const pthread_attr_t *attr, struct sched_param *p) {
  CHECK(attr);
  p->sched_priority = A(attr)->priority;
  return 0;
}
EXPORT int pthread_attr_setscope(pthread_attr_t *attr, int scope) {
  CHECK(attr);
  if (scope == 1 /* SYSTEM */) return 0;
  return scope == 2 /* PROCESS */ ? ENOTSUP : EINVAL;
}
EXPORT int pthread_attr_getscope(const pthread_attr_t *attr, int *scope) {
  CHECK(attr);
  *scope = 1;
  return 0;
}
#define PTHREAD_STACK_MIN 16384
EXPORT int pthread_attr_setstacksize(pthread_attr_t *attr, size_t size) {
  CHECK(attr);
  if (size < PTHREAD_STACK_MIN || (size & (PAGE16K - 1))) return EINVAL;
  A(attr)->stacksize = size;
  return 0;
}
EXPORT int pthread_attr_getstacksize(const pthread_attr_t *attr, size_t *size) {
  CHECK(attr);
  *size = A(attr)->stacksize;
  return 0;
}
EXPORT int pthread_attr_setstackaddr(pthread_attr_t *attr, void *addr) {
  CHECK(attr);
  if ((uintptr_t)addr & (PAGE16K - 1)) return EINVAL;
  A(attr)->stackaddr = addr;
  return 0;
}
EXPORT int pthread_attr_getstackaddr(const pthread_attr_t *attr, void **addr) {
  CHECK(attr);
  *addr = A(attr)->stackaddr;
  return 0;
}
EXPORT int pthread_attr_setstack(pthread_attr_t *attr, void *addr, size_t size) {
  CHECK(attr);
  if (((uintptr_t)addr & (PAGE16K - 1)) || size < PTHREAD_STACK_MIN || (size & (PAGE16K - 1))) return EINVAL;
  A(attr)->stackaddr = (char *)addr + size;
  A(attr)->stacksize = size;
  return 0;
}
EXPORT int pthread_attr_getstack(const pthread_attr_t *attr, void **addr, size_t *size) {
  CHECK(attr);
  *addr = A(attr)->stackaddr ? (char *)A(attr)->stackaddr - A(attr)->stacksize : NULL;
  *size = A(attr)->stacksize;
  return 0;
}
EXPORT int pthread_attr_setguardsize(pthread_attr_t *attr, size_t size) {
  CHECK(attr);
  if (size % PAGE16K) return EINVAL;
  A(attr)->guardsize = size;
  return 0;
}
EXPORT int pthread_attr_getguardsize(const pthread_attr_t *attr, size_t *size) {
  CHECK(attr);
  *size = A(attr)->guardsize;
  return 0;
}
uint32_t _pthread_qos_class_encode(unsigned cls, int relpri, unsigned long flags);
EXPORT int pthread_attr_set_qos_class_np(pthread_attr_t *attr, unsigned cls, int relpri) {
  CHECK(attr);
  /* an unknown class is stored as none, as Apple's library does */
  A(attr)->qos = _pthread_qos_class_encode(cls, relpri, 0);
  return 0;
}
EXPORT int pthread_attr_get_qos_class_np(pthread_attr_t *attr, unsigned *cls, int *relpri) {
  CHECK(attr);
  if (cls) *cls = class_from_qos(pp_qos(A(attr)->qos));
  if (relpri) *relpri = pp_relpri(A(attr)->qos);
  return 0;
}
EXPORT int pthread_attr_setcpupercent_np(pthread_attr_t *attr, int percent, unsigned long refill_ms) {
  CHECK(attr);
  if (percent < 0 || percent > 100) return EINVAL;
  A(attr)->cpupercent = (uint32_t)percent;
  A(attr)->refill_ms = (uint32_t)refill_ms;
  A(attr)->workloop_flags |= WL_CPU_PERCENT;
  return 0;
}
EXPORT int pthread_attr_setworkinterval_np(pthread_attr_t *attr, mach_port_t interval) {
  CHECK(attr);
  A(attr)->workinterval = interval;
  return 0;
}

/* ---- scheduling (advisory under Sable) ---- */

EXPORT int pthread_getschedparam(pthread_t t, int *policy, struct sched_param *p) {
  if (t != pthread_self() && !pthread_valid(t)) return ESRCH;
  if (policy) *policy = t->policy ? t->policy : 1;
  if (p) p->sched_priority = t->priority ? t->priority : 31;
  return 0;
}
EXPORT int pthread_setschedparam(pthread_t t, int policy, const struct sched_param *p) {
  if (t != pthread_self() && !pthread_valid(t)) return ESRCH;
  if (policy != 1 && policy != 2 && policy != 4) return EINVAL;
  t->policy = policy;
  t->priority = p->sched_priority;
  return 0;
}
EXPORT int pthread_setschedparam_np(pthread_t t, int policy, const struct sched_param *p) {
  return pthread_setschedparam(t, policy, p);
}

/* ---- keys and TSD ---- */

typedef void (*destructor_t)(void *);
static destructor_t destructors[PTHREAD_KEYS_MAX];
static uint8_t key_used[PTHREAD_KEYS_MAX];

EXPORT int pthread_key_create(unsigned long *key, destructor_t dtor) {
  list_lock();
  for (unsigned long k = PTHREAD_DYNAMIC_KEY_FIRST; k < PTHREAD_KEYS_MAX; k++)
    if (!key_used[k]) {
      key_used[k] = 1;
      destructors[k] = dtor;
      list_unlock();
      *key = k;
      return 0;
    }
  list_unlock();
  return EAGAIN;
}
EXPORT int pthread_key_delete(unsigned long key) {
  if (key < PTHREAD_DYNAMIC_KEY_FIRST || key >= PTHREAD_KEYS_MAX) return EINVAL;
  list_lock();
  if (!key_used[key]) {
    list_unlock();
    return EINVAL;
  }
  key_used[key] = 0;
  destructors[key] = NULL;
  for (pthread_t t = G.threads; t; t = t->next) t->tsd[key] = NULL;
  list_unlock();
  return 0;
}
/* static keys below 256 belong to the system's libraries */
EXPORT int pthread_key_init_np(int key, destructor_t dtor) {
  if (key < 1 || key >= PTHREAD_DYNAMIC_KEY_FIRST) return EINVAL;
  destructors[key] = dtor;
  key_used[key] = 1;
  return 0;
}
/* unchecked, as the inline TSD read is */
EXPORT void *pthread_getspecific(unsigned long key) { return sable_tsd()[key]; }
EXPORT int pthread_setspecific(unsigned long key, const void *value) {
  if (key == 0 || key >= PTHREAD_KEYS_MAX || (key >= PTHREAD_DYNAMIC_KEY_FIRST && !key_used[key])) return EINVAL;
  tsd_set((int)key, (void *)value);
  return 0;
}
EXPORT int _pthread_setspecific_static(unsigned long key, const void *value) {
  if (key >= PTHREAD_DYNAMIC_KEY_FIRST) return EINVAL;
  tsd_set((int)key, (void *)value);
  return 0;
}
EXPORT void *_pthread_getspecific_direct_np(unsigned long key) { return tsd_get((int)key); }
EXPORT int _pthread_has_direct_tsd(void) { return 1; }

HIDDEN void tsd_run_destructors(pthread_t self) {
  for (int round = 0; round < 4; round++) {
    bool again = false;
    for (int k = 10; k < PTHREAD_KEYS_MAX; k++) {
      destructor_t d = destructors[k];
      void *v = self->tsd[k];
      if (d && v) {
        self->tsd[k] = NULL;
        d(v);
        again = true;
      }
    }
    if (!again) break;
  }
}

/* ---- pthread_once ---- */

typedef struct { long sig; volatile long state; } pthread_once_t;
typedef void (*os_function_t)(void *);
void _os_once(volatile long *pred, void *ctxt, os_function_t fn);
static void once_call(void *f) { ((void (*)(void))f)(); }
EXPORT int pthread_once(pthread_once_t *once, void (*fn)(void)) {
  if (__atomic_load_n(&once->state, __ATOMIC_ACQUIRE) == ~0l) return 0;
  _os_once(&once->state, (void *)fn, once_call);
  return 0;
}

/* ---- QoS of threads ---- */

uint32_t _pthread_qos_class_encode(unsigned cls, int relpri, unsigned long flags);
int __bsdthread_ctl(uintptr_t cmd, uintptr_t a1, uintptr_t a2, uintptr_t a3);
#define BSDTHREAD_CTL_SET_QOS 0x10
#define BSDTHREAD_CTL_QOS_OVERRIDE_START 0x40
#define BSDTHREAD_CTL_QOS_OVERRIDE_END 0x80
#define BSDTHREAD_CTL_SET_SELF 0x100
#define BSDTHREAD_CTL_QOS_OVERRIDE_RESET 0x200
#define BSDTHREAD_CTL_QOS_OVERRIDE_DISPATCH 0x400
#define BSDTHREAD_CTL_QOS_DISPATCH_ASYNCHRONOUS_OVERRIDE_ADD 0x401
#define BSDTHREAD_CTL_QOS_MAX_PARALLELISM 0x800
#define BSDTHREAD_CTL_WORKQ_ALLOW_KILL 0x1000
#define BSDTHREAD_CTL_WORKQ_ALLOW_SIGMASK 0x4000

EXPORT unsigned qos_class_self(void) { return class_from_qos(pp_qos((uint32_t)(uintptr_t)tsd_get(TSD_QOS))); }
EXPORT unsigned qos_class_main(void) { return class_from_qos(pp_qos(G.main_pp)); }
EXPORT int pthread_get_qos_class_np(pthread_t t, unsigned *cls, int *relpri) {
  uint32_t pp = (uint32_t)(uintptr_t)t->tsd[TSD_QOS];
  if (cls) *cls = class_from_qos(pp_qos(pp));
  if (relpri) *relpri = pp_relpri(pp);
  return 0;
}

#define SET_SELF_QOS 0x1
#define SET_SELF_VOUCHER 0x2
#define SET_SELF_FIXEDPRIORITY 0x4
#define SET_SELF_TIMESHARE 0x8
#define SET_SELF_WQ_KEVENT_UNBIND 0x10

EXPORT int _pthread_set_properties_self(unsigned long flags, uint32_t pp, mach_port_t voucher) {
  if (flags & SET_SELF_QOS) tsd_set(TSD_QOS, (void *)(uintptr_t)(pp & ~(PP_OVERCOMMIT | PP_NEEDS_UNBIND)));
  int r = __bsdthread_ctl(BSDTHREAD_CTL_SET_SELF, pp, voucher, flags);
  return r == -1 ? errno : 0;
}
EXPORT int pthread_set_qos_class_self_np(unsigned cls, int relpri) {
  int q = qos_from_class(cls);
  if (!q || relpri > 0 || relpri < -15) return EINVAL;
  return _pthread_set_properties_self(SET_SELF_QOS, pp_make(q, relpri, 0), 0);
}
EXPORT int pthread_set_qos_class_np(pthread_t t, unsigned cls, int relpri) {
  if (t != pthread_self()) return EPERM;
  return pthread_set_qos_class_self_np(cls, relpri);
}
EXPORT int pthread_set_fixedpriority_self(void) {
  return _pthread_set_properties_self(SET_SELF_FIXEDPRIORITY, 0, 0);
}
EXPORT int pthread_set_timeshare_self(void) {
  return _pthread_set_properties_self(SET_SELF_TIMESHARE, 0, 0);
}

/* overrides: the kernel treats them as advisory */
struct override { uint32_t sig; mach_port_t port; uint32_t pp; };
static struct override override_pool[64];
static volatile uint32_t override_next;
EXPORT void *pthread_override_qos_class_start_np(pthread_t t, unsigned cls, int relpri) {
  int q = qos_from_class(cls);
  if (!q) return NULL;
  struct override *o = &override_pool[__atomic_fetch_add(&override_next, 1, __ATOMIC_RELAXED) % 64];
  o->sig = 0x4f565244; /* 'OVRD' */
  o->port = t->kport;
  o->pp = pp_make(q, relpri, 0);
  __bsdthread_ctl(BSDTHREAD_CTL_QOS_OVERRIDE_START, o->port, o->pp, (uintptr_t)o);
  return o;
}
EXPORT int pthread_override_qos_class_end_np(void *ov) {
  struct override *o = ov;
  if (o->sig != 0x4f565244) __builtin_trap(); /* not an override: a client bug */
  __bsdthread_ctl(BSDTHREAD_CTL_QOS_OVERRIDE_END, o->port, (uintptr_t)o, 0);
  o->sig = 0;
  return 0;
}
EXPORT int _pthread_qos_override_start_direct(mach_port_t port, uint32_t pp, void *resource) {
  int r = __bsdthread_ctl(BSDTHREAD_CTL_QOS_OVERRIDE_START, port, pp, (uintptr_t)resource);
  return r == -1 ? errno : 0;
}
EXPORT int _pthread_qos_override_end_direct(mach_port_t port, void *resource) {
  int r = __bsdthread_ctl(BSDTHREAD_CTL_QOS_OVERRIDE_END, port, (uintptr_t)resource, 0);
  return r == -1 ? errno : 0;
}
EXPORT int _pthread_workqueue_override_start_direct(mach_port_t port, uint32_t pp) {
  int r = __bsdthread_ctl(BSDTHREAD_CTL_QOS_OVERRIDE_DISPATCH, port, pp, 0);
  return r == -1 ? errno : 0;
}
EXPORT int _pthread_workqueue_override_start_direct_check_owner(mach_port_t port, uint32_t pp, void *ulock) {
  int r = __bsdthread_ctl(BSDTHREAD_CTL_QOS_OVERRIDE_DISPATCH, port, pp, (uintptr_t)ulock);
  return r == -1 ? errno : 0;
}
EXPORT int _pthread_workqueue_override_reset(void) {
  int r = __bsdthread_ctl(BSDTHREAD_CTL_QOS_OVERRIDE_RESET, 0, 0, 0);
  return r == -1 ? errno : 0;
}
EXPORT int _pthread_workqueue_asynchronous_override_add(mach_port_t port, uint32_t pp, void *resource) {
  int r = __bsdthread_ctl(BSDTHREAD_CTL_QOS_DISPATCH_ASYNCHRONOUS_OVERRIDE_ADD, port, pp, (uintptr_t)resource);
  return r == -1 ? errno : 0;
}
EXPORT int pthread_qos_max_parallelism(unsigned cls, unsigned long flags) {
  /* QOS_PARALLELISM_COUNT_LOGICAL is the one caller flag; an unknown class
   * counts as unspecified */
  return __bsdthread_ctl(BSDTHREAD_CTL_QOS_MAX_PARALLELISM, (uintptr_t)qos_from_class(cls), flags & 0x1, 0);
}
EXPORT int pthread_time_constraint_max_parallelism(unsigned long flags) {
  return __bsdthread_ctl(BSDTHREAD_CTL_QOS_MAX_PARALLELISM, 0, (flags & 0x1) | 0x2 /* REALTIME */, 0);
}
EXPORT int __pthread_workqueue_setkill(int enable) {
  return __bsdthread_ctl(BSDTHREAD_CTL_WORKQ_ALLOW_KILL, (uintptr_t)enable, 0, 0);
}
EXPORT int _pthread_workqueue_allow_send_signals(uint32_t mask) {
  return __bsdthread_ctl(BSDTHREAD_CTL_WORKQ_ALLOW_SIGMASK, mask, 0, 0);
}

int __sable_spawnattr_set_qos(void **attr, int qos);
EXPORT int posix_spawnattr_set_qos_class_np(void **attr, unsigned cls) {
  int q = qos_from_class(cls);
  if (!q) return EINVAL;
  return __sable_spawnattr_set_qos(attr, q);
}

/* ---- the workqueue ---- */

#define WQ_FLAG_THREAD_PRIO_MASK 0x00000fff
#define WQ_FLAG_THREAD_PRIO_SCHED 0x00008000
#define WQ_FLAG_THREAD_PRIO_QOS 0x00004000
#define WQ_FLAG_THREAD_OVERCOMMIT 0x00010000
#define WQ_FLAG_THREAD_REUSE 0x00020000
#define WQ_FLAG_THREAD_KEVENT 0x00080000
#define WQ_FLAG_THREAD_EVENT_MANAGER 0x00100000
#define WQ_FLAG_THREAD_WORKLOOP 0x00400000
#define WQ_FLAG_THREAD_OUTSIDEQOS 0x00800000
#define WQ_FLAG_THREAD_COOPERATIVE 0x01000000
#define WQ_KEVENT_LIST_LEN 16
#define KEVENT_QOS_SIZE 72

#define WQOPS_THREAD_RETURN 0x04
#define WQOPS_QUEUE_NEWSPISUPP 0x10
#define WQOPS_QUEUE_REQTHREADS 0x20
#define WQOPS_THREAD_KEVENT_RETURN 0x40
#define WQOPS_SET_EVENT_MANAGER_PRIORITY 0x80
#define WQOPS_THREAD_WORKLOOP_RETURN 0x100
#define WQOPS_SHOULD_NARROW 0x200
#define WQOPS_SETUP_DISPATCH 0x400
#define WQOPS_QUEUE_REQTHREADS2 0x30

typedef void (*workq_fn)(uint32_t pp);
typedef void (*kevent_fn)(void **events, int *nevents);
typedef void (*workloop_fn)(uint64_t *id, void **events, int *nevents);
static workq_fn wq_cb;
static kevent_fn kevent_cb;
static workloop_fn workloop_cb;

int __workq_open(void);
int __workq_kernreturn(int op, void *item, int affinity, int prio);
uint64_t __thread_selfid(void);

struct workq_config {
  uint32_t flags, version;
  uint64_t kevent_cb, workloop_cb, workq_cb, queue_serialno_offs, queue_label_offs;
};
struct dispatch_config {
  uint32_t version, flags;
  uint64_t queue_serialno_offs, queue_label_offs;
};

static int workq_setup(workq_fn w, kevent_fn k, workloop_fn l, uint64_t serialno, uint64_t label) {
  if (wq_cb || kevent_cb || workloop_cb) return EBUSY;
  if (__workq_open() == -1 && errno != EBUSY) return errno;
  struct dispatch_config d = {1, 0, serialno, label};
  __workq_kernreturn(WQOPS_SETUP_DISPATCH, &d, (int)sizeof(d), 0);
  wq_cb = w;
  kevent_cb = k;
  workloop_cb = l;
  return 0;
}
EXPORT int pthread_workqueue_setup(struct workq_config *cfg, size_t size) {
  if (size < 32 || cfg->version < 1) return EINVAL;
  return workq_setup((workq_fn)(uintptr_t)cfg->workq_cb, (kevent_fn)(uintptr_t)cfg->kevent_cb,
                     (workloop_fn)(uintptr_t)cfg->workloop_cb, size >= 40 ? cfg->queue_serialno_offs : 0,
                     size >= 48 ? cfg->queue_label_offs : 0);
}
EXPORT int _pthread_workqueue_init_with_workloop(workq_fn w, kevent_fn k, workloop_fn l, int offset, int flags) {
  (void)flags;
  return workq_setup(w, k, l, (uint64_t)offset, 0);
}
EXPORT int _pthread_workqueue_init_with_kevent(workq_fn w, kevent_fn k, int offset, int flags) {
  (void)flags;
  return workq_setup(w, k, NULL, (uint64_t)offset, 0);
}
EXPORT int _pthread_workqueue_init(workq_fn w, int offset, int flags) {
  (void)flags;
  return workq_setup(w, NULL, NULL, (uint64_t)offset, 0);
}
EXPORT int _pthread_workqueue_supported(void) { return (int)G.features; }
/* before the workqueue is set up there is nothing to add threads to */
EXPORT int _pthread_workqueue_addthreads(int n, uint32_t pp) {
  if (!wq_cb) return EPERM;
  int r = __workq_kernreturn(WQOPS_QUEUE_REQTHREADS, NULL, n, (int)pp);
  return r == -1 ? errno : 0;
}
EXPORT int _pthread_workqueue_add_cooperativethreads(int n, uint32_t pp) {
  if (!wq_cb) return EPERM;
  int r = __workq_kernreturn(WQOPS_QUEUE_REQTHREADS2, NULL, n, (int)pp);
  return r == -1 ? errno : 0;
}
EXPORT int _pthread_workqueue_set_event_manager_priority(uint32_t pp) {
  int r = __workq_kernreturn(WQOPS_SET_EVENT_MANAGER_PRIORITY, NULL, (int)pp, 0);
  return r == -1 ? errno : 0;
}
EXPORT int _pthread_workqueue_should_narrow(uint32_t pp) {
  int r = __workq_kernreturn(WQOPS_SHOULD_NARROW, NULL, (int)pp, 0);
  return r == -1 ? 0 : r;
}
EXPORT bool _pthread_workqueue_allow_kill(void) { return true; }

int __kqueue_workloop_ctl(unsigned cmd, uint64_t options, void *addr, size_t size);
struct __attribute__((packed)) workloop_params {
  int version, flags;
  uint64_t id;
  int sched_pri, sched_pol;
  uint32_t cpu_pct, cpu_refill;
  mach_port_t interval;
};
EXPORT int _pthread_workloop_create(uint64_t id, uint64_t options, const pthread_attr_t *attr) {
  const struct pthread_attr_impl *a = (const void *)attr;
  if (!a || a->sig != PTHREAD_ATTR_SIG || (options & ~1ull)) return EINVAL;
  struct workloop_params p = {
    .version = sizeof(p), .flags = a->workloop_flags, .id = id,
    .sched_pri = a->priority, .sched_pol = (int)a->policy,
    .cpu_pct = a->cpupercent, .cpu_refill = a->refill_ms, .interval = a->workinterval,
  };
  if (options & 1) p.flags |= WL_BOUND_THREAD;
  if (p.interval && p.interval != (mach_port_t)-1) p.flags |= WL_WORK_INTERVAL;
  int r = __kqueue_workloop_ctl(1 /* KQ_WORKLOOP_CREATE */, 0, &p, sizeof(p));
  return r == -1 ? errno : 0;
}
EXPORT int _pthread_workloop_destroy(uint64_t id) {
  struct workloop_params p = {.version = sizeof(p), .id = id};
  int r = __kqueue_workloop_ctl(2 /* KQ_WORKLOOP_DESTROY */, 0, &p, sizeof(p));
  return r == -1 ? errno : 0;
}

/* workgroup function table (os_workgroup); kept for the runtime to read */
static const void *workgroup_functions;
NORETURN void pthread_crash(const char *msg);
EXPORT int pthread_install_workgroup_functions_np(const void *fns) {
  if (*(const int *)fns == 0 || *(const unsigned *)fns > 16) pthread_crash("BUG IN CLIENT OF LIBPTHREAD: bad workgroup functions\n");
  workgroup_functions = fns;
  return 0;
}

static uint32_t wq_priority(int flags) {
  if (flags & WQ_FLAG_THREAD_OUTSIDEQOS) return pp_make(4, 0, 0x04000000u /* FALLBACK */);
  uint32_t pp = 0;
  if (flags & WQ_FLAG_THREAD_KEVENT) pp |= PP_NEEDS_UNBIND;
  if (flags & WQ_FLAG_THREAD_EVENT_MANAGER) return pp | PP_EVENT_MANAGER;
  if (flags & WQ_FLAG_THREAD_OVERCOMMIT) pp |= PP_OVERCOMMIT;
  /* a thread for the cooperative pool (Swift concurrency): libdispatch
   * drains the cooperative root queue only when the priority says so */
  if (flags & WQ_FLAG_THREAD_COOPERATIVE) pp |= PP_COOPERATIVE;
  if (flags & WQ_FLAG_THREAD_PRIO_QOS) return pp_make(flags & WQ_FLAG_THREAD_PRIO_MASK, 0, pp);
  if (flags & WQ_FLAG_THREAD_PRIO_SCHED) return pp | PP_SCHED_PRI | (uint32_t)(flags & WQ_FLAG_THREAD_PRIO_MASK);
  return pp_make(4, 0, pp);
}

void list_add_wq(pthread_t t);
NORETURN void wq_thread_exit(pthread_t self);

/* Entered (through start_wqthread) for every workqueue thread request: a
 * new thread whose pthread the kernel placed at the top of its stack, or a
 * parked one being reused (WQ_FLAG_THREAD_REUSE). Returning to the kernel
 * parks the thread until the next request. */
EXPORT NORETURN void _pthread_wqthread(pthread_t self, mach_port_t kport, void *stackaddr, void *keventlist,
                                       int flags, int nkevents) {
  if (!(flags & WQ_FLAG_THREAD_REUSE)) {
    self->sig = PTHREAD_SIG;
    self->flags = F_WQ | F_DETACHED;
    self->kport = kport;
    self->stack_bottom = (uintptr_t)stackaddr;
    self->stack_top = (uintptr_t)self;
    self->guardsize = PAGE16K;
    thread_tsd_init(self);
    self->thread_id = __thread_selfid();
    list_add_wq(self);
  }
  /* WORKQ_EXIT_THREAD_NKEVENT: the kernel retires this idle thread */
  if (nkevents == -1) wq_thread_exit(self);
  uint32_t pp = wq_priority(flags);
  tsd_set(TSD_QOS, (void *)(uintptr_t)pp);
  void *events = keventlist;
  int n = nkevents;
  if (flags & WQ_FLAG_THREAD_WORKLOOP) {
    uint64_t *id = (uint64_t *)((char *)self - WQ_KEVENT_LIST_LEN * KEVENT_QOS_SIZE - sizeof(uint64_t));
    workloop_cb(id, &events, &n);
    __workq_kernreturn(WQOPS_THREAD_WORKLOOP_RETURN, events, n, 0);
  } else if (flags & WQ_FLAG_THREAD_KEVENT) {
    kevent_cb(&events, &n);
    __workq_kernreturn(WQOPS_THREAD_KEVENT_RETURN, events, n, 0);
  } else {
    wq_cb(pp);
    __workq_kernreturn(WQOPS_THREAD_RETURN, NULL, 0, 0);
  }
  /* the kernel returns when it retires this thread: it exits */
  wq_thread_exit(self);
}
