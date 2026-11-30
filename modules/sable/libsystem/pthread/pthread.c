/* libsystem_pthread: threads, keys, attributes, QoS and the workqueue.
 *
 * The kernel half (bsdthread_*, workq_kernreturn, ulock) is Sable's; this
 * is the user half with the layouts the rest of the runtime depends on:
 * the TSD array 0xe0 bytes into each pthread (TPIDRRO_EL0 points at it and
 * libraries read slots directly), the cleanup-handler list at offset 8
 * (pthread_cleanup_push expands to code that uses it), and the
 * workqueue's entry registers and kevent list. */
#include "sable_libsystem.h"
#include "pthread_internal.h"

_Static_assert(__builtin_offsetof(struct pthread_s, tsd) == PTHREAD_TSD_OFFSET, "TSD offset");
_Static_assert(__builtin_offsetof(struct pthread_s, cleanup_stack) == 8, "cleanup stack offset");

struct pthread_globals G;

/* A client bug ends the process as Apple's libraries end it: terminated
 * with a libsystem reason (SIGKILL), the message on stderr; a trap if the
 * kernel refuses. */
static NORETURN void crash(const char *msg) {
  sys3(SYS_write, 2, msg, sable_strlen(msg));
  long pid = sys0(20 /* getpid */).v;
  sys6(520 /* terminate_with_payload */, pid, 18 /* OS_REASON_LIBSYSTEM */, 1, 0, 0, (long)msg);
  __builtin_trap();
}
HIDDEN NORETURN void pthread_crash(const char *msg) { crash(msg); }

/* ---- list of threads ---- */

void os_unfair_lock_lock(void *);
void os_unfair_lock_unlock(void *);
HIDDEN void list_lock(void) { os_unfair_lock_lock(&G.lock); }
HIDDEN void list_unlock(void) { os_unfair_lock_unlock(&G.lock); }

static void list_add(pthread_t t) {
  list_lock();
  t->next = G.threads;
  G.threads = t;
  G.count++;
  list_unlock();
}
HIDDEN void list_add_wq(pthread_t t) { list_add(t); }
static void list_remove_locked(pthread_t t) {
  for (pthread_t *p = &G.threads; *p; p = &(*p)->next)
    if (*p == t) {
      *p = t->next;
      G.count--;
      return;
    }
}
HIDDEN bool pthread_valid(pthread_t t) {
  if (!t) return false;
  bool found = false;
  list_lock();
  for (pthread_t p = G.threads; p; p = p->next)
    if (p == t) {
      found = true;
      break;
    }
  list_unlock();
  return found && t->sig == PTHREAD_SIG;
}

/* set once a second thread exists (libc reads it) */
EXPORT int __is_threaded;

/* ---- introspection hooks ---- */

typedef void (*introspection_hook_t)(unsigned event, pthread_t thread, void *addr, size_t size);
static introspection_hook_t hook;
enum { HOOK_CREATE = 1, HOOK_START = 2, HOOK_TERMINATE = 3, HOOK_DESTROY = 4 };
EXPORT introspection_hook_t pthread_introspection_hook_install(introspection_hook_t h) {
  introspection_hook_t old = hook;
  hook = h;
  return old;
}
/* the thread a hook is running for: the only one whose TSD
 * pthread_introspection_get/setspecific_np may touch */
HIDDEN pthread_t introspection_thread;
static void notify(unsigned event, pthread_t t) {
  introspection_hook_t h = hook;
  if (!h) return;
  pthread_t saved = introspection_thread;
  introspection_thread = t;
  if (event == HOOK_CREATE || event == HOOK_DESTROY)
    h(event, t, t, sizeof(struct pthread_s));
  else
    h(event, t, (void *)t->stack_bottom, t->stack_top - t->stack_bottom);
  introspection_thread = saved;
}

/* ---- QoS encoding (pthread_priority_t) ---- */

