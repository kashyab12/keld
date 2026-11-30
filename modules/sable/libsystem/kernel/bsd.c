/* libsystem_kernel: BSD calls that need more than a syscall stub (variadic
 * arguments, which Darwin arm64 passes on the stack; values passed by
 * pointer; return conventions), and libproc, posix_spawn, work intervals. */
#include "sable_libsystem.h"

static long ret(struct sys_ret r) {
  if (r.err) {
    errno = r.err;
    return -1;
  }
  return r.v;
}
/* calls that return an error number instead of setting errno */
static int ret_err(struct sys_ret r) { return r.err; }

#define AT_FDCWD (-2)
#define O_CREAT 0x00000200

static int mode_arg(int flags, va_list ap) {
  return (flags & O_CREAT) ? va_arg(ap, int) : 0;
}

EXPORT int open(const char *path, int flags, ...) {
  va_list ap;
  va_start(ap, flags);
  int mode = mode_arg(flags, ap);
  va_end(ap);
  return (int)ret(sys3(SYS_open, path, flags, mode));
}
EXPORT int open$NOCANCEL(const char *path, int flags, ...) {
  va_list ap;
  va_start(ap, flags);
  int mode = mode_arg(flags, ap);
  va_end(ap);
  return (int)ret(sys3(SYS_open_nocancel, path, flags, mode));
}
EXPORT int openat(int fd, const char *path, int flags, ...) {
  va_list ap;
  va_start(ap, flags);
  int mode = mode_arg(flags, ap);
  va_end(ap);
  return (int)ret(sys4(SYS_openat, fd, path, flags, mode));
}
EXPORT int openat$NOCANCEL(int fd, const char *path, int flags, ...) {
  va_list ap;
  va_start(ap, flags);
  int mode = mode_arg(flags, ap);
  va_end(ap);
  return (int)ret(sys4(SYS_openat_nocancel, fd, path, flags, mode));
}
EXPORT int open_dprotected_np(const char *path, int flags, int cls, int dpflags, ...) {
  va_list ap;
  va_start(ap, dpflags);
  int mode = mode_arg(flags, ap);
  va_end(ap);
  return (int)ret(sys5(SYS_open_dprotected_np, path, flags, cls, dpflags, mode));
}
EXPORT int guarded_open_np(const char *path, const uint64_t *guard, unsigned guardflags, int flags, ...) {
  va_list ap;
  va_start(ap, flags);
  int mode = mode_arg(flags, ap);
  va_end(ap);
  return (int)ret(sys5(SYS_guarded_open_np, path, guard, guardflags, flags, mode));
}
/* the kernel's openat_dprotected_np takes the authentication fd last */
static long dprotected7(int fd, const char *path, int flags, int cls, int dpflags, int mode, int authfd) {
  register long x0 __asm__("x0") = fd;
  register long x1 __asm__("x1") = (long)path;
  register long x2 __asm__("x2") = flags;
  register long x3 __asm__("x3") = cls;
  register long x4 __asm__("x4") = dpflags;
  register long x5 __asm__("x5") = mode;
  register long x6 __asm__("x6") = authfd;
  register long x16 __asm__("x16") = SYS_openat_dprotected_np;
  long cs;
  __asm__ volatile("svc #0x80\n\tcset %[cs], cs"
                   : "+r"(x0), [cs] "=r"(cs)
                   : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5), "r"(x6), "r"(x16)
                   : "memory", "cc");
  if (cs) {
    errno = (int)x0;
    return -1;
  }
  return x0;
}
/* an authenticated open never creates */
EXPORT int openat_authenticated_np(int fd, const char *path, int flags, int authfd) {
  if (flags & O_CREAT) {
    errno = EINVAL;
    return -1;
  }
  return (int)dprotected7(fd, path, flags, -1 /* PROTECTION_CLASS_DEFAULT */, 0x4 /* O_DP_AUTHENTICATE */, 0, authfd);
}
EXPORT int shm_open(const char *name, int oflag, ...) {
  va_list ap;
  va_start(ap, oflag);
  int mode = va_arg(ap, int);
  va_end(ap);
  return (int)ret(sys3(SYS_shm_open, name, oflag, mode));
}
EXPORT void *sem_open(const char *name, int oflag, ...) {
  int mode = 0;
  unsigned value = 0;
  if (oflag & O_CREAT) {
    va_list ap;
    va_start(ap, oflag);
    mode = va_arg(ap, int);
    value = va_arg(ap, unsigned);
    va_end(ap);
  }
  struct sys_ret r = sys4(SYS_sem_open, name, oflag, mode, value);
  if (r.err) {
    errno = r.err;
    return (void *)-1; /* SEM_FAILED */
  }
  return (void *)r.v;
}
/* unnamed POSIX semaphores do not exist on Darwin */
EXPORT int sem_init(void *sem, int pshared, unsigned value) {
  (void)sem; (void)pshared; (void)value;
  errno = ENOSYS;
  return -1;
}
EXPORT int sem_destroy(void *sem) {
  (void)sem;
  errno = ENOSYS;
  return -1;
}

