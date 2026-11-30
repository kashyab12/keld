/* libsystem_kernel: errno, initialization, exported data, time. */
#include "sable_libsystem.h"

/* ---- errno ---- */

static int main_errno;

/* The thread's errno lives in its pthread (TSD slot 1 points at it); before
 * libpthread sets that up, and on threads it did not create, the process
 * global is used. */
EXPORT int *__error(void) {
  int *p = (int *)tsd_get(TSD_ERRNO);
  return p ? p : &main_errno;
}

/* Syscall stubs branch here when the carry flag reports an error. A
 * cancellation point (any call but the _nocancel ones) that the kernel
 * interrupted gives libpthread the chance to act on a pending cancel. */
static void (*cancel_hook)(int);
EXPORT void __sable_set_cancel_hook(void (*hook)(int)) { cancel_hook = hook; }
HIDDEN long __sable_cerror_nocancel(long e) {
  *__error() = (int)e;
  return -1;
}
HIDDEN long __sable_cerror(long e) {
  if (e == EINTR && cancel_hook) cancel_hook((int)e);
  return __sable_cerror_nocancel(e);
}

/* ---- data the runtime reads directly ---- */

EXPORT const NDR_record_t NDR_record = {0, 0, 0, 0, 1, 0, 0, 0};
EXPORT mach_port_t mach_task_self_ = 0;
EXPORT mach_port_t bootstrap_port = 0;
EXPORT vm_size_t vm_page_size = PAGE16K;
EXPORT vm_size_t vm_page_mask = PAGE16K - 1;
EXPORT int vm_page_shift = 14;
EXPORT vm_size_t vm_kernel_page_size = PAGE16K;
EXPORT vm_size_t vm_kernel_page_mask = PAGE16K - 1;
EXPORT int vm_kernel_page_shift = 14;
/* libmalloc's stack logging hook, called on every system call when set */
EXPORT void *__syscall_logger = 0;

/* os_alloc_once slots (os/alloc_once_private.h): {once, ptr} per key; the
 * inline fast path in client libraries reads them directly. */
struct alloc_once_slot { long once; void *ptr; };
EXPORT struct alloc_once_slot _os_alloc_once_table[128];

/* ---- initialization (called first by libSystem's initializer) ---- */

kern_return_t task_get_special_port(mach_port_t, int, mach_port_t *);

EXPORT void __libkernel_init(const void *funcs, const char *envp[],
                             const char *apple[], const void *vars) {
  (void)funcs; (void)envp; (void)apple; (void)vars;
  mach_task_self_ = (mach_port_t)trap(TRAP_task_self, 0);
  unsigned shift = *(volatile uint8_t *)COMMPAGE_USER_PAGE_SHIFT_64;
  if (shift >= 12 && shift <= 16) {
    vm_page_shift = (int)shift;
    vm_page_size = 1ul << shift;
    vm_page_mask = vm_page_size - 1;
  }
  shift = *(volatile uint8_t *)COMMPAGE_KERNEL_PAGE_SHIFT;
  if (shift >= 12 && shift <= 16) {
    vm_kernel_page_shift = (int)shift;
    vm_kernel_page_size = 1ul << shift;
    vm_kernel_page_mask = vm_kernel_page_size - 1;
  }
}
EXPORT void __libkernel_init_late(const void *funcs) { (void)funcs; }
EXPORT void __libkernel_init_after_boot_tasks(const void *funcs) { (void)funcs; }

/* After fork the child has a new task port and no reply port. */
EXPORT void _mach_fork_child(void) {
  mach_task_self_ = (mach_port_t)trap(TRAP_task_self, 0);
  tsd_set(TSD_MIG_REPLY, 0);
  (void)task_get_special_port(mach_task_self_, 4, &bootstrap_port);
}

EXPORT mach_port_t mach_host_self(void) { return (mach_port_t)trap(TRAP_host_self, 0); }
EXPORT mach_port_t mach_thread_self(void) { return (mach_port_t)trap(TRAP_thread_self, 0); }
EXPORT mach_port_t mach_task_self(void) { return mach_task_self_; }

/* ---- process id, cached until fork ---- */

/* named like Apple's: Sable's fork server (darwin/zygote.rs) finds it by
 * name and clears it in each forked launch */
EXPORT volatile pid_t _current_pid;
pid_t __getpid(void);
EXPORT pid_t getpid(void) {
  pid_t p = _current_pid;
  if (likely(p > 0)) return p;
  p = __getpid();
  if (p > 0) _current_pid = p;
  return p;
}
/* pid_t __fork(void): x1 is 1 in the child */
EXPORT pid_t __fork(void) {
  struct sys_ret r = sys0(2);
  if (r.err) {
    errno = r.err;
    return -1;
  }
  if (r.v1) {
    _current_pid = 0;
    return 0;
  }
  return (pid_t)r.v;
}

/* ---- time ---- */

/* the timebase never changes: ask the kernel once */
struct timebase { uint32_t numer, denom; };
static struct timebase timebase;
EXPORT kern_return_t mach_timebase_info(struct timebase *tb) {
  if (unlikely(!timebase.denom)) {
    struct timebase t;
    kern_return_t kr = trap(89, &t);
    if (kr) return kr;
    timebase = t;
  }
  *tb = timebase;
  return KERN_SUCCESS;
}

/* The commpage says how user space reads the clock (byte 0x090): 0 through
 * the kernel, 1 CNTVCT_EL0 after an ISB, 2 CNTVCTSS_EL0, 3 Apple's own
 * self-synchronizing counter. Absolute time adds the offset at 0x088 (read
 * until stable); continuous time, when the hardware clock keeps counting
 * through sleep (byte 0x091), adds the offset at 0x0A8. */
