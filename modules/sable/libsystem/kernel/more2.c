/* libsystem_kernel: libproc's remaining calls, stackshot configurations,
 * work-interval instances, SFI, audit, the MIG server loops and the private
 * MIG routines, as the Simulator's library behaves. */
#include "sable_libsystem.h"

static long ret(struct sys_ret r) {
  if (r.err) {
    errno = r.err;
    return -1;
  }
  return r.v;
}
#define TOUCH(p) ((void)*(volatile const char *)(p))
void *mmap(void *, size_t, int, int, int, off_t);
int munmap(void *, size_t);
pid_t getpid(void);
extern mach_port_t mach_task_self_;
extern const NDR_record_t NDR_record;
kern_return_t __sable_mig_rpc(mach_msg_header_t *m, mach_msg_size_t max, int reply_id, int mq);
mach_msg_return_t mach_msg(mach_msg_header_t *, int, mach_msg_size_t, mach_msg_size_t, mach_port_t,
                           mach_msg_timeout_t, mach_port_t);
void mach_msg_destroy(mach_msg_header_t *);
kern_return_t mach_vm_allocate(mach_port_t, mach_vm_address_t *, mach_vm_size_t, int);
kern_return_t mach_vm_deallocate(mach_port_t, mach_vm_address_t, mach_vm_size_t);
mach_port_t mig_get_special_reply_port(void);
static void *page(void) {
  void *p = mmap(NULL, PAGE16K, 3, 0x1002, -1, 0);
  return p == (void *)-1 ? NULL : p;
}

/* ---- libproc ---- */