EXPORT int fcntl(int fd, int cmd, ...) {
  va_list ap;
  va_start(ap, cmd);
  long arg = va_arg(ap, long);
  va_end(ap);
  return (int)ret(sys3(SYS_fcntl, fd, cmd, arg));
}
EXPORT int fcntl$NOCANCEL(int fd, int cmd, ...) {
  va_list ap;
  va_start(ap, cmd);
  long arg = va_arg(ap, long);
  va_end(ap);
  return (int)ret(sys3(SYS_fcntl_nocancel, fd, cmd, arg));
}
EXPORT int ioctl(int fd, unsigned long request, ...) {
  va_list ap;
  va_start(ap, request);
  void *arg = va_arg(ap, void *);
  va_end(ap);
  return (int)ret(sys3(SYS_ioctl, fd, request, arg));
}

EXPORT int kill(pid_t pid, int sig) { return (int)ret(sys3(SYS_kill, pid, sig, 1)); }

typedef uint32_t sigset_t;
/* a NULL mask is the empty set */
EXPORT int sigsuspend(const sigset_t *mask) { return (int)ret(sys1(SYS_sigsuspend, mask ? *mask : 0)); }
EXPORT int sigsuspend$NOCANCEL(const sigset_t *mask) {
  return (int)ret(sys1(SYS_sigsuspend_nocancel, mask ? *mask : 0));
}

/* as madvise: -1 and errno */
EXPORT int posix_madvise(void *addr, size_t len, int advice) {
  return (int)ret(sys3(SYS_madvise, addr, len, advice));
}

/* mmap checks what POSIX requires before the call, and asks the kernel for
 * the UNIX03 checks (an aligned offset) */
#define MAP_SHARED 0x1
#define MAP_PRIVATE 0x2
#define MAP_UNIX03 0x40000
EXPORT void *mmap(void *addr, size_t len, int prot, int flags, int fd, off_t off) {
  if (len == 0 || !(flags & (MAP_SHARED | MAP_PRIVATE))) {
    errno = EINVAL;
    return (void *)-1;
  }
  return (void *)ret(sys6(SYS_mmap, (long)addr, (long)len, prot, flags | MAP_UNIX03, fd, off));
}

/* the selectors interface (the older call is gone from the kernel) */
/* Syscall rejection is a development-kernel feature: a release kernel's
 * ENOTSUP leaves the process as it was, which the call reports as success
 * (as the Simulator's library does). A count past 32 bits is E2BIG. */
EXPORT int debug_syscall_reject_config(const void *selectors, size_t count, uint64_t flags) {
  if (count > 0xffffffffu) {
    errno = E2BIG;
    return -1;
  }
  struct sys_ret r = sys3(548, selectors, count, flags);
  if (r.err == ENOTSUP) return 0;
  return (int)ret(r);
}
EXPORT int debug_syscall_reject(const void *selectors, size_t count) {
  return debug_syscall_reject_config(selectors, count, 0);
}

EXPORT int pthread_getugid_np(uid_t *uid, gid_t *gid) { return (int)ret(sys2(286, uid, gid)); }
EXPORT int pthread_setugid_np(uid_t uid, gid_t gid) { return (int)ret(sys2(285, uid, gid)); }

EXPORT int clonefile(const char *src, const char *dst, uint32_t flags) {
  return (int)ret(sys5(SYS_clonefileat, AT_FDCWD, src, AT_FDCWD, dst, flags));
}
EXPORT int renamex_np(const char *from, const char *to, unsigned flags) {
  return (int)ret(sys5(SYS_renameatx_np, AT_FDCWD, from, AT_FDCWD, to, flags));
}

/* utimensat through setattrlistat: modification then access time */
struct attrlist { uint16_t bitmapcount, reserved; uint32_t commonattr, volattr, dirattr, fileattr, forkattr; };
#define UTIME_NOW (-1)
#define UTIME_OMIT (-2)
int __gettimeofday(struct timeval *, void *);
/* the attribute list and buffer for times[2] (access, modification); returns
 * the buffer's entry count, 0 when both are UTIME_OMIT, -1 on error */