HIDDEN int qos_from_class(unsigned cls) {
  switch (cls) {
  case 0x21: return 6;
  case 0x19: return 5;
  case 0x15: return 4;
  case 0x11: return 3;
  case 0x09: return 2;
  case 0x05: return 1;
  default: return 0;
  }
}
HIDDEN unsigned class_from_qos(int qos) {
  static const unsigned c[] = {0, 0x05, 0x09, 0x11, 0x15, 0x19, 0x21};
  return (qos >= 0 && qos <= 6) ? c[qos] : 0;
}
HIDDEN uint32_t pp_make(int qos, int relpri, uint32_t flags) {
  uint32_t pp = flags & PP_FLAGS_MASK;
  if (qos > 0 && qos <= 6) pp |= (1u << (qos - 1 + PP_QOS_SHIFT)) | ((uint8_t)(relpri - 1));
  return pp;
}
HIDDEN int pp_qos(uint32_t pp) {
  uint32_t bits = (pp & PP_QOS_MASK) >> PP_QOS_SHIFT;
  return bits ? __builtin_ctz(bits) + 1 : 0;
}
HIDDEN int pp_relpri(uint32_t pp) { return pp_qos(pp) ? (int8_t)(pp & PP_PRIORITY_MASK) + 1 : 0; }

EXPORT uint32_t _pthread_qos_class_encode(unsigned cls, int relpri, unsigned long flags) {
  int q = qos_from_class(cls);
  if (!q) return (uint32_t)flags & PP_FLAGS_MASK;
  return pp_make(q, relpri, (uint32_t)flags);
}
/* a scheduler-priority value carries no QoS */
EXPORT unsigned _pthread_qos_class_decode(unsigned long pp, int *relpri, unsigned long *flags) {
  bool sched = (pp & PP_SCHED_PRI) != 0;
  if (relpri) *relpri = sched ? 0 : pp_relpri((uint32_t)pp);
  if (flags) *flags = pp & PP_FLAGS_MASK;
  return sched ? 0 : class_from_qos(pp_qos((uint32_t)pp));
}
/* WORKQ_HIGH, DEFAULT, LOW, BG_PRIOQUEUE (0..3); anything else is a client bug */
EXPORT uint32_t _pthread_qos_class_encode_workqueue(int queue_priority, unsigned long flags) {
  static const int q[4] = {6, 4, 3, 2};
  if (queue_priority < 0 || queue_priority > 3) pthread_crash("BUG IN LIBPTHREAD: invalid workqueue priority\n");
  return pp_make(q[queue_priority], 0, (uint32_t)flags);
}
EXPORT uint32_t _pthread_sched_pri_encode(int pri, unsigned long flags) {
  return ((uint32_t)flags & PP_FLAGS_MASK) | PP_SCHED_PRI | (uint32_t)pri;
}
EXPORT int _pthread_sched_pri_decode(uint32_t pp, unsigned long *flags) {
  if (flags) *flags = pp & PP_FLAGS_MASK & ~PP_SCHED_PRI;
  return (pp & PP_SCHED_PRI) ? (int)(pp & 0xffff) : 0;
}

static uint32_t self_pp(void) { return (uint32_t)(uintptr_t)tsd_get(TSD_QOS); }

/* QoS a new thread gets when its attributes do not name one: the
 * creator's, with user-interactive lowered to user-initiated. */
static uint32_t inherited_pp(void) {
  uint32_t pp = self_pp();
  int q = pp_qos(pp);
  if (!q) return pp_make(4, 0, 0);
  if (q == 6) q = 5;
  return pp_make(q, pp_relpri(pp), 0);
}

/* ---- initialization (libSystem's initializer calls this third) ---- */

struct registration_data {
  uint64_t version;
  uint64_t dispatch_queue_offset;
  uint64_t main_qos;
  uint32_t tsd_offset;
  uint32_t return_to_kernel_offset;
  uint32_t mach_thread_self_offset;
  uint64_t stack_addr_hint;
  uint32_t mutex_default_policy;
  uint32_t joinable_offset_bits;
} __attribute__((packed));

void thread_start(void);
void start_wqthread(void);
uint64_t __thread_selfid(void);
int __bsdthread_register(void *, void *, int, void *, int, uint64_t);

