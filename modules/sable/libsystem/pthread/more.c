/* libsystem_pthread: the rest of the exported interface (older names, the
 * fork hooks, introspection TSD access, JIT write protection, legacy
 * workqueue calls), with the behaviour the conformance tests observe in the
 * Simulator's library. */
#include "pthread_internal.h"

extern pthread_t introspection_thread;
extern int __is_threaded;
unsigned class_from_qos(int qos);
int __bsdthread_ctl(uintptr_t cmd, uintptr_t a1, uintptr_t a2, uintptr_t a3);
int _pthread_qos_override_start_direct(mach_port_t port, uint32_t pp, void *resource);
int _pthread_qos_override_end_direct(mach_port_t port, void *resource);
uint32_t _pthread_qos_class_encode(unsigned cls, int relpri, unsigned long flags);
unsigned _pthread_qos_class_decode(unsigned long pp, int *relpri, unsigned long *flags);
int pthread_create(pthread_t *out, const pthread_attr_t *attr, void *(*fun)(void *), void *arg);
int pthread_join(pthread_t t, void **value);
void _pthread_atfork_prepare(void);
void _pthread_atfork_parent(void);
void _pthread_atfork_child(void);
int __sable_spawnattr_field(void **attr, int field, void *v, size_t n, bool get);
int _thread_set_tsd_base(void *);
kern_return_t swtch_pri(int);
kern_return_t thread_switch(mach_port_t, int, mach_msg_timeout_t);
HIDDEN NORETURN void pthread_crash(const char *msg);

/* ---- data ---- */

/* the TSD keys the shared cache's libraries own: first and last, adjacent */
__asm__(".section __TEXT,__const\n"
        ".globl __pthread_tsd_shared_cache_first\n.globl __pthread_tsd_shared_cache_last\n"
        ".p2align 2\n__pthread_tsd_shared_cache_first:\n.long 125\n__pthread_tsd_shared_cache_last:\n.long 209\n"
        ".text\n");

/* where clients find the TSD in a pthread (version 1) */
struct pthread_layout_offsets_s { uint16_t version, tsd_base_offset, tsd_base_address_offset, tsd_entry_size; };
EXPORT const struct pthread_layout_offsets_s pthread_layout_offsets = {1, 0xe0, 0, 8};

/* ---- older names ---- */

EXPORT pthread_t _pthread_self(void) { return (pthread_t)tsd_get(TSD_SELF); }
EXPORT void _pthread_set_self(pthread_t p) {
  if (!p) pthread_crash("_pthread_set_self: no thread");
  _thread_set_tsd_base(&p->tsd[0]);
}
EXPORT int _pthread_is_threaded(void) { return __is_threaded; }
EXPORT int _pthread_override_qos_class_start_direct(mach_port_t port, uint32_t pp, void *resource) {
  return _pthread_qos_override_start_direct(port, pp, resource);
}
EXPORT int _pthread_override_qos_class_end_direct(mach_port_t port) {
  return _pthread_qos_override_end_direct(port, NULL);
}
#define BSDTHREAD_CTL_QOS_DISPATCH_ASYNCHRONOUS_OVERRIDE_RESET 0x402
EXPORT int _pthread_workqueue_asynchronous_override_reset_self(void *resource) {
  int r = __bsdthread_ctl(BSDTHREAD_CTL_QOS_DISPATCH_ASYNCHRONOUS_OVERRIDE_RESET, 0, (uintptr_t)resource, 0);
  return r == -1 ? errno : 0;
}
EXPORT int _pthread_workqueue_asynchronous_override_reset_all_self(void) {
  int r = __bsdthread_ctl(BSDTHREAD_CTL_QOS_DISPATCH_ASYNCHRONOUS_OVERRIDE_RESET, 1, 0, 0);
  return r == -1 ? errno : 0;
}
/* qos class and override in one word: the override class sits where a
 * relative priority would (stored minus one in the low byte) */
EXPORT uint32_t _pthread_qos_class_and_override_encode(unsigned cls, unsigned override_cls) {
  return _pthread_qos_class_encode(cls, (int)override_cls, 0);
}
EXPORT unsigned _pthread_qos_class_and_override_decode(uint32_t v, unsigned *override_cls) {
  int rel = 0;
  unsigned c = _pthread_qos_class_decode(v, &rel, NULL);
  if (override_cls) *override_cls = (unsigned)rel;
  return c;
}
EXPORT void _pthread_mutex_enable_legacy_mode(void) {}
EXPORT void cthread_yield(void) { swtch_pri(0); }
EXPORT void _pthread_yield_to_enqueuer_4dispatch(void *ctx, mach_port_t enqueuer, uint32_t tries) {
  (void)ctx; (void)tries;
  thread_switch(enqueuer, 0 /* SWITCH_OPTION_NONE */, 0);
}

