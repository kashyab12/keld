/* libsystem_kernel: the rest of the exported interface. Behaviour follows what
 * the Simulator's libsystem_kernel does, as the conformance tests
 * (modules/sable/libsystem/conformance) observe it: the same system calls and
 * traps, the same argument checks, the same error conventions. */
#include "sable_libsystem.h"

extern mach_port_t mach_task_self_;
extern const NDR_record_t NDR_record;
typedef uint32_t sigset_t;
static int sable_strcmp(const char *a, const char *b) {
  while (*a && *a == *b) a++, b++;
  return (unsigned char)*a - (unsigned char)*b;
}

static long ret(struct sys_ret r) {
  if (r.err) {
    errno = r.err;
    return -1;
  }
  return r.v;
}
void *mmap(void *, size_t, int, int, int, off_t);
int munmap(void *, size_t);
int write(int, const void *, size_t);
pid_t getpid(void);
kern_return_t mach_port_kobject(mach_port_t, mach_port_t, natural_t *, mach_vm_address_t *);
kern_return_t mach_port_deallocate(mach_port_t, mach_port_t);
kern_return_t mach_port_mod_refs(mach_port_t, mach_port_t, int, int);
kern_return_t mach_port_construct(mach_port_t, void *, uint64_t, mach_port_t *);
kern_return_t mach_port_destruct(mach_port_t, mach_port_t, int, uint64_t);
kern_return_t mach_port_insert_right(mach_port_t, mach_port_t, mach_port_t, int);
kern_return_t mach_port_extract_right(mach_port_t, mach_port_t, int, mach_port_t *, int *);
kern_return_t mach_port_allocate(mach_port_t, int, mach_port_t *);
kern_return_t mach_vm_allocate(mach_port_t, mach_vm_address_t *, mach_vm_size_t, int);
kern_return_t mach_vm_deallocate(mach_port_t, mach_vm_address_t, mach_vm_size_t);
kern_return_t __sable_mig_rpc(mach_msg_header_t *m, mach_msg_size_t max, int reply_id, int mq);
mach_msg_return_t mach_msg(mach_msg_header_t *, int, mach_msg_size_t, mach_msg_size_t, mach_port_t,
                           mach_msg_timeout_t, mach_port_t);
uint64_t mach_absolute_time(void);
uint64_t mach_continuous_time(void);

/* ---- data ---- */

/* Sable's own version: the library identifies itself, not as Apple's */
EXPORT const double kernel_version_number __asm__("____kernelVersionNumber") = 1.0;
EXPORT const char kernel_version_string[] __asm__("____kernelVersionString") =
    "@(#)PROGRAM:libsystem_kernel  PROJECT:sable-libsystem-1\n";
EXPORT int cpu_capabilities __asm__("__cpu_capabilities") = 0;
EXPORT int cpu_has_altivec __asm__("__cpu_has_altivec") = 0;
EXPORT int global_errno __asm__("_errno") = 0;
EXPORT int os_xbs_chrooted __asm__("__os_xbs_chrooted") = 0;
EXPORT int mach_error_full_diag = 0;
EXPORT int system_version_compat_mode = 0;
EXPORT void *vprintf_stderr_func = NULL;
EXPORT const uint64_t normal_boost_assertion_token = 0xfbfbfbfbfbfbfbfbull;
EXPORT const uint64_t important_boost_assertion_token = 0xfafafafafafafafaull;
EXPORT const uint64_t non_boost_assertion_token = 0xfcfcfcfcfcfcfcfcull;
EXPORT const uint64_t denap_boost_assertion_token = 0xfdfdfdfdfdfdfdfdull;
EXPORT void *port_obj_table = NULL;
EXPORT size_t port_obj_table_size = 0x10000;

/* _mach_errors: per error system, the number of subsystems it lists (what
 * the first field of each entry holds); mach_error_string's own tables are in
 * mach_errors.c. */
struct error_system {
  int max_sub;
  const char *bad_sub;
  const void *subsystem;
  const void *map_table;
  int map_count;
};
EXPORT const struct error_system mach_errors_tab[64] __asm__("__mach_errors") = {
    [0] = {4, "(operating system/?) unknown subsystem error", NULL, NULL, 0},
    [1] = {1, "(user space/?) unknown subsystem error", NULL, NULL, 0},
    [2] = {16, "(server/?) unknown subsystem error", NULL, NULL, 0},
    [3] = {3, "(ipc/?) unknown subsystem error", NULL, NULL, 0},
    [4] = {3, "(ipc/?) unknown subsystem error", NULL, NULL, 0},
    [7] = {2, "(vm/?) unknown subsystem error", NULL, NULL, 0},
    [55] = {3, "(libkern/?) unknown subsystem error", NULL, NULL, 0},
    [56] = {9, "(iokit/?) unknown subsystem error", NULL, NULL, 0},
};