static uint64_t parse_hex(const char *s, const char **end) {
  uint64_t v = 0;
  if (s[0] == '0' && (s[1] == 'x' || s[1] == 'X')) s += 2;
  for (;; s++) {
    char c = *s;
    unsigned d;
    if (c >= '0' && c <= '9') d = (unsigned)(c - '0');
    else if (c >= 'a' && c <= 'f') d = (unsigned)(c - 'a' + 10);
    else if (c >= 'A' && c <= 'F') d = (unsigned)(c - 'A' + 10);
    else break;
    v = v * 16 + d;
  }
  if (end) *end = s;
  return v;
}
static const char *apple_value(const char *apple[], const char *key) {
  size_t n = sable_strlen(key);
  for (const char **a = apple; a && *a; a++) {
    const char *s = *a;
    size_t i = 0;
    while (i < n && s[i] == key[i]) i++;
    if (i == n && s[n] == '=') return s + n + 1;
  }
  return NULL;
}

HIDDEN void thread_tsd_init(pthread_t t) {
  t->tsd[TSD_SELF] = t;
  t->tsd[TSD_ERRNO] = &t->err_no;
  t->tsd[TSD_PTR_MUNGE] = (void *)G.ptr_munge;
}

void __sable_set_cancel_hook(void (*hook)(int));
void __pthread_exit_if_canceled(int error);
EXPORT int __pthread_init(const void *funcs, const char *envp[], const char *apple[], const void *vars) {
  (void)funcs; (void)envp; (void)vars;
  __sable_set_cancel_hook(__pthread_exit_if_canceled);
  pthread_t self = (pthread_t)((char *)sable_tsd() - PTHREAD_TSD_OFFSET);
  G.main = self;
  const char *v = apple_value(apple, "ptr_munge");
  if (v) G.ptr_munge = parse_hex(v, NULL);
  self->sig = PTHREAD_SIG;
  self->flags = F_MAIN;
  /* the kernel names the main thread's port in the apple strings */
  v = apple_value(apple, "th_port");
  self->kport = v ? (mach_port_t)parse_hex(v, NULL) : 0;
  if (!self->kport) self->kport = (mach_port_t)trap(TRAP_thread_self, 0);
  self->tsd[TSD_MACH_THREAD_SELF] = (void *)(uintptr_t)self->kport;
  thread_tsd_init(self);
  self->guardsize = PAGE16K;
  v = apple_value(apple, "main_stack");
  if (v) {
    const char *e;
    uint64_t top = parse_hex(v, &e);
    uint64_t size = *e == ',' ? parse_hex(e + 1, NULL) : 0;
    self->stack_top = top;
    self->stack_bottom = top - size;
  } else {
    uintptr_t sp;
    __asm__ volatile("mov %0, sp" : "=r"(sp));
    self->stack_top = (sp + PAGE16K) & ~(PAGE16K - 1);
    self->stack_bottom = self->stack_top - 8 * 1024 * 1024;
  }
  self->thread_id = __thread_selfid();

  struct registration_data d;
  sable_bzero(&d, sizeof(d));
  d.version = sizeof(d);
  d.dispatch_queue_offset = 20 * sizeof(void *); /* the libdispatch queue key */
  d.tsd_offset = PTHREAD_TSD_OFFSET;
  d.return_to_kernel_offset = TSD_RETURN_TO_KERNEL * sizeof(void *);
  d.mach_thread_self_offset = TSD_MACH_THREAD_SELF * sizeof(void *);
  int features = __bsdthread_register((void *)thread_start, (void *)start_wqthread, (int)sizeof(struct pthread_s),
                                      &d, (int)sizeof(d), d.dispatch_queue_offset);
  if (features > 0) G.features = (uint32_t)features;
  uint32_t main_pp = (uint32_t)d.main_qos;
  if (pp_qos(main_pp)) G.main_pp = main_pp;
  else G.main_pp = pp_make(4, 0, 0);
  self->tsd[TSD_QOS] = (void *)(uintptr_t)G.main_pp;
  G.mutex_policy = d.mutex_default_policy;

  list_add(self);
  G.is_threaded = false;
  return 0;
}
EXPORT void __pthread_late_init(const char *envp[], const char *apple[], const void *vars) {
  (void)envp; (void)apple; (void)vars;
}

/* ---- creation ---- */