static int times_attrs(const struct timespec times[2], struct attrlist *al, struct timespec buf[2]) {
  struct timespec now, t[2];
  struct timeval tv;
  if (__gettimeofday(&tv, NULL) != 0) return -1;
  now.tv_sec = tv.tv_sec;
  now.tv_nsec = (long)tv.tv_usec * 1000;
  t[0] = times ? times[0] : now;
  t[1] = times ? times[1] : now;
  sable_bzero(al, sizeof(*al));
  al->bitmapcount = 5;
  int n = 0;
  if (t[1].tv_nsec != UTIME_OMIT) {
    al->commonattr |= 0x00000400; /* ATTR_CMN_MODTIME */
    buf[n++] = t[1].tv_nsec == UTIME_NOW ? now : t[1];
  }
  if (t[0].tv_nsec != UTIME_OMIT) {
    al->commonattr |= 0x00001000; /* ATTR_CMN_ACCTIME */
    buf[n++] = t[0].tv_nsec == UTIME_NOW ? now : t[0];
  }
  return n;
}
EXPORT int utimensat(int fd, const char *path, const struct timespec times[2], int flags) {
  struct attrlist al;
  struct timespec buf[2];
  int n = times_attrs(times, &al, buf);
  if (n <= 0) return n;
  unsigned opts = (flags & 0x20) ? 0x1 : 0; /* AT_SYMLINK_NOFOLLOW -> FSOPT_NOFOLLOW */
  return (int)ret(sys6(SYS_setattrlistat, fd, (long)path, (long)&al, (long)buf, n * (long)sizeof(buf[0]), opts));
}
EXPORT int futimens(int fd, const struct timespec times[2]) {
  struct attrlist al;
  struct timespec buf[2];
  int n = times_attrs(times, &al, buf);
  if (n <= 0) return n;
  return (int)ret(sys5(229 /* fsetattrlist */, fd, &al, buf, n * (long)sizeof(buf[0]), 0));
}

/* select(2) on Darwin: fd sets are limited unless _DARWIN_UNLIMITED_SELECT */
EXPORT int __darwin_check_fd_set_overflow(int fd, const void *set, int unlimited) {
  (void)set;
  return fd >= 0 && (unlimited || fd < 1024);
}
EXPORT int __darwin_check_fd_set(int fd, const void *set) {
  return __darwin_check_fd_set_overflow(fd, set, 0);
}

EXPORT int csr_check(uint32_t mask) {
  return (int)ret(sys3(SYS_csrctl, 0 /* CSR_SYSCALL_CHECK */, &mask, sizeof(mask)));
}
EXPORT int csr_get_active_config(uint32_t *config) {
  return (int)ret(sys3(SYS_csrctl, 1 /* CSR_SYSCALL_GET_ACTIVE_CONFIG */, config, sizeof(*config)));
}

struct iopol { int scope, type, policy; };
EXPORT int getiopolicy_np(int type, int scope) {
  struct iopol p = {scope, type, 0};
  struct sys_ret r = sys2(SYS_iopolicysys, 1 /* IOPOL_CMD_GET */, &p);
  if (r.err) {
    errno = r.err;
    return -1;
  }
  return p.policy;
}
EXPORT int setiopolicy_np(int type, int scope, int policy) {
  struct iopol p = {scope, type, policy};
  return (int)ret(sys2(SYS_iopolicysys, 2 /* IOPOL_CMD_SET */, &p));
}

EXPORT int __carbon_delete(const char *path) { return (int)ret(sys1(226 /* delete */, path)); }

EXPORT int reboot_np(int howto, const char *msg) {
  (void)howto; (void)msg;
  errno = EPERM;
  return -1;
}

EXPORT int fs_snapshot_create(int dirfd, const char *name, uint32_t flags) {
  return (int)ret(sys6(SYS_fs_snapshot, 0x01, dirfd, (long)name, 0, 0, flags));
}
EXPORT int fs_snapshot_delete(int dirfd, const char *name, uint32_t flags) {
  return (int)ret(sys6(SYS_fs_snapshot, 0x02, dirfd, (long)name, 0, 0, flags));
}
/* snapshots are listed through getattrlistbulk */
EXPORT int fs_snapshot_list(int dirfd, struct attrlist *al, void *buf, size_t size, uint32_t flags) {
  if (flags) {
    errno = EINVAL;
    return -1;
  }
  return (int)ret(sys5(461 /* getattrlistbulk */, dirfd, al, buf, size, 0x40 /* FSOPT_LIST_SNAPSHOT */));
}

/* the kernel maps the kdebug typefilter once; this returns its address */
static void *volatile typefilter;
EXPORT void *kdebug_typefilter(void) {
  if (!typefilter) {
    uint64_t addr = 0, size = 0;
    if (sys2(177 /* kdebug_typefilter */, &addr, &size).err == 0 && addr) typefilter = (void *)(uintptr_t)addr;
  }
  return typefilter;
}