/* ---- errno helpers and indirect system calls ---- */

long __sable_cerror(long e);
EXPORT long cerror(int err) { return __sable_cerror(err); }
EXPORT long cerror_nocancel(int err) {
  errno = err;
  return -1;
}

/* the 2-bit counter libsyscall's remove() bookkeeping keeps */
static volatile uint64_t remove_counter;
EXPORT uint64_t __get_remove_counter(void) { return __atomic_load_n(&remove_counter, __ATOMIC_RELAXED); }
EXPORT void __inc_remove_counter(void) { __atomic_add_fetch(&remove_counter, 1, __ATOMIC_RELAXED); }

EXPORT int __libkernel_platform_init(const void *vtable) {
  (void)vtable;
  return 0;
}
EXPORT void _init_cpu_capabilities(void) {}

EXPORT int __sandbox_me(int op, void *arg) { return (int)ret(sys3(381 /* __mac_syscall */, "Sandbox", op, arg)); }
EXPORT int __sandbox_mm(const char *policy, int op, void *arg) { return (int)ret(sys3(381, policy, op, arg)); }
EXPORT int __sandbox_msp(void *arg) { return (int)ret(sys3(381, "Sandbox", 0, arg)); }

/* ---- exclaves: none on this platform ---- */

EXPORT kern_return_t _exclaves_ctl_trap(mach_port_t name, uint32_t op, uint64_t id, void *buf, size_t size,
                                        size_t size2, size_t off, void *status) {
  (void)name; (void)op; (void)id; (void)buf; (void)size; (void)size2; (void)off; (void)status;
  return KERN_NOT_SUPPORTED;
}
EXPORT kern_return_t exclaves_boot(mach_port_t port, uint32_t stage) { (void)port; (void)stage; return KERN_NOT_SUPPORTED; }
EXPORT kern_return_t exclaves_endpoint_call(mach_port_t port, uint64_t id, void *ipc, void *tag, void *err) {
  (void)port; (void)id; (void)ipc; (void)tag; (void)err;
  return KERN_INVALID_ARGUMENT;
}
EXPORT kern_return_t exclaves_named_buffer_create(mach_port_t port, uint64_t id, size_t size, mach_port_t *out) {
  (void)port; (void)id; (void)size; (void)out;
  return KERN_NOT_SUPPORTED;
}
EXPORT kern_return_t exclaves_named_buffer_copyin(mach_port_t port, void *buf, size_t size, size_t off) {
  (void)port; (void)buf; (void)size; (void)off;
  return KERN_NOT_SUPPORTED;
}
EXPORT kern_return_t exclaves_named_buffer_copyout(mach_port_t port, void *buf, size_t size, size_t off) {
  (void)port; (void)buf; (void)size; (void)off;
  return KERN_NOT_SUPPORTED;
}

/* ---- identifiers, time ---- */

EXPORT int _getprivatesystemidentifier(void *uuid, const struct timespec *timeout) {
  return (int)ret(sys2(142 /* gethostuuid */, uuid, timeout));
}
static int (*gethostuuid_callback)(void *);
EXPORT int _register_gethostuuid_callback(int (*cb)(void *)) {
  gethostuuid_callback = cb;
  return 0;
}