#define SYS_proc_info 336
#define SYS_process_policy 323
#define SYS_proc_rlimit_control 446
static int pinfo(int call, int pid, int flavor, uint64_t arg, void *buf, int size) {
  return (int)ret(sys6(SYS_proc_info, call, pid, flavor, (long)arg, (long)buf, size));
}
/* calls that answer an error number (and leave it in errno) */
static int err_of(long r) { return r < 0 ? errno : 0; }
EXPORT int proc_listchildpids(pid_t ppid, void *buf, int size) {
  int n = pinfo(1, 6 /* PROC_PPID_ONLY */, ppid, 0, buf, size);
  return n > 0 ? n / 4 : n;
}
EXPORT int proc_listpgrppids(pid_t pgrp, void *buf, int size) {
  int n = pinfo(1, 2 /* PROC_PGRP_ONLY */, pgrp, 0, buf, size);
  return n > 0 ? n / 4 : n;
}
EXPORT int proc_kmsgbuf(void *buf, uint32_t size) {
  int n = pinfo(4, 0, 0, 0, buf, (int)size);
  return n < 0 ? 0 : n;
}
EXPORT int proc_pidfileportinfo(int pid, mach_port_t fileport, int flavor, void *buf, int size) {
  int n = pinfo(6, pid, flavor, fileport, buf, size);
  return n < 0 ? 0 : n;
}
EXPORT int proc_pidoriginatorinfo(int flavor, void *buf, int size) {
  int n = pinfo(10, getpid(), flavor, 0, buf, size);
  return n < 0 ? 0 : n;
}
EXPORT int proc_listcoalitions(int flavor, int coaltype, void *buf, int size) {
  int n = pinfo(11, flavor, coaltype, 0, buf, size);
  return n < 0 ? 0 : n;
}
EXPORT int proc_piddynkqueueinfo(int pid, int flavor, uint64_t kq_id, void *buf, int size) {
  int n = pinfo(13, pid, flavor, kq_id, buf, size);
  return n < 0 ? 0 : n;
}
EXPORT int proc_list_dynkqueueids(int pid, uint64_t *buf, uint32_t size) {
  int n = pinfo(2, pid, 27 /* PROC_PIDLISTDYNKQUEUES */, 0, buf, (int)size);
  return n < 0 ? -1 : n;
}
EXPORT int proc_udata_info(int pid, int flavor, void *buf, int size) { return pinfo(14, pid, flavor, 0, buf, size); }
EXPORT int proc_current_thread_schedinfo(void *buf, size_t size) {
  extern uint64_t __thread_selfid(void);
  int n = pinfo(2, getpid(), 33 /* PROC_PIDTHREADSCHEDINFO */, __thread_selfid(), buf, (int)size);
  return n < 0 ? errno : 0;
}
EXPORT int proc_libversion(int *major, int *minor) {
  if (major) *major = 1;
  if (minor) *minor = 1;
  return 0;
}
EXPORT int proc_setpcontrol(int control) {
  return err_of(pinfo(5, getpid(), 1 /* PROC_SELFSET_PCONTROL */, (uint64_t)control, NULL, 0));
}
EXPORT int proc_set_delayidlesleep(void) { return err_of(pinfo(5, getpid(), 4, 1, NULL, 0)); }
EXPORT int proc_clear_delayidlesleep(void) { return err_of(pinfo(5, getpid(), 4, 0, NULL, 0)); }
EXPORT int proc_set_owner_vmpressure(void) { return err_of(pinfo(5, getpid(), 3 /* VMRSRCOWNER */, 0, NULL, 0)); }
EXPORT int proc_clear_vmpressure(pid_t pid) {
  return err_of(ret(sys6(SYS_process_policy, 1, 2 /* RESTORE */, 4 /* RESOURCE_USAGE */, 0x10 /* VMPRESSURE */, 0, pid)));
}
EXPORT int proc_clear_cpulimits(pid_t pid) {
  return err_of(ret(sys6(SYS_process_policy, 1, 2, 4, 1 /* CPU */, 0, pid)));
}
EXPORT int proc_setcpu_percentage(pid_t pid, int action, int percentage) {
  struct { uint32_t percentage; uint32_t action; uint64_t interval; } attr = {(uint32_t)percentage, (uint32_t)action, 0};
  return err_of(ret(sys6(SYS_process_policy, 1, 1 /* APPLY */, 4, 1, (long)&attr, pid)));
}
EXPORT int proc_resume_cpumon(pid_t pid) { return (int)ret(sys3(SYS_proc_rlimit_control, pid, 3, 0)); }
EXPORT int proc_get_wakemon_params(pid_t pid, int *rate, int *flags) {
  struct { int32_t rate; uint32_t flags; } p = {0, 0x2 /* GET */};
  int r = (int)ret(sys3(SYS_proc_rlimit_control, pid, 1 /* WAKEUPS_MONITOR */, &p));
  if (r == 0) {
    *rate = p.rate;
    *flags = (int)p.flags;
  }
  return r;
}
EXPORT int proc_set_wakemon_params(pid_t pid, int rate, int flags) {
  struct { int32_t rate; uint32_t flags; } p = {rate, (uint32_t)flags};
  return (int)ret(sys3(SYS_proc_rlimit_control, pid, 1, &p));
}
EXPORT int proc_set_csm(uint32_t flags) { return flags & ~1u ? EINVAL : 0; }
EXPORT int proc_setthread_csm(uint32_t flags) { return flags & ~1u ? EINVAL : 0; }
EXPORT int proc_set_no_smt(void) { return 0; }
EXPORT int proc_setthread_no_smt(void) { return 0; }
EXPORT int proc_suppress(pid_t pid, uint64_t *generation) {
  (void)pid; (void)generation;
  return 0;
}
EXPORT int proc_donate_importance_boost(void) { return 0; }
EXPORT int proc_disable_apptype(pid_t pid, int type) { (void)pid; (void)type; return EINVAL; }
EXPORT int proc_enable_apptype(pid_t pid, int type) { (void)pid; (void)type; return EINVAL; }
/* importance assertions: a message's importance, when it has any */
EXPORT int proc_importance_assertion_begin_with_msg(mach_msg_header_t *msg, void *trailer, uint64_t *token) {
  (void)trailer;
  if (!msg) return EINVAL;
  TOUCH(msg);
  (void)token;
  return EIO;
}
EXPORT int proc_importance_assertion_complete(uint64_t token) { return token ? EIO : 0; }
EXPORT int proc_denap_assertion_begin_with_msg(mach_msg_header_t *msg, uint64_t *token) {
  return proc_importance_assertion_begin_with_msg(msg, NULL, token);
}
EXPORT int proc_denap_assertion_complete(uint64_t token) { return proc_importance_assertion_complete(token); }

/* ---- stackshot configurations ---- */