/* personas: Sable has none */
EXPORT int kpersona_find(const char *name, uid_t uid, uid_t *ids, size_t *count) {
  (void)name; (void)uid; (void)ids; (void)count;
  return (int)ret(sys6(SYS_persona, 5 /* PERSONA_OP_FIND */, 0, 0, 0, 0, 0));
}
EXPORT int kpersona_find_by_type(int type, uid_t *ids, size_t *count) {
  (void)type; (void)ids; (void)count;
  return (int)ret(sys6(SYS_persona, 7 /* PERSONA_OP_FIND_BY_TYPE */, 0, 0, 0, 0, 0));
}
EXPORT int kpersona_get(uid_t *id) {
  (void)id;
  return (int)ret(sys6(SYS_persona, 3 /* PERSONA_OP_GET */, 0, 0, 0, 0, 0));
}
EXPORT int kpersona_getpath(uid_t id, char *path) {
  (void)id; (void)path;
  return (int)ret(sys6(SYS_persona, 8 /* PERSONA_OP_GETPATH */, 0, 0, 0, 0, 0));
}
EXPORT int kpersona_info(uid_t id, void *info) {
  (void)id; (void)info;
  return (int)ret(sys6(SYS_persona, 4 /* PERSONA_OP_INFO */, 0, 0, 0, 0, 0));
}
EXPORT int kpersona_pidinfo(pid_t pid, void *info) {
  (void)pid; (void)info;
  return (int)ret(sys6(SYS_persona, 6 /* PERSONA_OP_PIDINFO */, 0, 0, 0, 0, 0));
}

/* abort/terminate with a reason: the kernel ends the process */
EXPORT NORETURN void abort_with_payload(uint32_t ns, uint64_t code, void *payload, uint32_t size,
                                        const char *reason, uint64_t flags) {
  sys6(SYS_abort_with_payload, ns, (long)code, (long)payload, size, (long)reason, (long)flags);
  __builtin_trap();
}
EXPORT NORETURN void abort_with_reason(uint32_t ns, uint64_t code, const char *reason, uint64_t flags) {
  abort_with_payload(ns, code, NULL, 0, reason, flags);
}
int terminate_with_payload(int, uint32_t, uint64_t, void *, uint32_t, const char *, uint64_t);
EXPORT int terminate_with_reason(int pid, uint32_t ns, uint64_t code, const char *reason, uint64_t flags) {
  return terminate_with_payload(pid, ns, code, NULL, 0, reason, flags);
}

/* ---- libproc ---- */

#define PROC_INFO_CALL_LISTPIDS 1
#define PROC_INFO_CALL_PIDINFO 2
#define PROC_INFO_CALL_PIDFDINFO 3
#define PROC_INFO_CALL_SETCONTROL 5
#define PROC_INFO_CALL_DIRTYCONTROL 8
#define PROC_INFO_CALL_PIDRUSAGE 9
#define PROC_PIDPATHINFO 11
#define PROC_PIDT_SHORTBSDINFO 13

static int proc_info(int call, int pid, int flavor, uint64_t arg, void *buf, int size) {
  return (int)ret(sys6(SYS_proc_info, call, pid, flavor, (long)arg, (long)buf, size));
}

EXPORT int proc_listpids(uint32_t type, uint32_t typeinfo, void *buf, int size) {
  int n = proc_info(PROC_INFO_CALL_LISTPIDS, (int)type, (int)typeinfo, 0, buf, size);
  return n < 0 ? 0 : n;
}
EXPORT int proc_listallpids(void *buf, int size) {
  int n = proc_listpids(1 /* PROC_ALL_PIDS */, 0, buf, size);
  return n / (int)sizeof(int);
}
EXPORT int proc_listpidspath(uint32_t type, uint32_t typeinfo, const char *path, uint32_t pathflags, void *buf,
                             int size) {
  (void)type; (void)typeinfo; (void)path; (void)pathflags; (void)buf; (void)size;
  errno = ENOTSUP;
  return -1;
}
EXPORT int proc_pidinfo(int pid, int flavor, uint64_t arg, void *buf, int size) {
  int n = proc_info(PROC_INFO_CALL_PIDINFO, pid, flavor, arg, buf, size);
  return n < 0 ? 0 : n;
}
EXPORT int proc_pidfdinfo(int pid, int fd, int flavor, void *buf, int size) {
  int n = proc_info(PROC_INFO_CALL_PIDFDINFO, pid, flavor, (uint64_t)fd, buf, size);
  return n < 0 ? 0 : n;
}
/* the short command name, from the process's BSD info (which needs the
 * same rights over the process as Apple's library asks for) */