/* ---- fork ---- */

EXPORT void _pthread_fork_prepare(void) { _pthread_atfork_prepare(); }
EXPORT void _pthread_fork_parent(void) { _pthread_atfork_parent(); }
EXPORT int _pthread_fork_child(void) {
  errno = EINVAL;
  return -1;
}
EXPORT void _pthread_fork_child_postinit(void) {}

/* ---- creation variants ---- */

EXPORT int pthread_create_from_mach_thread(pthread_t *out, const pthread_attr_t *attr, void *(*fun)(void *),
                                           void *arg) {
  return pthread_create(out, attr, fun, arg);
}
EXPORT int pthread_create_with_workgroup_np(pthread_t *out, void *workgroup, const pthread_attr_t *attr,
                                            void *(*fun)(void *), void *arg) {
  if (!workgroup || !*(void **)workgroup) __builtin_trap();
  return pthread_create(out, attr, fun, arg);
}
EXPORT int pthread_join$NOCANCEL(pthread_t t, void **value) { return pthread_join(t, value); }

/* ---- concurrency level (recorded only, as POSIX allows) ---- */

static int concurrency;
EXPORT int pthread_getconcurrency(void) { return concurrency; }
EXPORT int pthread_setconcurrency(int n) {
  if (n < 0) return EINVAL;
  concurrency = n;
  return 0;
}

/* ---- introspection TSD access (only from a hook, for its thread) ---- */

EXPORT void *pthread_introspection_getspecific_np(pthread_t t, unsigned long key) {
  if (t != introspection_thread || key >= PTHREAD_KEYS_MAX) pthread_crash("introspection_getspecific: not in a hook");
  return t->tsd[key];
}
EXPORT void pthread_introspection_setspecific_np(pthread_t t, unsigned long key, const void *value) {
  if (t != introspection_thread || key >= PTHREAD_KEYS_MAX) pthread_crash("introspection_setspecific: not in a hook");
  t->tsd[key] = (void *)value;
}

/* ---- JIT write protection: MAP_JIT pages are writable and executable
 * under Sable, so there is nothing to switch ---- */

EXPORT int pthread_jit_write_protect_supported_np(void) { return 1; }
EXPORT void pthread_jit_write_protect_np(int enabled) { (void)enabled; }
EXPORT void pthread_jit_write_freeze_callbacks_np(void) {
  pthread_crash("pthread_jit_write_freeze_callbacks_np: no callback allowlist");
}

/* ---- scheduling hints ---- */

EXPORT int pthread_prefer_alternate_amx_self(void) { return 0; }
EXPORT int pthread_prefer_alternate_cluster_self(void) { return 0; }

/* ---- mutex attributes ---- */

struct mutexattr_view { long sig; uint8_t type, protocol, policy, pshared; int prioceiling; };
EXPORT int pthread_mutexattr_getprioceiling(const void *a_, int *ceiling) {
  const struct mutexattr_view *a = (const void *)a_;
  if (a->sig != PTHREAD_MUTEXATTR_SIG) return EINVAL;
  *ceiling = a->prioceiling;
  return 0;
}

/* ---- legacy workqueue calls ---- */

static void *legacy_dispatch;
static int legacy_dispatch_offset;
EXPORT int pthread_workqueue_setdispatch_np(void *fn) {
  legacy_dispatch = fn;
  return 0;
}
EXPORT int pthread_workqueue_setdispatchoffset_np(int offset) {
  legacy_dispatch_offset = offset;
  return 0;
}
EXPORT int pthread_workqueue_addthreads_np(int queue_priority, int options, int numthreads) {
  (void)queue_priority; (void)options; (void)numthreads;
  return EPERM; /* no legacy dispatch function: the workqueue is not set up */
}

/* ---- posix_spawn QoS ---- */

EXPORT int posix_spawnattr_get_qos_class_np(void **attr, unsigned *cls) {
  int qos = 0;
  int r = __sable_spawnattr_field(attr, 45, &qos, sizeof(qos), true);
  if (!r) *cls = class_from_qos(qos);
  return r;
}

/* ---- sigwait ---- */

int __sigwait(const uint32_t *set, int *sig);
EXPORT int sigwait(const uint32_t *set, int *sig) {
  for (;;) {
    if (__sigwait(set, sig) == 0) return 0;
    if (errno != EINTR) return errno;
  }
}
EXPORT int sigwait$NOCANCEL(const uint32_t *set, int *sig) {
  int r = sys2(422 /* __sigwait_nocancel */, set, sig).err;
  if (r) errno = r;
  return r;
}

/* ---- JIT writes through a callback ---- */

EXPORT int pthread_jit_write_with_callback_np(int (*cb)(void *), void *ctx) { return cb(ctx); }