struct stackshot_config {
  int pid;
  uint64_t flags, delta, pagetable_mask;
  uint32_t size_hint;
  void *buffer;
  uint32_t size;
};
EXPORT struct stackshot_config *stackshot_config_create(void) {
  struct stackshot_config *c = page();
  if (c) c->pid = -1;
  return c;
}
EXPORT int stackshot_config_set_pid(struct stackshot_config *c, int pid) {
  if (!c) return EINVAL;
  c->pid = pid;
  return 0;
}
EXPORT int stackshot_config_set_flags(struct stackshot_config *c, uint64_t flags) {
  if (!c) return EINVAL;
  c->flags = flags;
  return 0;
}
EXPORT int stackshot_config_set_delta_timestamp(struct stackshot_config *c, uint64_t t) {
  if (!c) return -1;
  c->delta = t;
  return 0;
}
EXPORT int stackshot_config_set_pagetable_mask(struct stackshot_config *c, uint32_t m) {
  if (!c) return -1;
  c->pagetable_mask = m;
  return 0;
}
EXPORT int stackshot_config_set_size_hint(struct stackshot_config *c, uint32_t s) {
  if (!c) return -1;
  c->size_hint = s;
  return 0;
}
EXPORT void *stackshot_config_get_stackshot_buffer(struct stackshot_config *c) { return c ? c->buffer : NULL; }
EXPORT uint32_t stackshot_config_get_stackshot_size(struct stackshot_config *c) { return c ? c->size : (uint32_t)-1; }
EXPORT int stackshot_config_dealloc_buffer(struct stackshot_config *c) {
  if (!c) return EINVAL;
  if (c->buffer) mach_vm_deallocate(mach_task_self_, (mach_vm_address_t)(uintptr_t)c->buffer, c->size);
  c->buffer = NULL;
  c->size = 0;
  return 0;
}
EXPORT int stackshot_config_dealloc(struct stackshot_config *c) {
  if (!c) return EINVAL;
  stackshot_config_dealloc_buffer(c);
  munmap(c, PAGE16K);
  return 0;
}
EXPORT int stackshot_capture_with_config(struct stackshot_config *c) {
  if (!c) return EINVAL;
  struct { uint64_t buf, size, out_buf, out_size, flags, delta, pagetable; int pid; } k = {0};
  k.pid = c->pid;
  k.flags = c->flags;
  k.delta = c->delta;
  k.out_buf = (uint64_t)(uintptr_t)&c->buffer;
  k.out_size = (uint64_t)(uintptr_t)&c->size;
  long r = ret(sys3(491 /* stack_snapshot_with_config */, 1 /* STACKSHOT_CONFIG_TYPE */, &k, sizeof(k)));
  return r < 0 ? errno : 0;
}

/* ---- work interval instances ---- */