EXPORT int proc_name(int pid, void *buf, uint32_t size) {
  unsigned char info[136]; /* struct proc_bsdinfo */
  if (proc_pidinfo(pid, 3 /* PROC_PIDTBSDINFO */, 0, info, sizeof(info)) != (int)sizeof(info)) return 0;
  const char *name = (const char *)info + 64; /* pbi_name, else pbi_comm */
  size_t cap = 32;
  if (!name[0]) {
    name = (const char *)info + 48;
    cap = 16;
  }
  size_t n = 0;
  while (n < cap && name[n]) n++;
  if (n >= size) n = size ? size - 1 : 0;
  sable_copy(buf, name, n);
  if (size) ((char *)buf)[n] = 0;
  return (int)n;
}
EXPORT int proc_pidpath(int pid, void *buf, uint32_t size) {
  if (proc_info(PROC_INFO_CALL_PIDINFO, pid, PROC_PIDPATHINFO, 0, buf, (int)size) < 0) return 0;
  return (int)sable_strlen(buf);
}
/* path buffers: at least MAXPATHLEN, at most PROC_PIDPATHINFO_MAXSIZE */
static int path_size_ok(uint32_t size) {
  if (size < 1024) {
    errno = ENOMEM;
    return 0;
  }
  if (size > 4096) {
    errno = EOVERFLOW;
    return 0;
  }
  return 1;
}
EXPORT int proc_pidpath_audittoken(void *token, void *buf, uint32_t size) {
  if (!path_size_ok(size)) return 0;
  int pid = ((int *)token)[5];
  if ((int)ret(sys6(SYS_proc_info_extended_id, PROC_INFO_CALL_PIDINFO, 0, pid, PROC_PIDPATHINFO, (long)buf, size)) < 0)
    return 0;
  return (int)sable_strlen(buf);
}
EXPORT int proc_pid_rusage(int pid, int flavor, void *buf) {
  return proc_info(PROC_INFO_CALL_PIDRUSAGE, pid, flavor, 0, buf, 0) < 0 ? -1 : 0;
}
EXPORT int proc_regionfilename(int pid, uint64_t addr, void *buf, uint32_t size) {
  if (size < 1024) {
    errno = ENOMEM;
    return 0;
  }
  struct { uint64_t addr, len; char path[1024]; } rp; /* struct proc_regionpath */
  if (proc_info(PROC_INFO_CALL_PIDINFO, pid, 31 /* PROC_PIDREGIONPATH */, addr, &rp, sizeof(rp)) < 0) return 0;
  size_t n = sable_strlen(rp.path);
  if (n >= size) n = size - 1;
  sable_copy(buf, rp.path, n);
  ((char *)buf)[n] = 0;
  return (int)n;
}
EXPORT int proc_set_dirty(pid_t pid, bool dirty) {
  return proc_info(PROC_INFO_CALL_DIRTYCONTROL, pid, 2 /* SET */, dirty, NULL, 0) < 0 ? errno : 0;
}
EXPORT int proc_get_dirty(pid_t pid, uint32_t *flags) {
  int r = proc_info(PROC_INFO_CALL_DIRTYCONTROL, pid, 3 /* GET */, 0, NULL, 0);
  if (r < 0) return errno;
  *flags = (uint32_t)r;
  return 0;
}
EXPORT int proc_track_dirty(pid_t pid, uint32_t flags) {
  return proc_info(PROC_INFO_CALL_DIRTYCONTROL, pid, 1 /* TRACK */, flags, NULL, 0) < 0 ? errno : 0;
}
EXPORT int proc_clear_dirty(pid_t pid, uint32_t flags) {
  return proc_info(PROC_INFO_CALL_DIRTYCONTROL, pid, 4 /* CLEAR */, flags, NULL, 0) < 0 ? errno : 0;
}
static int rlimit_control(pid_t pid, int flavor, void *arg) {
  return (int)ret(sys3(SYS_proc_rlimit_control, pid, flavor, arg));
}
EXPORT int proc_set_cpumon_params(pid_t pid, int percentage, int interval) {
  (void)percentage; (void)interval;
  return rlimit_control(pid, 2 /* RLIMIT_CPU_USAGE_MONITOR */, NULL);
}
EXPORT int proc_set_cpumon_params_fatal(pid_t pid, int percentage, int interval) {
  return proc_set_cpumon_params(pid, percentage, interval);
}
EXPORT int proc_get_cpumon_params(pid_t pid, int *percentage, int *interval) {
  (void)pid;
  *percentage = 0;
  *interval = 0;
  return 0;
}
EXPORT int proc_set_cpumon_defaults(pid_t pid) { return rlimit_control(pid, 2, NULL); }
EXPORT int proc_disable_cpumon(pid_t pid) { return rlimit_control(pid, 2, NULL); }
EXPORT int proc_set_wakemon_defaults(pid_t pid) { return rlimit_control(pid, 1 /* RLIMIT_WAKEUPS_MONITOR */, NULL); }
EXPORT int proc_disable_wakemon(pid_t pid) { return rlimit_control(pid, 1, NULL); }
EXPORT int proc_reset_footprint_interval(pid_t pid) {
  return proc_info(PROC_INFO_CALL_SETCONTROL, pid, 5, 0, NULL, 0) < 0 ? -1 : 0;
}
EXPORT int proc_setthread_cpupercent(uint8_t percentage, uint32_t ms_refill) {
  (void)percentage; (void)ms_refill;
  return (int)ret(sys6(SYS_process_policy, 1, 0, 0, 0, 0, 0));
}
EXPORT int proc_list_uptrs(pid_t pid, uint64_t *buf, uint32_t size) {
  int n = proc_info(PROC_INFO_CALL_PIDINFO, pid, 26 /* PROC_PIDLISTUPTRS */, 0, buf, (int)size);
  return n < 0 ? -1 : n / 8;
}