static inline uint64_t counter(uint8_t type) {
  uint64_t v;
  if (type == 2) {
    __asm__ volatile("mrs %0, S3_3_C14_C0_6" : "=r"(v)); /* CNTVCTSS_EL0 */
  } else if (type == 3) {
    __asm__ volatile("mrs %0, S3_4_C15_C10_6" : "=r"(v));
  } else {
    __asm__ volatile("isb\n\tmrs %0, cntvct_el0" : "=r"(v));
  }
  return v;
}
#define TB_TYPE (*(volatile uint8_t *)COMMPAGE_USER_TIMEBASE)

EXPORT uint64_t mach_absolute_time_kernel(void) { return (uint64_t)trap8(-3, 0, 0, 0, 0, 0, 0, 0, 0); }
EXPORT uint64_t mach_continuous_time_kernel(void) { return (uint64_t)trap8(-4, 0, 0, 0, 0, 0, 0, 0, 0); }

EXPORT uint64_t mach_absolute_time(void) {
  uint8_t type = TB_TYPE;
  if (unlikely(type == 0)) return mach_absolute_time_kernel();
  volatile uint64_t *off = (volatile uint64_t *)COMMPAGE_TIMEBASE_OFFSET;
  for (;;) {
    uint64_t o = *off, c = counter(type);
    if (o == *off) return c + o;
  }
}
EXPORT uint64_t mach_approximate_time(void) {
  if (*(volatile uint8_t *)COMMPAGE_APPROX_TIME_SUPPORTED) return *(volatile uint64_t *)COMMPAGE_APPROX_TIME;
  return mach_absolute_time();
}
EXPORT uint64_t mach_continuous_time(void) {
  if (unlikely(!*(volatile uint8_t *)COMMPAGE_CONT_HWCLOCK)) return mach_continuous_time_kernel();
  return counter(TB_TYPE) + *(volatile uint64_t *)COMMPAGE_CONT_HW_TIMEBASE;
}
EXPORT uint64_t mach_continuous_approximate_time(void) {
  uint64_t base = *(volatile uint64_t *)COMMPAGE_CONT_TIMEBASE;
  return base + mach_approximate_time();
}
EXPORT uint64_t mach_boottime_usec(void) { return *(volatile uint64_t *)COMMPAGE_BOOTTIME_USEC; }

int __gettimeofday(struct timeval *, void *);
EXPORT kern_return_t mach_get_times(uint64_t *absolute, uint64_t *continuous,
                                    struct timespec *tp) {
  if (absolute) *absolute = mach_absolute_time();
  if (continuous) *continuous = mach_continuous_time();
  if (tp) {
    struct timeval tv;
    if (__gettimeofday(&tv, NULL) != 0) return KERN_FAILURE;
    tp->tv_sec = tv.tv_sec;
    tp->tv_nsec = (long)tv.tv_usec * 1000;
  }
  return KERN_SUCCESS;
}

/* The commpage has no gettimeofday data here; callers fall back to the
 * system call when this reports failure. */
/* The time of day from the commpage's timestamp (0x120: tick, seconds,
 * 64-bit fraction of a second, fraction per tick, ticks per second): 1 when
 * the kernel has not published one or it is over a second old, so the caller
 * makes the system call. */
uint64_t mach_absolute_time(void);
EXPORT int __commpage_gettimeofday(struct timeval *tv) {
  volatile uint64_t *d = (volatile uint64_t *)(COMMPAGE_BASE + 0x120);
  for (;;) {
    uint64_t tick = d[0], sec = d[1], frac = d[2], scale = d[3], per_sec = d[4];
    if (!tick) return 1;
    uint64_t delta = mach_absolute_time() - tick;
    if (delta >= per_sec) return 1;
    if (d[0] != tick) continue; /* updated meanwhile */
    uint64_t f = frac + delta * scale;
    if (f < frac) sec++;
    tv->tv_sec = (long)sec;
    tv->tv_usec = (int)(((f >> 32) * 1000000ull) >> 32);
    return 0;
  }
}

EXPORT uint64_t _get_cpu_capabilities(void) {
  return *(volatile uint64_t *)COMMPAGE_CPU_CAPABILITIES64;
}

/* No kdebug tracing under Sable: everything reports disabled. */
EXPORT bool kdebug_is_enabled(uint32_t code) { (void)code; return false; }
EXPORT int kdebug_trace(uint32_t code, uint64_t a, uint64_t b, uint64_t c, uint64_t d) {
  (void)code; (void)a; (void)b; (void)c; (void)d;
  return 0;
}
EXPORT uint64_t kdebug_trace_string(uint32_t code, uint64_t id, const char *s) {
  (void)code; (void)id; (void)s;
  return 0;
}
EXPORT int kdebug_using_continuous_time(void) { return 0; }

/* ---- reporting calls this library does not implement ---- */

int write(int, const void *, size_t);
EXPORT void __sable_unimplemented(const char *name) {
  static const char pre[] = "sable libsystem: ";
  static const char post[] = " is not implemented\n";
  char buf[160];
  size_t n = 0;
  for (size_t i = 0; pre[i]; i++) buf[n++] = pre[i];
  for (size_t i = 0; name[i] && n < sizeof(buf) - sizeof(post); i++) buf[n++] = name[i];
  for (size_t i = 0; post[i]; i++) buf[n++] = post[i];
  sys3(SYS_write, 2, buf, n);
}