/* kdebug timestamps are mach_absolute_time units */
EXPORT uint64_t kdebug_timestamp(void) { return mach_absolute_time(); }
EXPORT uint64_t kdebug_timestamp_from_absolute(uint64_t abs) { return abs; }
EXPORT uint64_t kdebug_timestamp_from_continuous(uint64_t cont) {
  return cont - (mach_continuous_time() - mach_absolute_time());
}
int kdebug_trace(uint32_t, uint64_t, uint64_t, uint64_t, uint64_t);
#define SIGNPOST(code, kind) (0x31000000u | ((code) & 0xffff) << 2 | (kind))
static int signpost(uint32_t code, int kind, uintptr_t a1, uintptr_t a2, uintptr_t a3, uintptr_t a4) {
  if (code > 0x3fff) {
    errno = EINVAL;
    return -1;
  }
  return kdebug_trace(SIGNPOST(code, kind), a1, a2, a3, a4);
}
EXPORT int kdebug_signpost(uint32_t code, uintptr_t a1, uintptr_t a2, uintptr_t a3, uintptr_t a4) {
  return signpost(code, 0, a1, a2, a3, a4);
}
EXPORT int kdebug_signpost_start(uint32_t code, uintptr_t a1, uintptr_t a2, uintptr_t a3, uintptr_t a4) {
  return signpost(code, 1, a1, a2, a3, a4);
}
EXPORT int kdebug_signpost_end(uint32_t code, uintptr_t a1, uintptr_t a2, uintptr_t a3, uintptr_t a4) {
  return signpost(code, 2, a1, a2, a3, a4);
}

/* ---- coalitions, personas, logging to the kernel (privileged) ---- */

#define SYS_coalition 458
#define SYS_coalition_info 459
#define SYS_coalition_ledger 532
EXPORT int coalition_create(uint64_t *cid, uint32_t flags) { return (int)ret(sys3(SYS_coalition, 1, cid, flags)); }
static int cinfo(int flavor, uint64_t *cid, void *buf, size_t size) {
  size_t sz = size;
  return (int)ret(sys4(SYS_coalition_info, flavor, cid, buf, &sz));
}
EXPORT int coalition_info_resource_usage(uint64_t cid, void *cru, size_t sz) { return cinfo(1, &cid, cru, sz); }
EXPORT int coalition_info_set_name(uint64_t cid, const char *name, size_t size) {
  return cinfo(2, &cid, (void *)name, size);
}
EXPORT int coalition_info_set_efficiency(uint64_t cid, uint64_t flags) { return cinfo(3, &cid, &flags, 8); }
EXPORT int coalition_info_debug_info(uint64_t cid, void *info, size_t size) { return cinfo(4, &cid, info, size); }
EXPORT int coalition_ledger_set_logical_writes_limit(uint64_t cid, int64_t limit) {
  return (int)ret(sys4(SYS_coalition_ledger, 1, &cid, &limit, 8));
}
EXPORT int coalition_terminate(uint64_t cid, uint32_t flags) { return (int)ret(sys3(SYS_coalition, 3, &cid, flags)); }
EXPORT int coalition_reap(uint64_t cid, uint32_t flags) { return (int)ret(sys3(SYS_coalition, 2, &cid, flags)); }

#define SYS_persona 494
struct kpersona_info_v { uint32_t vers; uint32_t id; int type; uint32_t gid; uint32_t ngroups; uint32_t groups[16]; uint32_t gmuid; char login[256]; };
EXPORT int kpersona_alloc(void *info, uid_t *id) {
  return (int)ret(sys6(SYS_persona, 1 /* ALLOC */, 0, (long)info, (long)id, 0, 0));
}
EXPORT int kpersona_palloc(void *info, uid_t *id, const char *path) {
  return (int)ret(sys6(SYS_persona, 8 /* PALLOC */, 0, (long)info, (long)id, 0, (long)path));
}
EXPORT int kpersona_dealloc(uid_t id) {
  uid_t v = id;
  return (int)ret(sys6(SYS_persona, 2 /* DEALLOC */, 0, 0, (long)&v, 0, 0));
}

#define SYS_log_data 533
EXPORT int log_data_as_kernel(unsigned tag, unsigned flags, void *buf, unsigned size) {
  return (int)ret(sys4(SYS_log_data, tag, flags, buf, size));
}
#define SYS_record_system_event 552
EXPORT int record_system_event_as_kernel(int type, int subsystem, const char *event, const char *payload) {
  return (int)ret(sys4(SYS_record_system_event, type, subsystem, event, payload));
}
EXPORT int register_uexc_handler(void *handler) {
  (void)handler;
  errno = EPERM;
  return -1;
}

/* ---- the special-port tables ---- */