kern_return_t mach_vm_map(mach_port_t, mach_vm_address_t *, mach_vm_size_t, mach_vm_offset_t, int, mach_port_t,
                          uint64_t, boolean_t, vm_prot_t, vm_prot_t, vm_inherit_t);
kern_return_t mach_vm_protect(mach_port_t, mach_vm_address_t, mach_vm_size_t, boolean_t, vm_prot_t);
kern_return_t mach_vm_deallocate(mach_port_t, mach_vm_address_t, mach_vm_size_t);
kern_return_t semaphore_create(mach_port_t, mach_port_t *, int, int);
kern_return_t semaphore_destroy(mach_port_t, mach_port_t);
kern_return_t semaphore_wait(mach_port_t);
void *__bsdthread_create(void *, void *, void *, void *, uint32_t);
int __bsdthread_terminate(void *, size_t, mach_port_t, mach_port_t);
extern mach_port_t mach_task_self_;

#define PTHREAD_START_CUSTOM 0x01000000
#define PTHREAD_START_SETSCHED 0x02000000
#define PTHREAD_START_DETACHED 0x04000000
#define PTHREAD_START_QOSCLASS 0x08000000
#define VM_MEMORY_STACK 30

static size_t pthread_struct_size(void) { return (sizeof(struct pthread_s) + PAGE16K - 1) & ~(PAGE16K - 1); }

HIDDEN struct pthread_attr_impl default_attr = {
  .sig = PTHREAD_ATTR_SIG, .detached = 0, .inherit = 1 /* PTHREAD_INHERIT_SCHED */,
  .policy = 1 /* SCHED_OTHER */, .priority = 31, .stacksize = DEFAULT_STACK_SIZE, .guardsize = PAGE16K,
};

EXPORT int pthread_create(pthread_t *out, const pthread_attr_t *attr_, void *(*fun)(void *), void *arg) {
  const struct pthread_attr_impl *attr = attr_ ? (const struct pthread_attr_impl *)attr_ : &default_attr;
  if (attr->sig != PTHREAD_ATTR_SIG) return EINVAL;
  size_t psize = pthread_struct_size();
  size_t guard = attr->stackaddr ? 0 : ((attr->guardsize + PAGE16K - 1) & ~(PAGE16K - 1));
  size_t stack = attr->stackaddr ? 0 : attr->stacksize + PTHREAD_T_OFFSET;
  mach_vm_address_t base = 0;
  size_t total = guard + stack + psize;
  kern_return_t kr = mach_vm_map(mach_task_self_, &base, total, PAGE16K - 1, 1 | (VM_MEMORY_STACK << 24), 0, 0, 0,
                                 3, 7, 1);
  if (kr) return EAGAIN;
  if (guard) mach_vm_protect(mach_task_self_, base, guard, 0, 0);
  pthread_t t = (pthread_t)(uintptr_t)(base + guard + stack);
  t->sig = PTHREAD_SIG;
  t->fun = fun;
  t->arg = arg;
  t->freeaddr = base;
  t->freesize = total;
  t->guardsize = guard;
  if (attr->stackaddr) {
    t->stack_top = (uintptr_t)attr->stackaddr;
    t->stack_bottom = t->stack_top - attr->stacksize;
  } else {
    t->stack_top = (uintptr_t)t;
    t->stack_bottom = (uintptr_t)(base + guard);
  }
  t->policy = attr->policy;
  t->priority = attr->priority;
  if (attr->detached == 1) t->flags |= F_DETACHED;
  thread_tsd_init(t);
  t->tsd[TSD_QOS] = (void *)(uintptr_t)(attr->qos ? attr->qos : inherited_pp());
  if (!(t->flags & F_DETACHED)) {
    mach_port_t sem = 0;
    if (semaphore_create(mach_task_self_, &sem, 0, 0)) {
      mach_vm_deallocate(mach_task_self_, base, total);
      return EAGAIN;
    }
    t->joinsem = sem;
  }
  G.is_threaded = true;
  __is_threaded = 1;
  list_add(t);
  notify(HOOK_CREATE, t);
  uint32_t flags = PTHREAD_START_CUSTOM;
  if (t->flags & F_DETACHED) flags |= PTHREAD_START_DETACHED;
  if (attr->qos) flags |= PTHREAD_START_QOSCLASS | (attr->qos & 0x00ffffff);
  *out = t;
  if (__bsdthread_create((void *)fun, arg, (void *)(t->stack_top & ~15ul), t, flags) == (void *)-1) {
    int e = errno;
    list_lock();
    list_remove_locked(t);
    list_unlock();
    notify(HOOK_DESTROY, t);
    if (t->joinsem) semaphore_destroy(mach_task_self_, t->joinsem);
    mach_vm_deallocate(mach_task_self_, base, total);
    return e == ENOMEM ? EAGAIN : e;
  }
  return 0;
}