struct wi_instance {
  void *interval;
  uint64_t id, start, deadline, finish;
  uint8_t complexity;
  uint8_t telemetry[64];
};
EXPORT struct wi_instance *work_interval_instance_alloc(void *interval) {
  TOUCH(interval);
  struct wi_instance *i = page();
  if (i) i->interval = interval;
  return i;
}
EXPORT void work_interval_instance_free(struct wi_instance *i) {
  TOUCH(i);
  munmap(i, PAGE16K);
}
EXPORT void work_interval_instance_clear(struct wi_instance *i) {
  void *iv = i->interval;
  sable_bzero(i, sizeof(*i));
  i->interval = iv;
}
EXPORT void work_interval_instance_set_start(struct wi_instance *i, uint64_t t) { i->start = t; }
EXPORT void work_interval_instance_set_deadline(struct wi_instance *i, uint64_t t) { i->deadline = t; }
EXPORT void work_interval_instance_set_finish(struct wi_instance *i, uint64_t t) { i->finish = t; }
EXPORT void work_interval_instance_set_complexity(struct wi_instance *i, uint8_t c) { i->complexity = c; }
EXPORT uint64_t work_interval_instance_get_id(const struct wi_instance *i) { return i->id; }
EXPORT uint64_t work_interval_instance_get_start(const struct wi_instance *i) { return i->start; }
EXPORT uint64_t work_interval_instance_get_deadline(const struct wi_instance *i) { return i->deadline; }
EXPORT uint64_t work_interval_instance_get_finish(const struct wi_instance *i) { return i->finish; }
EXPORT uint8_t work_interval_instance_get_complexity(const struct wi_instance *i) { return i->complexity; }
EXPORT void *work_interval_instance_get_telemetry_data(struct wi_instance *i, void *data, size_t size) {
  TOUCH(i);
  (void)size;
  return data;
}
EXPORT int work_interval_notify(void *interval, uint64_t start, uint64_t finish, uint64_t deadline,
                                uint64_t next_start, uint32_t flags) {
  (void)start; (void)finish; (void)deadline; (void)next_start; (void)flags;
  if (!interval) {
    errno = EINVAL;
    return -1;
  }
  TOUCH(interval);
  return 0; /* a scheduler hint: accepted */
}
EXPORT int work_interval_notify_simple(void *interval, uint64_t start, uint64_t deadline, uint64_t next_start) {
  return work_interval_notify(interval, start, 0, deadline, next_start, 0);
}
EXPORT int work_interval_get_flags_from_port(mach_port_t port, uint32_t *flags) {
  struct { uint64_t id; uint32_t flags, port; } p = {0, 0, port};
  int r = (int)ret(sys4(499, 8 /* WORK_INTERVAL_OPERATION_GET_FLAGS */, port, &p, sizeof(p)));
  if (r == 0) *flags = p.flags;
  return r;
}

/* ---- selective forced idle ---- */

#define SYS_sfi_ctl 456
#define SYS_sfi_pidctl 457
EXPORT int system_get_sfi_window(uint64_t *usec) { return (int)ret(sys4(SYS_sfi_ctl, 2 /* GET_WINDOW */, 0, 0, usec)); }
EXPORT int system_set_sfi_window(uint64_t usec) { return (int)ret(sys4(SYS_sfi_ctl, 1 /* SET_WINDOW */, 0, usec, 0)); }
EXPORT int sfi_get_class_offtime(uint32_t cls, uint64_t *usec) {
  return (int)ret(sys4(SYS_sfi_ctl, 4 /* GET_CLASS_OFFTIME */, cls, 0, usec));
}
EXPORT int sfi_set_class_offtime(uint32_t cls, uint64_t usec) {
  return (int)ret(sys4(SYS_sfi_ctl, 3 /* SET_CLASS_OFFTIME */, cls, usec, 0));
}
EXPORT int sfi_process_set_flags(pid_t pid, uint32_t flags) {
  return (int)ret(sys4(SYS_sfi_pidctl, 1 /* SET_FLAGS */, pid, flags, 0));
}
EXPORT int sfi_process_get_flags(pid_t pid, uint32_t *flags) {
  return (int)ret(sys4(SYS_sfi_pidctl, 2 /* GET_FLAGS */, pid, 0, flags));
}

/* ---- audit (the old interface over the _addr calls) ---- */

struct auditinfo { uint32_t auid, success, failure; int32_t port; uint32_t machine; int32_t asid; };
struct auditinfo_addr {
  uint32_t auid, success, failure;
  int32_t port;
  uint32_t type, addr[4];
  int32_t asid;
  uint64_t flags;
};
int getaudit_addr(struct auditinfo_addr *, int);
int setaudit_addr(const struct auditinfo_addr *, int);
EXPORT int getaudit(struct auditinfo *ai) {
  struct auditinfo_addr a;
  sable_bzero(&a, sizeof(a));
  TOUCH(ai);
  int r = getaudit_addr(&a, sizeof(a));
  if (r) return r;
  ai->auid = a.auid;
  ai->success = a.success;
  ai->failure = a.failure;
  ai->port = a.port;
  ai->machine = a.addr[0];
  ai->asid = a.asid;
  return 0;
}
EXPORT int setaudit(const struct auditinfo *ai) {
  struct auditinfo_addr a;
  sable_bzero(&a, sizeof(a));
  a.auid = ai->auid;
  a.success = ai->success;
  a.failure = ai->failure;
  a.port = ai->port;
  a.type = 4; /* AU_IPv4 */
  a.addr[0] = ai->machine;
  a.asid = ai->asid;
  return setaudit_addr(&a, sizeof(a));
}