struct port_name { int id; const char *desc, *name; };
static const struct port_name host_ports[] = {
    {1, "host (restricted)", "HOST_PORT"},
    {2, "host private (restricted)", "HOST_PRIV_PORT"},
    {3, "I/O main (restricted)", "HOST_IO_MAIN_PORT"},
    {8, "dynamic pager", "HOST_DYNAMIC_PAGER_PORT"},
    {9, "audit control", "HOST_AUDIT_CONTROL_PORT"},
    {10, "user notification", "HOST_USER_NOTIFICATION_PORT"},
    {11, "automounter", "HOST_AUTOMOUNTD_PORT"},
    {12, "lockd", "HOST_LOCKD_PORT"},
    {13, "ktrace background notification", "HOST_KTRACE_BACKGROUND_PORT"},
    {14, "seatbelt", "HOST_SEATBELT_PORT"},
    {15, "kextd", "HOST_KEXTD_PORT"},
    {16, "launchctl", "HOST_LAUNCHCTL_PORT"},
    {17, "fairplay", "HOST_UNFREED_PORT"},
    {18, "amfi", "HOST_AMFID_PORT"},
    {19, "gssd", "HOST_GSSD_PORT"},
    {20, "telemetry", "HOST_TELEMETRY_PORT"},
    {21, "atm notification", "HOST_ATM_NOTIFICATION_PORT"},
    {22, "coalition notification", "HOST_COALITION_PORT"},
    {23, "sysdiagnose notification", "HOST_SYSDIAGNOSE_PORT"},
    {24, "XPC exception", "HOST_XPC_EXCEPTION_PORT"},
    {25, "container manager", "HOST_CONTAINERD_PORT"},
    {26, "node", "HOST_NODE_PORT"},
    {27, "resource notify", "HOST_RESOURCE_NOTIFY_PORT"},
    {28, "closured", "HOST_CLOSURED_PORT"},
    {29, "syspolicyd", "HOST_SYSPOLICYD_PORT"},
    {30, "filecoordinationd", "HOST_FILECOORDINATIOND_PORT"},
    {31, "fairplayd", NULL},
    {32, "I/O compression stats", NULL},
    {33, "memory error stats", NULL},
    {34, "managedappdistributiond", NULL},
    {35, "doubleagentd", NULL},
};
static const struct port_name task_ports[] = {
    {1, "kernel", "TASK_KERNEL_PORT"},     {2, "host", "TASK_HOST_PORT"},
    {3, "name", "TASK_NAME_PORT"},         {4, "bootstrap", "TASK_BOOTSTRAP_PORT"},
    {5, "inspect", "TASK_INSPECT_PORT"},   {6, "read", "TASK_READ_PORT"},
    {9, "access", "TASK_ACCESS_PORT"},     {10, "debug control", "TASK_DEBUG_CONTROL_PORT"},
    {11, "resource notify", "TASK_RESOURCE_NOTIFY_PORT"},
};
static const struct port_name thread_ports[] = {
    {1, "kernel", "THREAD_KERNEL_PORT"}, {2, "inspect", "THREAD_INSPECT_PORT"}, {3, "read", "THREAD_READ_PORT"},
};
static const char *port_desc(const struct port_name *t, size_t n, int id) {
  for (size_t i = 0; i < n; i++)
    if (t[i].id == id) return t[i].desc;
  return NULL;
}
static int port_for_id(const struct port_name *t, size_t n, const char *name) {
  if (!name) {
    errno = EINVAL;
    return -1;
  }
  for (size_t i = 0; i < n; i++)
    if (t[i].name && !sable_strcmp(t[i].name, name)) return t[i].id;
  errno = ENOENT;
  return -1;
}
#define N(t) (sizeof(t) / sizeof((t)[0]))
EXPORT const char *mach_host_special_port_description(int id) { return port_desc(host_ports, N(host_ports), id); }
EXPORT const char *mach_task_special_port_description(int id) { return port_desc(task_ports, N(task_ports), id); }
EXPORT const char *mach_thread_special_port_description(int id) { return port_desc(thread_ports, N(thread_ports), id); }
EXPORT int mach_host_special_port_for_id(const char *name) { return port_for_id(host_ports, N(host_ports), name); }
EXPORT int mach_task_special_port_for_id(const char *name) { return port_for_id(task_ports, N(task_ports), name); }
EXPORT int mach_thread_special_port_for_id(const char *name) { return port_for_id(thread_ports, N(thread_ports), name); }

/* ---- mach_right_* (os/ports' typed rights) ---- */