/* ---- posix_spawn ---- */

/* The attribute and file-action objects are this library's own: posix
 * spawning is not available under Sable's single-process kernel, so
 * posix_spawn reports the system call's error. They are allocated with
 * mmap so this library needs no allocator. */
struct spawnattr {
  short flags;
  uint32_t sigdefault, sigmask;
  int qos, binpref_count;
  int binpref[4];
  bool use_sec_transition_shims, use_sanitizers;
  unsigned char field[48][32]; /* the other attributes, raw (more.c) */
};
struct spawn_actions { int count; };

void *mmap(void *, size_t, int, int, int, off_t);
int munmap(void *, size_t);
static void *page_alloc(void) {
  void *p = mmap(NULL, PAGE16K, 3, 0x1002 /* MAP_ANON|MAP_PRIVATE */, -1, 0);
  return p == (void *)-1 ? NULL : p;
}

EXPORT int posix_spawnattr_init(void **attr) {
  void *p = page_alloc();
  if (!p) return ENOMEM;
  *attr = p;
  return 0;
}
EXPORT int posix_spawnattr_destroy(void **attr) {
  if (!attr || !*attr) return EINVAL;
  munmap(*attr, PAGE16K);
  *attr = NULL;
  return 0;
}
#define ATTR(a) ((struct spawnattr *)*(void **)(a))
EXPORT int posix_spawnattr_setflags(void **attr, short flags) {
  if (!attr || !*attr) return EINVAL;
  ATTR(attr)->flags = flags;
  return 0;
}
EXPORT int posix_spawnattr_setsigdefault(void **attr, const sigset_t *s) {
  if (!attr || !*attr) return EINVAL;
  ATTR(attr)->sigdefault = *s;
  return 0;
}
EXPORT int posix_spawnattr_setsigmask(void **attr, const sigset_t *s) {
  if (!attr || !*attr) return EINVAL;
  ATTR(attr)->sigmask = *s;
  return 0;
}
EXPORT int posix_spawnattr_setbinpref_np(void **attr, size_t count, int *pref, size_t *ocount) {
  if (!attr || !*attr) return EINVAL;
  size_t n = count > 4 ? 4 : count;
  for (size_t i = 0; i < n; i++) ATTR(attr)->binpref[i] = pref[i];
  ATTR(attr)->binpref_count = (int)n;
  if (ocount) *ocount = n;
  return 0;
}
EXPORT int posix_spawnattr_setarchpref_np(void **attr, size_t count, int *pref, int *subpref, size_t *ocount) {
  (void)subpref;
  return posix_spawnattr_setbinpref_np(attr, count, pref, ocount);
}
EXPORT int posix_spawnattr_setexceptionports_np(void **attr, uint32_t mask, mach_port_t port, int behavior,
                                                int flavor) {
  (void)mask; (void)port; (void)behavior; (void)flavor;
  return (attr && *attr) ? 0 : EINVAL;
}
EXPORT int posix_spawnattr_set_use_sec_transition_shims_np(void **attr, uint32_t flags) {
  if (!attr || !*attr) return EINVAL;
  ATTR(attr)->use_sec_transition_shims = flags != 0;
  return 0;
}
EXPORT int posix_spawnattr_set_use_sanitizers_np(void **attr, bool use) {
  if (!attr || !*attr) return EINVAL;
  ATTR(attr)->use_sanitizers = use;
  return 0;
}
/* get or set attribute `field` of n bytes (more.c's accessors) */
EXPORT int __sable_spawnattr_field(void **attr, int field, void *v, size_t n, bool get) {
  if (!attr || !*attr) return EINVAL;
  struct spawnattr *a = ATTR(attr);
  void *p;
  switch (field) {
  case 0: p = &a->flags; break;
  case 1: p = &a->sigdefault; break;
  case 2: p = &a->sigmask; break;
  case 45: p = &a->qos; break;
  case 43: { /* binpref: count, then up to 4 */
    if (!get) return EINVAL;
    int *o = v;
    o[0] = a->binpref_count;
    for (int i = 0; i < 4; i++) o[1 + i] = a->binpref[i];
    return 0;
  }
  default:
    if (field < 0 || field >= 48 || n > 32) return EINVAL;
    p = a->field[field];
  }
  if (!v) return 0;
  if (get) sable_copy(v, p, n);
  else sable_copy(p, v, n);
  return 0;
}
/* set by libpthread's posix_spawnattr_set_qos_class_np */
EXPORT int __sable_spawnattr_set_qos(void **attr, int qos) {
  if (!attr || !*attr) return EINVAL;
  ATTR(attr)->qos = qos;
  return 0;
}