/* ---- snapshots ---- */

#define SYS_fs_snapshot 518
EXPORT int fs_snapshot_rename(int dirfd, const char *old, const char *new_, uint32_t flags) {
  return (int)ret(sys6(SYS_fs_snapshot, 3, dirfd, (long)old, (long)new_, 0, flags));
}
EXPORT int fs_snapshot_mount(int dirfd, const char *dir, const char *snap, uint32_t flags) {
  return (int)ret(sys6(SYS_fs_snapshot, 4, dirfd, (long)snap, (long)dir, 0, flags));
}
EXPORT int fs_snapshot_revert(int dirfd, const char *name, uint32_t flags) {
  return (int)ret(sys6(SYS_fs_snapshot, 5, dirfd, (long)name, 0, 0, flags));
}
EXPORT int fs_snapshot_root(int dirfd, const char *name, uint32_t flags) {
  return (int)ret(sys6(SYS_fs_snapshot, 6, dirfd, (long)name, 0, 0, flags));
}

/* ---- Mach: init, servers, private routines ---- */

EXPORT int mach_init(void) { return 0; }

static mach_msg_return_t server_loop(boolean_t (*demux)(mach_msg_header_t *, mach_msg_header_t *),
                                     mach_msg_size_t max, mach_port_t rcv, mach_msg_option_t options) {
  mach_vm_size_t size = (max + 68 + PAGE16K - 1) & ~(mach_vm_size_t)(PAGE16K - 1);
  mach_vm_address_t a = 0, b = 0;
  kern_return_t kr = mach_vm_allocate(mach_task_self_, &a, size, 1);
  if (kr) return kr;
  kr = mach_vm_allocate(mach_task_self_, &b, size, 1);
  if (kr) {
    mach_vm_deallocate(mach_task_self_, a, size);
    return kr;
  }
  mach_msg_header_t *in = (void *)(uintptr_t)a, *out = (void *)(uintptr_t)b;
  mach_msg_return_t mr;
  for (;;) {
    mr = mach_msg(in, MACH_RCV_MSG | (options & 0x0f000000), 0, (mach_msg_size_t)size, rcv, 0, 0);
    if (mr != MACH_MSG_SUCCESS) break;
    (void)demux(in, out);
    if (MACH_PORT_VALID(out->msgh_remote_port)) {
      mr = mach_msg(out, MACH_SEND_MSG | (options & MACH_SEND_TIMEOUT), out->msgh_size, 0, 0, 0, 0);
      if (mr != MACH_MSG_SUCCESS) mach_msg_destroy(out);
    }
  }
  mach_vm_deallocate(mach_task_self_, a, size);
  mach_vm_deallocate(mach_task_self_, b, size);
  return mr;
}
EXPORT mach_msg_return_t mach_msg_server(boolean_t (*demux)(mach_msg_header_t *, mach_msg_header_t *),
                                         mach_msg_size_t max, mach_port_t rcv, mach_msg_option_t options) {
  return server_loop(demux, max, rcv, options);
}
EXPORT mach_msg_return_t mach_msg_server_importance(boolean_t (*demux)(mach_msg_header_t *, mach_msg_header_t *),
                                                    mach_msg_size_t max, mach_port_t rcv, mach_msg_option_t options) {
  return server_loop(demux, max, rcv, options);
}

/* exc: a server that knows no handlers (no catch_exception_raise is
 * looked up), answering MIG_BAD_ID */
struct mig_reply_error { mach_msg_header_t h; NDR_record_t ndr; kern_return_t rc; };
EXPORT void *exc_server_routine(mach_msg_header_t *in) {
  (void)in->msgh_id;
  return NULL;
}
EXPORT boolean_t exc_server(mach_msg_header_t *in, mach_msg_header_t *out) {
  struct mig_reply_error *r = (void *)out;
  r->h.msgh_bits = MACH_MSGH_BITS(MACH_MSGH_BITS_REMOTE(in->msgh_bits), 0);
  r->h.msgh_remote_port = in->msgh_remote_port;
  r->h.msgh_size = sizeof(*r);
  r->h.msgh_local_port = MACH_PORT_NULL;
  r->h.msgh_id = in->msgh_id + 100;
  r->h.msgh_voucher_port = 0;
  r->ndr = NDR_record;
  r->rc = MIG_BAD_ID;
  return 0;
}
struct mig_subsystem_desc { void *server; int start, end; unsigned maxsize; void *reserved; };
EXPORT const struct mig_subsystem_desc internal_catch_exc_subsystem = {(void *)exc_server_routine, 2401, 2404, 1, NULL};