typedef struct { mach_port_t name; } mach_right_t;
NORETURN static void right_trap(void) { __builtin_trap(); }
EXPORT mach_port_t mach_right_recv_construct(uint32_t flags, unsigned long *ctx, mach_port_t *sr) {
  struct { uint32_t flags; uint32_t mpl; uint64_t rsvd[2]; } opts = {0x1 /* CONTEXT_AS_GUARD */, 0, {0, 0}};
  mach_port_t name = 0;
  uint64_t guard = ctx ? *ctx : 0;
  (void)flags;
  if (sr) opts.flags |= 0x10 /* INSERT_SEND_RIGHT */;
  if (!ctx) opts.flags = sr ? 0x10 : 0;
  if (mach_port_construct(mach_task_self_, &opts, guard, &name)) right_trap();
  if (sr) *sr = name;
  return name;
}
EXPORT void mach_right_recv_destruct(mach_port_t r, mach_port_t *s, unsigned long ctx) {
  int delta = 0;
  if (s) {
    if (*s != r) right_trap();
    delta = -1;
  }
  if (mach_port_destruct(mach_task_self_, r, delta, ctx)) right_trap();
}
EXPORT mach_port_t mach_right_send_create(mach_port_t r) {
  if (mach_port_insert_right(mach_task_self_, r, r, MACH_MSG_TYPE_MAKE_SEND)) right_trap();
  return r;
}
EXPORT mach_port_t mach_right_send_retain(mach_port_t s) {
  kern_return_t kr = mach_port_mod_refs(mach_task_self_, s, MACH_PORT_RIGHT_SEND, 1);
  if (kr == KERN_INVALID_RIGHT) kr = mach_port_mod_refs(mach_task_self_, s, 4 /* DEAD_NAME */, 1);
  (void)kr;
  return s;
}
EXPORT void mach_right_send_release(mach_port_t s) {
  if (!MACH_PORT_VALID(s)) return;
  if (mach_port_deallocate(mach_task_self_, s) == KERN_INVALID_RIGHT) right_trap();
}
EXPORT mach_port_t mach_right_send_once_create(mach_port_t r) {
  mach_port_t so = 0;
  int type = 0;
  if (mach_port_extract_right(mach_task_self_, r, MACH_MSG_TYPE_MAKE_SEND_ONCE, &so, &type)) right_trap();
  return so;
}
EXPORT void mach_right_send_once_consume(mach_port_t so) {
  if (!MACH_PORT_VALID(so)) return;
  if (mach_port_mod_refs(mach_task_self_, so, MACH_PORT_RIGHT_SEND_ONCE, -1)) right_trap();
}

/* ---- old Mach and netname interfaces ---- */

#define SEND_INVALID_DEST_OLD 5 /* the old msg_* calls report failure as this */
EXPORT int msg_send(void *h, int option, int timeout) { (void)h; (void)option; (void)timeout; return SEND_INVALID_DEST_OLD; }
EXPORT int msg_receive(void *h, int option, int timeout) { (void)h; (void)option; (void)timeout; return SEND_INVALID_DEST_OLD; }
EXPORT int msg_rpc(void *h, int option, int ssize, int st, int rt) {
  (void)h; (void)option; (void)ssize; (void)st; (void)rt;
  return SEND_INVALID_DEST_OLD;
}

/* netname: MIG to the name server (subsystem 1040), a user port */
static kern_return_t netname_call(mach_port_t server, int id, const char *name, mach_port_t sig, mach_port_t port,
                                  bool has_port, mach_port_t *out) {
  union { mach_msg_header_t h; unsigned char b[256]; } __attribute__((aligned(8))) m;
  sable_bzero(&m, sizeof(m));
  unsigned off = 24;
  if (has_port) {
    uint32_t c = 2;
    sable_copy(m.b + off, &c, 4);
    off += 4;
    uint32_t d1[3] = {sig, 0, (uint32_t)MACH_MSG_TYPE_COPY_SEND << 16};
    uint32_t d2[3] = {port, 0, (uint32_t)MACH_MSG_TYPE_COPY_SEND << 16};
    sable_copy(m.b + off, d1, 12);
    sable_copy(m.b + off + 12, d2, 12);
    off += 24;
    m.h.msgh_bits = MACH_MSGH_BITS_COMPLEX;
  }
  sable_copy(m.b + off, &NDR_record, 8);
  off += 8;
  size_t n = 0;
  while (name && n < 79 && name[n]) n++;
  sable_copy(m.b + off, name, n);
  off += 80;
  m.h.msgh_bits |= MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, MACH_MSG_TYPE_MAKE_SEND_ONCE);
  m.h.msgh_remote_port = server;
  m.h.msgh_id = id;
  m.h.msgh_size = off;
  kern_return_t kr = __sable_mig_rpc(&m.h, sizeof(m), id + 100, 1);
  if (kr) return kr;
  if (out) sable_copy(out, m.b + 28, 4);
  return KERN_SUCCESS;
}
EXPORT kern_return_t netname_check_in(mach_port_t server, const char *name, mach_port_t sig, mach_port_t port) {
  return netname_call(server, 1040, name, sig, port, true, NULL);
}
EXPORT kern_return_t netname_look_up(mach_port_t server, const char *host, const char *name, mach_port_t *port) {
  (void)host;
  return netname_call(server, 1041, name, 0, 0, false, port);
}
EXPORT kern_return_t netname_check_out(mach_port_t server, const char *name, mach_port_t sig) {
  return netname_call(server, 1042, name, sig, 0, true, NULL);
}
EXPORT kern_return_t netname_version(mach_port_t server, char *version) {
  (void)version;
  return netname_call(server, 1043, "", 0, 0, false, NULL);
}