EXPORT int pthread_create_suspended_np(pthread_t *out, const pthread_attr_t *attr, void *(*fun)(void *), void *arg) {
  (void)out; (void)attr; (void)fun; (void)arg;
  __sable_unimplemented("pthread_create_suspended_np");
  return ENOTSUP;
}

NORETURN void pthread_exit(void *value);

EXPORT NORETURN void _pthread_start(pthread_t self, mach_port_t kport, void *(*fun)(void *), void *arg,
                                    size_t stacksize, unsigned flags) {
  (void)fun; (void)arg; (void)stacksize; (void)flags;
  self->kport = kport;
  self->thread_id = __thread_selfid();
  notify(HOOK_START, self);
  pthread_exit(self->fun(self->arg));
}

/* ---- exit, join, detach ---- */

void tsd_run_destructors(pthread_t self);

static void reap(pthread_t t) {
  /* the semaphore is signalled once the thread is off its stack */
  if (t->joinsem) {
    semaphore_wait(t->joinsem);
    semaphore_destroy(mach_task_self_, t->joinsem);
  }
  list_lock();
  list_remove_locked(t);
  list_unlock();
  notify(HOOK_DESTROY, t);
  mach_vm_address_t a = t->freeaddr;
  size_t n = t->freesize;
  t->sig = 0;
  if (n) mach_vm_deallocate(mach_task_self_, a, n);
}

struct cleanup_rec { void (*routine)(void *); void *arg; struct cleanup_rec *next; };

EXPORT NORETURN void pthread_exit(void *value) {
  pthread_t self = (pthread_t)tsd_get(TSD_SELF);
  if (self->flags & F_WQ) crash("BUG IN CLIENT OF LIBPTHREAD: pthread_exit() called from a thread not created by pthread_create()\n");
  self->flags |= F_EXITING;
  for (struct cleanup_rec *r = self->cleanup_stack; r; r = self->cleanup_stack) {
    self->cleanup_stack = r->next;
    r->routine(r->arg);
  }
  tsd_run_destructors(self);
  self->exit_value = value;
  notify(HOOK_TERMINATE, self);
  mach_port_t kport = self->kport;
  if (self->flags & F_MAIN) {
    /* the process lives on while other threads run */
    __bsdthread_terminate(NULL, 0, kport, 0);
    __builtin_trap();
  }
  list_lock();
  if (self->flags & F_DETACHED) {
    list_remove_locked(self);
    list_unlock();
    notify(HOOK_DESTROY, self);
    void *a = (void *)(uintptr_t)self->freeaddr;
    size_t n = self->freesize;
    self->sig = 0;
    __bsdthread_terminate(a, n, kport, 0);
    __builtin_trap();
  }
  mach_port_t sem = self->joinsem;
  __atomic_store_n(&self->state, 1, __ATOMIC_RELEASE);
  list_unlock();
  ulock_wake(UL_COMPARE_AND_WAIT | ULF_WAKE_ALL, (void *)&self->state, 0);
  __bsdthread_terminate(NULL, 0, kport, sem);
  __builtin_trap();
}

/* A workqueue thread the kernel retired: destructors, then terminate,
 * giving back the stack the kernel allocated (its guard page below
 * stack_bottom up to the end of this pthread). */