EXPORT int posix_spawn_file_actions_init(void **fa) {
  void *p = page_alloc();
  if (!p) return ENOMEM;
  *fa = p;
  return 0;
}
EXPORT int posix_spawn_file_actions_destroy(void **fa) {
  if (!fa || !*fa) return EINVAL;
  munmap(*fa, PAGE16K);
  *fa = NULL;
  return 0;
}
static int add_action(void **fa) {
  if (!fa || !*fa) return EINVAL;
  ((struct spawn_actions *)*fa)->count++;
  return 0;
}
EXPORT int posix_spawn_file_actions_addclose(void **fa, int fd) { (void)fd; return add_action(fa); }
EXPORT int posix_spawn_file_actions_adddup2(void **fa, int fd, int newfd) { (void)fd; (void)newfd; return add_action(fa); }
EXPORT int posix_spawn_file_actions_addopen(void **fa, int fd, const char *path, int flags, mode_t mode) {
  (void)fd; (void)path; (void)flags; (void)mode;
  return add_action(fa);
}
EXPORT int posix_spawn_file_actions_addchdir_np(void **fa, const char *path) { (void)path; return add_action(fa); }
EXPORT int posix_spawn_file_actions_addfchdir_np(void **fa, int fd) { (void)fd; return add_action(fa); }
EXPORT int posix_spawn_file_actions_addchdir(void **fa, const char *path) { (void)path; return add_action(fa); }
EXPORT int posix_spawn_file_actions_addfchdir(void **fa, int fd) { (void)fd; return add_action(fa); }

EXPORT int posix_spawn(pid_t *pid, const char *path, void **fa, void **attr, char *const argv[], char *const envp[]) {
  (void)fa; (void)attr;
  return ret_err(sys5(SYS_posix_spawn, pid, path, 0, argv, envp));
}

/* ---- statfs_ext and friends ---- */

int statfs(const char *, void *);
int fstatfs(int, void *);
EXPORT int statfs_ext(const char *path, void *buf, int flags) { (void)flags; return statfs(path, buf); }
EXPORT int fstatfs_ext(int fd, void *buf, int flags) { (void)flags; return fstatfs(fd, buf); }

/* ---- work intervals (no scheduler support for them in Sable) ---- */

/* A work interval handle, as Apple's: the kernel's id, the create flags and,
 * for joinable intervals, the port. UIKit allocates instances on it when a
 * scroll view starts dragging; a NULL handle crashed there. */