/* ---- MIG helpers ---- */

EXPORT void mig_allocate(vm_address_t *addr, vm_size_t size) {
  if (mach_vm_allocate(mach_task_self_, (mach_vm_address_t *)addr, size, 1 /* ANYWHERE */) != KERN_SUCCESS)
    *addr = 0;
}

/* ---- panic ---- */

EXPORT NORETURN void panic(const char *fmt, ...) {
  static const char pre[] = "panic: ";
  write(2, pre, sizeof(pre) - 1);
  if (fmt) write(2, fmt, sable_strlen(fmt));
  write(2, "\n", 1);
  __builtin_trap();
}
EXPORT void panic_init(mach_port_t port) { (void)port; }

/* ---- port objects (the guarded-port table) ---- */

EXPORT void port_obj_init(int maxpt) {
  if (maxpt < 0) __builtin_trap();
  (void)maxpt;
}

/* ---- futimens, sem_getvalue, quotas, groups ---- */

EXPORT int sem_getvalue(void *sem, int *value) {
  (void)sem; (void)value;
  errno = ENOSYS;
  return -1;
}
EXPORT int getsgroups_np(int *count, uint8_t *uuids) { (void)count; (void)uuids; errno = ENOTSUP; return -1; }
EXPORT int getwgroups_np(int *count, uint8_t *uuids) { (void)count; (void)uuids; errno = ENOTSUP; return -1; }
EXPORT int setsgroups_np(int count, const uint8_t *uuids) { (void)count; (void)uuids; errno = ENOTSUP; return -1; }
EXPORT int setwgroups_np(int count, const uint8_t *uuids) { (void)count; (void)uuids; errno = ENOTSUP; return -1; }
EXPORT int nfsclnt(int flag, void *argp) { return (int)ret(sys2(247, flag, argp)); }
EXPORT int rename_ext(const char *from, const char *to, unsigned flags) {
  if (flags & ~1u) { /* only RENAME_SECLUDE-style flags are known */
    errno = EINVAL;
    return -1;
  }
  return (int)ret(sys6(488 /* renameatx_np */, -2, (long)from, -2, (long)to, flags, 0));
}

/* ---- exclusive access to the thread-specific base ---- */

EXPORT int _thread_set_tsd_base(void *tsd) {
  register long x0 __asm__("x0") = (long)tsd;
  register long x3 __asm__("x3") = 2;
  register long x16 __asm__("x16") = 0x80000000;
  __asm__ volatile("svc #0x80" : "+r"(x0) : "r"(x3), "r"(x16) : "memory", "cc");
  return (int)x0;
}

/* ---- task and thread ---- */

EXPORT mach_port_t task_self_(void) { return (mach_port_t)trap(28, 0); }
EXPORT kern_return_t syscall_thread_switch(mach_port_t thread, int option, mach_msg_timeout_t ms) {
  return trap(61, thread, option, ms);
}
/* a pthread priority carries 0xff where a mach_msg_priority_t has none */
EXPORT boolean_t mach_msg_priority_is_pthread_priority(uint32_t pri) { return (pri & 0xff) == 0xff; }

/* ---- posix_spawn attributes this library records ---- */

int __sable_spawnattr_field(void **attr, int field, const void *v, size_t n, bool get);
#define SPAWN_SET(name, field, T)                                              \
  EXPORT int name(void **attr, T v) { return __sable_spawnattr_field(attr, field, &v, sizeof(v), false); }