HIDDEN NORETURN void wq_thread_exit(pthread_t self) {
  self->flags |= F_EXITING;
  tsd_run_destructors(self);
  notify(HOOK_TERMINATE, self);
  list_lock();
  list_remove_locked(self);
  list_unlock();
  notify(HOOK_DESTROY, self);
  uintptr_t base = self->stack_bottom - self->guardsize;
  uintptr_t end = ((uintptr_t)self + sizeof(struct pthread_s) + PAGE16K - 1) & ~(PAGE16K - 1);
  mach_port_t kport = self->kport;
  self->sig = 0;
  __bsdthread_terminate((void *)base, end - base, kport, 0);
  __builtin_trap();
}

EXPORT int pthread_join(pthread_t t, void **value) {
  pthread_t self = (pthread_t)tsd_get(TSD_SELF);
  if (!pthread_valid(t)) return ESRCH;
  if (t == self) return EDEADLK;
  if (t->flags & (F_DETACHED | F_WQ | F_MAIN)) return EINVAL;
  list_lock();
  if (t->flags & F_JOINING) {
    list_unlock();
    return EINVAL;
  }
  t->flags |= F_JOINING;
  list_unlock();
  while (__atomic_load_n(&t->state, __ATOMIC_ACQUIRE) == 0)
    ulock_wait(UL_COMPARE_AND_WAIT, (void *)&t->state, 0, 0);
  if (value) *value = t->exit_value;
  reap(t);
  return 0;
}

EXPORT int pthread_detach(pthread_t t) {
  if (!pthread_valid(t)) return ESRCH;
  list_lock();
  if (t->flags & (F_DETACHED | F_JOINING)) {
    list_unlock();
    return EINVAL;
  }
  if (__atomic_load_n(&t->state, __ATOMIC_ACQUIRE) == 0) {
    t->flags |= F_DETACHED;
    list_unlock();
    return 0;
  }
  t->flags |= F_JOINING;
  list_unlock();
  reap(t);
  return 0;
}

/* ---- identity and queries ---- */

EXPORT pthread_t pthread_self(void) { return (pthread_t)tsd_get(TSD_SELF); }
EXPORT int pthread_equal(pthread_t a, pthread_t b) { return a == b; }
EXPORT int pthread_main_np(void) {
  pthread_t self = pthread_self();
  return self && (self->flags & F_MAIN) ? 1 : 0;
}
EXPORT pthread_t pthread_main_thread_np(void) { return G.main; }
/* the kernel writes a new thread's port into its TSD at creation, before
 * the thread itself records it */
EXPORT mach_port_t pthread_mach_thread_np(pthread_t t) {
  if (t == pthread_self()) return (mach_port_t)(uintptr_t)tsd_get(TSD_MACH_THREAD_SELF);
  if (!pthread_valid(t)) return MACH_PORT_NULL;
  mach_port_t p = t->kport;
  return p ? p : (mach_port_t)(uintptr_t)t->tsd[TSD_MACH_THREAD_SELF];
}
EXPORT pthread_t pthread_from_mach_thread_np(mach_port_t port) {
  pthread_t found = NULL;
  list_lock();
  for (pthread_t p = G.threads; p; p = p->next)
    if (p->kport == port) {
      found = p;
      break;
    }
  list_unlock();
  return found;
}
EXPORT int pthread_is_threaded_np(void) { return G.is_threaded; }
EXPORT int pthread_threadid_np(pthread_t t, uint64_t *id) {
  if (!id) return EINVAL;
  pthread_t self = pthread_self();
  if (!t || t == self) {
    *id = self->thread_id;
    return 0;
  }
  if (!pthread_valid(t)) return ESRCH;
  /* a new thread records its id when it starts */
  for (unsigned i = 0; !__atomic_load_n(&t->thread_id, __ATOMIC_ACQUIRE) && i < 100000; i++)
    trap(TRAP_swtch_pri, 0);
  *id = t->thread_id;
  return 0;
}
/* a thread that is not one: ESRCH in place of an address (and, for the
 * size of a non-NULL one, the default stack size), as Apple's answers */