/* private routines of mach_port.defs and task.defs */
static kern_return_t port_name_rpc(mach_port_t task, int id, mach_port_t name, bool has_name, uint32_t *out) {
  union { mach_msg_header_t h; unsigned char b[128]; } __attribute__((aligned(8))) m;
  sable_bzero(&m, sizeof(m));
  unsigned size = 24;
  if (has_name) {
    sable_copy(m.b + 24, &NDR_record, 8);
    sable_copy(m.b + 32, &name, 4);
    size = 36;
  }
  m.h.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, MACH_MSG_TYPE_MAKE_SEND_ONCE);
  m.h.msgh_remote_port = task;
  m.h.msgh_id = id;
  m.h.msgh_size = size;
  kern_return_t kr = __sable_mig_rpc(&m.h, sizeof(m), id + 100, 0);
  if (kr) return kr;
  if (out) sable_copy(out, m.b + 36, 4);
  return KERN_SUCCESS;
}
EXPORT kern_return_t _kernelrpc_mach_port_special_reply_port_reset_link(mach_port_t task, mach_port_t port,
                                                                         boolean_t *lost) {
  return port_name_rpc(task, 3236, port, true, (uint32_t *)lost);
}
EXPORT kern_return_t _kernelrpc_mach_task_is_self(mach_port_t task, boolean_t *is_self) {
  return port_name_rpc(task, 3455, 0, false, (uint32_t *)is_self);
}
EXPORT kern_return_t mach_sync_ipc_link_monitoring_start(mach_port_t *port) {
  mach_port_t srp = mig_get_special_reply_port();
  *port = srp;
  boolean_t lost = 0;
  return _kernelrpc_mach_port_special_reply_port_reset_link(mach_task_self_, srp, &lost);
}
EXPORT kern_return_t mach_sync_ipc_link_monitoring_stop(mach_port_t port, boolean_t *broken) {
  boolean_t lost = 0;
  kern_return_t kr = _kernelrpc_mach_port_special_reply_port_reset_link(mach_task_self_, port, &lost);
  *broken = lost;
  return kr;
}

/* zone debugging: host_priv routines the SDK does not describe */
EXPORT kern_return_t mach_zone_force_gc(mach_port_t host) { (void)host; return KERN_NOT_SUPPORTED; }
EXPORT kern_return_t mach_zone_get_zlog_zones(mach_port_t host, void *names, void *count) {
  (void)host; (void)names; (void)count;
  return KERN_NOT_SUPPORTED;
}
EXPORT kern_return_t mach_zone_get_btlog_records(mach_port_t host, const char *name, void *recs, void *count) {
  (void)host; (void)name; (void)recs; (void)count;
  return KERN_NOT_SUPPORTED;
}
EXPORT kern_return_t mach_zone_info_for_largest_zone(mach_port_t host, void *name, void *info) {
  (void)host; (void)name; (void)info;
  return KERN_NOT_SUPPORTED;
}

/* restartable ranges (task_restartable.defs, subsystem 8000) */
EXPORT kern_return_t task_restartable_ranges_register(mach_port_t task, const void *ranges, uint32_t count) {
  if (count > 64) return MIG_ARRAY_TOO_LARGE;
  union { mach_msg_header_t h; unsigned char b[24 + 8 + 4 + 64 * 16 + 76]; } __attribute__((aligned(8))) m;
  sable_bzero(&m, sizeof(m));
  sable_copy(m.b + 24, &NDR_record, 8);
  sable_copy(m.b + 32, &count, 4);
  sable_copy(m.b + 36, ranges, (size_t)count * 16);
  m.h.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, MACH_MSG_TYPE_MAKE_SEND_ONCE);
  m.h.msgh_remote_port = task;
  m.h.msgh_id = 8000;
  m.h.msgh_size = 36 + count * 16;
  return __sable_mig_rpc(&m.h, sizeof(m), 8100, 0);
}
EXPORT kern_return_t task_restartable_ranges_synchronize(mach_port_t task) {
  return port_name_rpc(task, 8001, 0, false, NULL);
}
EXPORT kern_return_t thread_get_register_pointer_values(mach_port_t thread, uintptr_t *sp, size_t *length,
                                                        uintptr_t *values) {
  (void)thread; (void)sp; (void)values;
  if (!length) return KERN_INVALID_ARGUMENT;
  return KERN_NOT_SUPPORTED;
}