#define SPAWN_GET(name, field, T)                                              \
  EXPORT int name(void **attr, T *v) { return __sable_spawnattr_field(attr, field, v, sizeof(*v), true); }
SPAWN_GET(posix_spawnattr_getflags, 0, short)
SPAWN_GET(posix_spawnattr_getsigdefault, 1, sigset_t)
SPAWN_GET(posix_spawnattr_getsigmask, 2, sigset_t)
SPAWN_SET(posix_spawnattr_setpgroup, 3, pid_t)
SPAWN_GET(posix_spawnattr_getpgroup, 3, pid_t)
SPAWN_SET(posix_spawnattr_setprocesstype_np, 4, int)
SPAWN_GET(posix_spawnattr_getprocesstype_np, 4, int)
SPAWN_SET(posix_spawnattr_setpcontrol_np, 5, int)
SPAWN_GET(posix_spawnattr_getpcontrol_np, 5, int)
SPAWN_SET(posix_spawnattr_set_darwin_role_np, 6, uint64_t)
SPAWN_GET(posix_spawnattr_get_darwin_role_np, 6, uint64_t)
SPAWN_SET(posix_spawnattr_set_qos_clamp_np, 7, uint64_t)
SPAWN_GET(posix_spawnattr_get_qos_clamp_np, 7, uint64_t)
SPAWN_SET(posix_spawnattr_set_csm_np, 8, uint32_t)
SPAWN_SET(posix_spawnattr_setnosmt_np, 9, int)
SPAWN_SET(posix_spawnattr_set_max_addr_np, 10, uint64_t)
SPAWN_SET(posix_spawnattr_set_platform_np, 11, int)
SPAWN_SET(posix_spawnattr_set_launch_type_np, 12, uint8_t)
SPAWN_SET(posix_spawnattr_set_jetsam_ttr_np, 13, uint32_t)
SPAWN_SET(posix_spawnattr_set_crash_count_np, 14, uint32_t)
SPAWN_SET(posix_spawnattr_set_crash_behavior_np, 15, uint32_t)
SPAWN_SET(posix_spawnattr_set_crash_behavior_deadline_np, 16, uint64_t)
SPAWN_SET(posix_spawnattr_set_uid_np, 17, uid_t)
SPAWN_SET(posix_spawnattr_set_gid_np, 18, uint32_t)
SPAWN_SET(posix_spawnattr_set_persona_uid_np, 19, uid_t)
SPAWN_SET(posix_spawnattr_set_persona_gid_np, 20, uint32_t)
SPAWN_SET(posix_spawnattr_set_login_np, 21, const char *)
SPAWN_SET(posix_spawnattr_set_subsystem_root_path_np, 22, const char *)
SPAWN_SET(posix_spawnattr_setdataless_iopolicy_np, 23, int)
SPAWN_SET(posix_spawnattr_set_alt_rosetta_np, 24, int)
SPAWN_SET(posix_spawnattr_set_ptrauth_task_port_np, 25, mach_port_t)
SPAWN_SET(posix_spawnattr_setauditsessionport_np, 26, mach_port_t)
SPAWN_SET(posix_spawnattr_disable_ptr_auth_a_keys_np, 27, uint32_t)
SPAWN_SET(posix_spawnattr_set_conclave_id_np, 28, const char *)
SPAWN_SET(posix_spawnattr_set_filedesclimit_ext, 29, uint32_t)
SPAWN_SET(posix_spawnattr_set_threadlimit_ext, 30, uint32_t)
SPAWN_SET(posix_spawnattr_setmacpolicyinfo_np, 31, const char *)
EXPORT int posix_spawnattr_getmacpolicyinfo_np(void **attr, const char *name, void **datap, size_t *lenp) {
  (void)name;
  int r = __sable_spawnattr_field(attr, 32, NULL, 0, true);
  if (r) return r;
  if (datap) *datap = NULL;
  if (lenp) *lenp = 0;
  return ESRCH;
}
EXPORT int posix_spawnattr_setcpumonitor(void **attr, uint64_t percent, uint64_t interval) {
  uint64_t v[2] = {percent, interval};
  return __sable_spawnattr_field(attr, 33, v, sizeof(v), false);
}
EXPORT int posix_spawnattr_getcpumonitor(void **attr, uint64_t *percent, uint64_t *interval) {
  uint64_t v[2];
  int r = __sable_spawnattr_field(attr, 33, v, sizeof(v), true);
  if (!r) {
    *percent = v[0];
    *interval = v[1];
  }
  return r;
}
EXPORT int posix_spawnattr_setcpumonitor_default(void **attr) {
  uint64_t v[2] = {(uint64_t)-2, 0}; /* PROC_POLICY_CPUMON_DEFAULTS */
  return __sable_spawnattr_field(attr, 33, v, sizeof(v), false);
}
EXPORT int posix_spawnattr_setjetsam_ext(void **attr, short flags, int priority, int active, int inactive) {
  int v[4] = {flags, priority, active, inactive};
  return __sable_spawnattr_field(attr, 34, v, sizeof(v), false);
}
EXPORT int posix_spawnattr_set_portlimits_ext(void **attr, uint32_t soft, uint32_t hard) {
  uint32_t v[2] = {soft, hard};
  return __sable_spawnattr_field(attr, 35, v, sizeof(v), false);
}
EXPORT int posix_spawnattr_set_importancewatch_port_np(void **attr, int count, mach_port_t *ports) {
  if (count == 0 && !attr) return 0;
  (void)ports;
  return __sable_spawnattr_field(attr, 36, &count, sizeof(count), false);
}
EXPORT int posix_spawnattr_set_registered_ports_np(void **attr, mach_port_t *ports, uint32_t count) {
  if (count == 0 && !attr) return 0;
  (void)ports;
  if (count > 3) return EINVAL;
  return __sable_spawnattr_field(attr, 37, &count, sizeof(count), false);
}
EXPORT int posix_spawnattr_setspecialport_np(void **attr, mach_port_t port, int which) {
  uint32_t v[2] = {port, (uint32_t)which};
  return __sable_spawnattr_field(attr, 38, v, sizeof(v), false);
}
EXPORT int posix_spawnattr_setcoalition_np(void **attr, uint64_t id, int type, int role) {
  if (!attr || !*attr) return EINVAL;
  if (type < 0 || type > 1) return EINVAL;
  uint64_t v[3] = {id, (uint64_t)type, (uint64_t)role};
  return __sable_spawnattr_field(attr, 39, v, sizeof(v), false);
}
EXPORT int posix_spawnattr_set_groups_np(void **attr, int count, gid_t *groups, uid_t gmuid) {
  (void)groups; (void)gmuid;
  if (!attr || !*attr || count < 0 || count > 16) return EINVAL;
  return __sable_spawnattr_field(attr, 40, &count, sizeof(count), false);
}
EXPORT int posix_spawnattr_set_persona_np(void **attr, uid_t persona, uint32_t flags) {
  if (!attr || !*attr || (flags & ~3u)) return EINVAL;
  uint32_t v[2] = {persona, flags};
  return __sable_spawnattr_field(attr, 41, v, sizeof(v), false);
}
EXPORT int posix_spawnattr_set_persona_groups_np(void **attr, int count, gid_t *groups, uid_t gmuid) {
  (void)groups; (void)gmuid;
  if (!attr || !*attr || count < 0 || count > 16) return EINVAL;
  return __sable_spawnattr_field(attr, 42, &count, sizeof(count), false);
}
EXPORT int posix_spawnattr_getbinpref_np(void **attr, size_t count, int *pref, size_t *ocount) {
  int v[5];
  int r = __sable_spawnattr_field(attr, 43, v, sizeof(v), true);
  if (r) return r;
  size_t n = (size_t)v[0] < count ? (size_t)v[0] : count;
  for (size_t i = 0; i < n; i++) pref[i] = v[1 + i];
  if (ocount) *ocount = n;
  return 0;
}
EXPORT int posix_spawnattr_getarchpref_np(void **attr, size_t count, int *pref, int *subpref, size_t *ocount) {
  int r = posix_spawnattr_getbinpref_np(attr, count, pref, ocount);
  if (!r && subpref)
    for (size_t i = 0; i < (ocount ? *ocount : 0); i++) subpref[i] = -1; /* CPU_SUBTYPE_ANY */
  return r;
}
EXPORT int posix_spawn_file_actions_addinherit_np(void **fa, int fd) {
  if (!fa || !*fa) return EINVAL;
  if (fd < 0) return EBADF;
  return 0;
}
EXPORT int posix_spawn_file_actions_add_fileportdup2_np(void **fa, mach_port_t port, int newfd) {
  if (!fa || !*fa) return EINVAL;
  if (!MACH_PORT_VALID(port) || newfd < 0) return EINVAL;
  return 0;
}