EXPORT void *pthread_get_stackaddr_np(pthread_t t) {
  if (t != pthread_self() && !pthread_valid(t)) return (void *)(uintptr_t)ESRCH;
  return (void *)t->stack_top;
}
EXPORT size_t pthread_get_stacksize_np(pthread_t t) {
  if (!t) return ESRCH;
  if (t != pthread_self() && !pthread_valid(t)) return 0x80000;
  return t->stack_top - t->stack_bottom;
}
EXPORT int pthread_get_stack_np(pthread_t t, void **addr, size_t *size) {
  *addr = (void *)t->stack_top;
  *size = t->stack_top - t->stack_bottom;
  return 0;
}
EXPORT size_t pthread_get_guardsize_np(pthread_t t) { return t->guardsize; }
EXPORT int pthread_current_stack_contains_np(const void *addr, size_t len) {
  pthread_t self = pthread_self();
  uintptr_t a = (uintptr_t)addr;
  if (a + len < a) return -EINVAL;
  return a >= self->stack_bottom && a + len <= self->stack_top;
}
EXPORT bool pthread_self_is_exiting_np(void) { return (pthread_self()->flags & F_EXITING) != 0; }
EXPORT uintptr_t pthread_stack_frame_decode_np(uintptr_t frame, uintptr_t *ret) {
  const uintptr_t *f = (const uintptr_t *)frame;
  if (ret) *ret = f[1];
  return f[0];
}
EXPORT int pthread_cpu_number_np(size_t *cpu) {
  if (!cpu) {
    errno = EINVAL;
    return EINVAL;
  }
  uintptr_t v;
  __asm__ volatile("mrs %0, tpidr_el0" : "=r"(v)); /* Sable gives every CPU number as 0 */
  *cpu = v & 0xfff;
  return 0;
}

#define MAXTHREADNAMESIZE 64
EXPORT int pthread_setname_np(const char *name) {
  pthread_t self = pthread_self();
  size_t n = name ? sable_strlen(name) : 0;
  /* like Apple's: the kernel decides, and its result is returned as is */
  struct sys_ret r = sys6(SYS_proc_info, 5 /* SETCONTROL */, sys0(20).v /* getpid */, 2 /* SELFSET_THREADNAME */, 0,
                          (long)(name ? name : ""), (long)n);
  if (r.err) {
    errno = r.err;
    return -1;
  }
  if (n >= MAXTHREADNAMESIZE) n = MAXTHREADNAMESIZE - 1;
  sable_copy(self->name, name ? name : "", n);
  self->name[n] = 0;
  return 0;
}
EXPORT int pthread_getname_np(pthread_t t, char *buf, size_t len) {
  if (t != pthread_self() && !pthread_valid(t)) return ESRCH;
  if (!len) return 0;
  size_t n = sable_strlen(t->name);
  if (n >= len) n = len - 1;
  sable_copy(buf, t->name, n);
  buf[n] = 0;
  return 0;
}

EXPORT int pthread_kill(pthread_t t, int sig) {
  if (t != pthread_self() && !pthread_valid(t)) return ESRCH;
  if (sig < 0 || sig > 31) return EINVAL;
  mach_port_t port = pthread_mach_thread_np(t);
  struct sys_ret r = sys2(SYS_pthread_kill, port, sig);
  return r.err;
}
EXPORT int __pthread_kill_np(mach_port_t port, int sig) { return sys2(SYS_pthread_kill, port, sig).err; }
EXPORT int pthread_sigmask(int how, const uint32_t *set, uint32_t *oset) {
  int e = sys3(SYS_pthread_sigmask, how, set, oset).err;
  if (e) errno = e;
  return e;
}
EXPORT int pthread_fchdir_np(int fd) {
  struct sys_ret r = sys1(SYS_pthread_fchdir, fd);
  if (r.err) {
    errno = r.err;
    return -1;
  }
  return 0;
}
EXPORT int pthread_chdir_np(const char *path) {
  struct sys_ret r = sys1(348, path);
  if (r.err) {
    errno = r.err;
    return -1;
  }
  return 0;
}

EXPORT int sched_yield(void) {
  trap(TRAP_swtch_pri, 0);
  return 0;
}
EXPORT void pthread_yield_np(void) { trap(TRAP_swtch_pri, 0); }
EXPORT int sched_get_priority_min(int policy) { (void)policy; return 15; }
EXPORT int sched_get_priority_max(int policy) { (void)policy; return 47; }

/* ---- cancellation ---- */