struct work_interval_s {
  uint64_t thread_id, id;
  uint32_t flags;
  mach_port_t port;
};
EXPORT int work_interval_create(void **interval, uint32_t flags) {
  /* struct work_interval_create_params { u64 id; u32 port; u32 create_flags; } */
  struct { uint64_t id; uint32_t port, flags; } params = {0, 0, flags};
  int r = (int)ret(sys4(SYS_work_interval_ctl, 5 /* WORK_INTERVAL_OPERATION_CREATE2 */, 0, &params, sizeof(params)));
  if (r != 0) return r;
  struct work_interval_s *h = page_alloc();
  if (!h) {
    errno = ENOMEM;
    return -1;
  }
  h->id = params.id;
  h->flags = flags;
  h->port = params.port;
  *interval = h;
  return 0;
}
EXPORT int work_interval_destroy(void *interval) {
  if (!interval) {
    errno = EINVAL;
    return -1;
  }
  munmap(interval, PAGE16K);
  return 0;
}
EXPORT int work_interval_copy_port(void *interval, mach_port_t *port) {
  struct work_interval_s *h = interval;
  if (!h || !h->port) {
    errno = EINVAL;
    return -1;
  }
  *port = h->port;
  return 0;
}
EXPORT int work_interval_join(void *interval) { (void)interval; errno = EINVAL; return -1; }
EXPORT int work_interval_join_port(mach_port_t port) {
  return (int)ret(sys4(SYS_work_interval_ctl, 6 /* JOIN */, port, 0, 0));
}
EXPORT int work_interval_leave(void) {
  return (int)ret(sys4(SYS_work_interval_ctl, 6, 0, 0, 0));
}
EXPORT int work_interval_instance_start(void *i) {
  (void)*(volatile const char *)i;
  return 0; /* a scheduler hint: accepted */
}
EXPORT int work_interval_instance_update(void *i) {
  (void)*(volatile const char *)i;
  return 0;
}
EXPORT int work_interval_instance_finish(void *i) {
  (void)*(volatile const char *)i;
  return 0;
}

/* ---- Skywalk channels: not available ---- */

EXPORT void *os_channel_attr_create(void) { return NULL; }
EXPORT void os_channel_attr_destroy(void *a) { (void)a; }
EXPORT int os_channel_attr_get(void *a, int t, uint64_t *v) { (void)a; (void)t; (void)v; errno = ENOTSUP; return -1; }
EXPORT int os_channel_attr_set(void *a, int t, uint64_t v) { (void)a; (void)t; (void)v; errno = ENOTSUP; return -1; }
EXPORT void *os_channel_create_extended(const void *uuid, uint32_t port, int dir, int ring, void *attr) {
  (void)uuid; (void)port; (void)dir; (void)ring; (void)attr;
  errno = ENOTSUP;
  return NULL;
}
EXPORT int os_channel_get_fd(void *c) { (void)c; return -1; }
EXPORT int os_channel_read_attr(void *c, void *a) { (void)c; (void)a; errno = ENOTSUP; return -1; }
EXPORT void *os_channel_rx_ring(void *c, uint32_t i) { (void)c; (void)i; return NULL; }
EXPORT void *os_channel_tx_ring(void *c, uint32_t i) { (void)c; (void)i; return NULL; }
EXPORT uint32_t os_channel_ring_id(void *c, int t) { (void)c; (void)t; return 0; }
EXPORT void *os_channel_get_next_slot(void *r, void *s, void *p) { (void)r; (void)s; (void)p; return NULL; }
EXPORT int os_channel_advance_slot(void *r, void *s) { (void)r; (void)s; errno = ENOTSUP; return -1; }
EXPORT void os_channel_set_slot_properties(void *r, void *s, void *p) { (void)r; (void)s; (void)p; }
EXPORT int os_channel_sync(void *c, int m) { (void)c; (void)m; errno = ENOTSUP; return -1; }

/* ---- variadic System V IPC entry points ---- */

EXPORT int msgsys(int which, ...) {
  va_list ap;
  va_start(ap, which);
  long a = va_arg(ap, long), b = va_arg(ap, long), c = va_arg(ap, long), d = va_arg(ap, long);
  va_end(ap);
  return (int)ret(sys5(252, which, a, b, c, d));
}
EXPORT int semsys(int which, ...) {
  va_list ap;
  va_start(ap, which);
  long a = va_arg(ap, long), b = va_arg(ap, long), c = va_arg(ap, long), d = va_arg(ap, long);
  va_end(ap);
  return (int)ret(sys5(251, which, a, b, c, d));
}
EXPORT int shmsys(int which, ...) {
  va_list ap;
  va_start(ap, which);
  long a = va_arg(ap, long), b = va_arg(ap, long), c = va_arg(ap, long);
  va_end(ap);
  return (int)ret(sys4(253, which, a, b, c));
}
EXPORT int semctl(int id, int num, int cmd, ...) {
  va_list ap;
  va_start(ap, cmd);
  long arg = va_arg(ap, long);
  va_end(ap);
  return (int)ret(sys4(254, id, num, cmd, arg));
}
EXPORT int openat_dprotected_np(int fd, const char *path, int flags, int cls, int dpflags, ...) {
  va_list ap;
  va_start(ap, dpflags);
  int mode = mode_arg(flags, ap);
  va_end(ap);
  return (int)dprotected7(fd, path, flags, cls, dpflags, mode, -1 /* AUTH_OPEN_NOAUTHFD */);
}