/* ---- the small printf the Mach helpers use ---- */

static size_t fmt_num(char *o, unsigned long long v, unsigned base, bool neg) {
  char tmp[24];
  size_t n = 0;
  do tmp[n++] = "0123456789abcdef"[v % base];
  while ((v /= base));
  size_t k = 0;
  if (neg) o[k++] = '-';
  while (n) o[k++] = tmp[--n];
  return k;
}
EXPORT int _mach_vsnprintf(char *buf, int len, const char *fmt, va_list ap) {
  if (len <= 0) return 0;
  int n = 0;
  char tmp[32];
#define PUT(c)                                                                 \
  do {                                                                         \
    if (n < len - 1) buf[n] = (c);                                             \
    n++;                                                                       \
  } while (0)
  for (const char *p = fmt; *p; p++) {
    if (*p != '%') {
      PUT(*p);
      continue;
    }
    p++;
    int lng = 0;
    while (*p == 'l') lng++, p++;
    size_t k = 0;
    switch (*p) {
    case 'd': {
      long long v = lng ? va_arg(ap, long long) : va_arg(ap, int);
      k = fmt_num(tmp, v < 0 ? -(unsigned long long)v : (unsigned long long)v, 10, v < 0);
      break;
    }
    case 'u': k = fmt_num(tmp, lng ? va_arg(ap, unsigned long long) : va_arg(ap, unsigned), 10, false); break;
    case 'x': k = fmt_num(tmp, lng ? va_arg(ap, unsigned long long) : va_arg(ap, unsigned), 16, false); break;
    case 'p': tmp[0] = '0'; tmp[1] = 'x'; k = 2 + fmt_num(tmp + 2, (uintptr_t)va_arg(ap, void *), 16, false); break;
    case 'c': tmp[0] = (char)va_arg(ap, int); k = 1; break;
    case 's': {
      const char *s = va_arg(ap, const char *);
      for (; s && *s; s++) PUT(*s);
      break;
    }
    case '%': tmp[0] = '%'; k = 1; break;
    case 0: p--; break;
    default: tmp[0] = '%'; tmp[1] = *p; k = 2; break;
    }
    for (size_t i = 0; i < k; i++) PUT(tmp[i]);
  }
  buf[n < len ? n : len - 1] = 0;
#undef PUT
  return n < len ? n : len - 1;
}
EXPORT int _mach_snprintf(char *buf, int len, const char *fmt, ...) {
  va_list ap;
  va_start(ap, fmt);
  int n = _mach_vsnprintf(buf, len, fmt, ap);
  va_end(ap);
  return n;
}

/* ---- terminating processes (privileged), packet assertions ---- */

EXPORT int proc_terminate(pid_t pid, int *sig) {
  int r = pinfo(7 /* TERMINATE */, pid, 0, 0, NULL, 0);
  if (r < 0) return errno;
  *sig = r;
  return 0;
}
EXPORT int proc_terminate_all_rsr(int sig) {
  int r = pinfo(16 /* TERMINATE_RSR */, 0, sig, 0, NULL, 0);
  return r < 0 ? errno : 0;
}
EXPORT int pid_shutdown_networking(int pid, int level) { return (int)ret(sys2(435 /* pid_shutdown_sockets */, pid, level)); }
EXPORT NORETURN void pkt_type_assert_fail(const void *pkt, uint64_t type) {
  (void)pkt; (void)type;
  __builtin_trap();
}
EXPORT NORETURN void pkt_subtype_assert_fail(const void *pkt, uint64_t type, uint64_t subtype) {
  (void)pkt; (void)type; (void)subtype;
  __builtin_trap();
}