/* PTHREAD_CANCEL_ENABLE 1, DISABLE 0; DEFERRED 2, ASYNCHRONOUS 0. The
 * kernel keeps its own copy of the state (__pthread_canceled 1 enable,
 * 2 disable), so interruptible waits honour it. */
EXPORT int pthread_setcancelstate(int state, int *old) {
  pthread_t self = pthread_self();
  if (state != 1 && state != 0) return EINVAL;
  if (old) *old = (self->cancel & CANCEL_DISABLE) ? 0 : 1;
  if (state == 0) self->cancel |= CANCEL_DISABLE;
  else self->cancel &= ~CANCEL_DISABLE;
  sys1(SYS_pthread_canceled, state == 1 ? 1 : 2);
  return 0;
}
EXPORT int pthread_setcanceltype(int type, int *old) {
  pthread_t self = pthread_self();
  if (type != 2 && type != 0) return EINVAL;
  if (old) *old = (self->cancel & CANCEL_ASYNC) ? 0 : 2;
  if (type == 0) self->cancel |= CANCEL_ASYNC;
  else self->cancel &= ~CANCEL_ASYNC;
  return 0;
}
#define PTHREAD_CANCELED ((void *)1)
EXPORT void pthread_testcancel(void) {
  pthread_t self = pthread_self();
  if ((self->cancel & (CANCELED | CANCEL_DISABLE)) == CANCELED) pthread_exit(PTHREAD_CANCELED);
}
EXPORT int pthread_cancel(pthread_t t) {
  if (!pthread_valid(t)) return ESRCH;
  __atomic_fetch_or(&t->cancel, CANCELED, __ATOMIC_SEQ_CST);
  sys1(SYS_pthread_markcancel, t->kport);
  return 0;
}
EXPORT void __pthread_exit_if_canceled(int error) {
  if (error == EINTR && pthread_self()) pthread_testcancel();
}
EXPORT void _pthread_exit_if_canceled(int error) { __pthread_exit_if_canceled(error); }

/* ---- fork ---- */

#define ATFORK_MAX 170
static struct { void (*prepare)(void), (*parent)(void), (*child)(void); } atfork[ATFORK_MAX];
static int atfork_count;

EXPORT int pthread_atfork(void (*prepare)(void), void (*parent)(void), void (*child)(void)) {
  list_lock();
  if (atfork_count == ATFORK_MAX) {
    list_unlock();
    return ENOMEM;
  }
  atfork[atfork_count].prepare = prepare;
  atfork[atfork_count].parent = parent;
  atfork[atfork_count].child = child;
  atfork_count++;
  list_unlock();
  return 0;
}
EXPORT void _pthread_atfork_prepare_handlers(void) {
  for (int i = atfork_count - 1; i >= 0; i--)
    if (atfork[i].prepare) atfork[i].prepare();
}
EXPORT void _pthread_atfork_parent_handlers(void) {
  for (int i = 0; i < atfork_count; i++)
    if (atfork[i].parent) atfork[i].parent();
}
EXPORT void _pthread_atfork_child_handlers(void) {
  for (int i = 0; i < atfork_count; i++)
    if (atfork[i].child) atfork[i].child();
}
EXPORT void _pthread_atfork_prepare(void) { list_lock(); }
EXPORT void _pthread_atfork_parent(void) { list_unlock(); }
EXPORT void _pthread_atfork_child(void) {
  /* the child has one thread, this one, with a new port */
  G.lock = 0;
  pthread_t self = pthread_self();
  self->kport = (mach_port_t)trap(TRAP_thread_self, 0);
  self->tsd[TSD_MACH_THREAD_SELF] = (void *)(uintptr_t)self->kport;
  self->tsd[TSD_MIG_REPLY] = 0;
  self->tsd[TSD_MACH_SPECIAL_REPLY] = 0;
  self->flags |= F_MAIN;
  self->next = NULL;
  G.threads = self;
  G.count = 1;
  G.main = self;
  G.is_threaded = false;
}
EXPORT void _pthread_clear_qos_tsd(mach_port_t port) {
  pthread_t t = port ? pthread_from_mach_thread_np(port) : pthread_self();
  if (t) t->tsd[TSD_QOS] = 0;
}

EXPORT int __unix_conforming = 1;
