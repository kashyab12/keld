/*
 * Sable's libsystem_kernel, libsystem_platform and libsystem_pthread:
 * shared definitions. Original code, MIT licensed (see LICENSE). Only ABI
 * facts (syscall numbers, structure sizes, constants from public headers)
 * are taken from Darwin; no Apple source is copied.
 *
 * Built freestanding for arm64-apple-ios-simulator with clang and lld.
 */
#ifndef SABLE_LIBSYSTEM_H
#define SABLE_LIBSYSTEM_H

typedef signed char int8_t;
typedef unsigned char uint8_t;
typedef short int16_t;
typedef unsigned short uint16_t;
typedef int int32_t;
typedef unsigned int uint32_t;
typedef long long int64_t;
typedef unsigned long long uint64_t;
typedef unsigned long uintptr_t;
typedef long intptr_t;
typedef unsigned long size_t;
typedef long ssize_t;
typedef long long off_t;
typedef unsigned short mode_t;
typedef int pid_t;
typedef unsigned int uid_t;
typedef unsigned int gid_t;
typedef unsigned int useconds_t;
typedef long time_t;
typedef int boolean_t;
typedef _Bool bool;
#define true 1
#define false 0
#define NULL ((void *)0)
typedef __builtin_va_list va_list;
#define va_start(ap, last) __builtin_va_start(ap, last)
#define va_arg(ap, t) __builtin_va_arg(ap, t)
#define va_end(ap) __builtin_va_end(ap)

typedef unsigned int natural_t;
typedef int integer_t;
typedef int kern_return_t;
typedef natural_t mach_port_name_t;
typedef natural_t mach_port_t;
typedef natural_t mach_msg_bits_t;
typedef natural_t mach_msg_size_t;
typedef integer_t mach_msg_id_t;
typedef integer_t mach_msg_option_t;
typedef natural_t mach_msg_timeout_t;
typedef kern_return_t mach_msg_return_t;
typedef natural_t mach_port_right_t;
typedef integer_t mach_port_delta_t;
typedef natural_t mach_msg_type_name_t;
typedef natural_t mach_msg_type_number_t;
typedef uint64_t mach_vm_address_t;
typedef uint64_t mach_vm_size_t;
typedef uint64_t mach_vm_offset_t;
typedef uintptr_t vm_address_t;
typedef uintptr_t vm_size_t;
typedef uintptr_t vm_offset_t;
typedef int vm_prot_t;
typedef unsigned int vm_inherit_t;
typedef int *host_info_t;
typedef int *task_info_t;
typedef int *thread_info_t;

#define EXPORT __attribute__((visibility("default"), used))
#define HIDDEN __attribute__((visibility("hidden")))
#define NORETURN __attribute__((noreturn))
#define likely(x) __builtin_expect(!!(x), 1)
#define unlikely(x) __builtin_expect(!!(x), 0)

/* errno values (sys/errno.h) */
enum {
  EPERM = 1, ENOENT = 2, ESRCH = 3, EINTR = 4, EIO = 5, E2BIG = 7, EBADF = 9,
  EDEADLK = 11, ENOMEM = 12, EACCES = 13, EFAULT = 14, EBUSY = 16, EEXIST = 17,
  EINVAL = 22, ENFILE = 23, ERANGE = 34, EAGAIN = 35, ENOTSUP = 45,
  ETIMEDOUT = 60, ENAMETOOLONG = 63, ENOSYS = 78, EOVERFLOW = 84,
  EOWNERDEAD = 105,
};

/* kern_return_t */
enum {
  KERN_SUCCESS = 0, KERN_INVALID_ADDRESS = 1, KERN_PROTECTION_FAILURE = 2,
  KERN_NO_SPACE = 3, KERN_INVALID_ARGUMENT = 4, KERN_FAILURE = 5,
  KERN_RESOURCE_SHORTAGE = 6, KERN_ABORTED = 14, KERN_INVALID_NAME = 15,
  KERN_INVALID_TASK = 16, KERN_INVALID_RIGHT = 17, KERN_INVALID_VALUE = 18,
  KERN_INVALID_CAPABILITY = 20, KERN_OPERATION_TIMED_OUT = 49,
  KERN_NOT_SUPPORTED = 46,
};
#define MIG_TYPE_ERROR (-300)
#define MIG_REPLY_MISMATCH (-301)
#define MIG_REMOTE_ERROR (-302)
#define MIG_BAD_ID (-303)
#define MIG_BAD_ARGUMENTS (-304)
#define MIG_NO_REPLY (-305)
#define MIG_EXCEPTION (-306)
#define MIG_ARRAY_TOO_LARGE (-307)
#define MIG_SERVER_DIED (-308)

/* Mach messages (mach/message.h) */
typedef struct {
  mach_msg_bits_t msgh_bits;
  mach_msg_size_t msgh_size;
  mach_port_t msgh_remote_port;
  mach_port_t msgh_local_port;
  mach_port_name_t msgh_voucher_port;
  mach_msg_id_t msgh_id;
} mach_msg_header_t;
typedef struct { mach_msg_size_t msgh_descriptor_count; } mach_msg_body_t;
typedef struct {
  unsigned char mig_vers, if_vers, reserved1, mig_encoding;
  unsigned char int_rep, char_rep, float_rep, reserved2;
} NDR_record_t;
typedef struct {
  mach_port_t name;
  mach_msg_size_t pad1;
  unsigned int pad2 : 16, disposition : 8, type : 8;
} mach_msg_port_descriptor_t;
typedef struct {
  uint64_t address;
  unsigned int deallocate : 8, copy : 8, pad1 : 8, type : 8;
  mach_msg_size_t size;
} __attribute__((packed, aligned(4))) mach_msg_ool_descriptor_t;
typedef struct {
  uint64_t address;
  unsigned int deallocate : 8, copy : 8, disposition : 8, type : 8;
  mach_msg_size_t count;
} __attribute__((packed, aligned(4))) mach_msg_ool_ports_descriptor_t;
typedef struct {
  mach_msg_header_t Head;
  NDR_record_t NDR;
  kern_return_t RetCode;
} mig_reply_error_t;

#define MACH_MSGH_BITS_REMOTE_MASK 0x0000001f
#define MACH_MSGH_BITS_LOCAL_MASK 0x00001f00
#define MACH_MSGH_BITS_VOUCHER_MASK 0x001f0000
#define MACH_MSGH_BITS_COMPLEX 0x80000000u
#define MACH_MSGH_BITS(r, l) ((r) | ((l) << 8))
#define MACH_MSGH_BITS_REMOTE(b) ((b) & MACH_MSGH_BITS_REMOTE_MASK)
#define MACH_MSGH_BITS_LOCAL(b) (((b) & MACH_MSGH_BITS_LOCAL_MASK) >> 8)
#define MACH_MSGH_BITS_VOUCHER(b) (((b) & MACH_MSGH_BITS_VOUCHER_MASK) >> 16)
#define MACH_MSG_TYPE_MOVE_RECEIVE 16
#define MACH_MSG_TYPE_MOVE_SEND 17
#define MACH_MSG_TYPE_MOVE_SEND_ONCE 18
#define MACH_MSG_TYPE_COPY_SEND 19
#define MACH_MSG_TYPE_MAKE_SEND 20
#define MACH_MSG_TYPE_MAKE_SEND_ONCE 21
#define MACH_MSG_TYPE_PORT_RECEIVE MACH_MSG_TYPE_MOVE_RECEIVE
#define MACH_MSG_TYPE_PORT_SEND MACH_MSG_TYPE_MOVE_SEND
#define MACH_MSG_TYPE_PORT_SEND_ONCE MACH_MSG_TYPE_MOVE_SEND_ONCE
#define MACH_MSG_PORT_DESCRIPTOR 0
#define MACH_MSG_OOL_DESCRIPTOR 1
#define MACH_MSG_OOL_PORTS_DESCRIPTOR 2
#define MACH_MSG_OOL_VOLATILE_DESCRIPTOR 3
#define MACH_MSG_GUARDED_PORT_DESCRIPTOR 4
#define MACH_SEND_MSG 0x00000001
#define MACH_RCV_MSG 0x00000002
#define MACH_RCV_LARGE 0x00000004
#define MACH_SEND_TIMEOUT 0x00000010
#define MACH_SEND_INTERRUPT 0x00000040
#define MACH_RCV_TIMEOUT 0x00000100
#define MACH_RCV_INTERRUPT 0x00000400
#define MACH_RCV_SYNC_WAIT 0x00004000
#define MACH_MSG_SUCCESS 0
#define MACH_SEND_INTERRUPTED 0x10000007
#define MACH_SEND_INVALID_DEST 0x10000003
#define MACH_SEND_TIMED_OUT 0x10000004
#define MACH_RCV_INTERRUPTED 0x10004005
#define MACH_RCV_TIMED_OUT 0x10004003
#define MACH_RCV_TOO_LARGE 0x10004004
#define MACH_RCV_PORT_DIED 0x10004009
#define MACH_RCV_INVALID_NAME 0x10004002
#define MACH_PORT_NULL 0u
#define MACH_PORT_DEAD (~0u)
#define MACH_PORT_VALID(n) ((n) != MACH_PORT_NULL && (n) != MACH_PORT_DEAD)
#define MACH_PORT_RIGHT_SEND 0
#define MACH_PORT_RIGHT_RECEIVE 1
#define MACH_PORT_RIGHT_SEND_ONCE 2
#define MACH_PORT_RIGHT_PORT_SET 3
#define MACH_MSG_TIMEOUT_NONE 0
#define MAX_TRAILER_SIZE 68

/* Thread-specific data: TPIDRRO_EL0 points at the thread's TSD array (Sable
 * rewrites the instruction to read TPIDR_EL0). Slot numbers are the ones the
 * runtime's libraries use directly. */
#define TSD_SELF 0
#define TSD_ERRNO 1
#define TSD_MIG_REPLY 2
#define TSD_MACH_THREAD_SELF 3
#define TSD_QOS 4
#define TSD_RETURN_TO_KERNEL 5
#define TSD_PTR_MUNGE 7
#define TSD_MACH_SPECIAL_REPLY 8
#define TSD_SEMAPHORE_CACHE 9

static inline void **sable_tsd(void) {
  uintptr_t p;
  __asm__ volatile("mrs %0, tpidrro_el0" : "=r"(p));
  return (void **)(p & ~(uintptr_t)7);
}
static inline void *tsd_get(int slot) { return sable_tsd()[slot]; }
static inline void tsd_set(int slot, void *v) { sable_tsd()[slot] = v; }

/* Raw system calls. BSD calls report errors with the carry flag set and the
 * errno value in x0; Mach traps return a kern_return_t in x0. */
struct sys_ret { long v, v1; int err; };

static inline struct sys_ret sys6(long n, long a0, long a1, long a2, long a3,
                                  long a4, long a5) {
  register long x0 __asm__("x0") = a0;
  register long x1 __asm__("x1") = a1;
  register long x2 __asm__("x2") = a2;
  register long x3 __asm__("x3") = a3;
  register long x4 __asm__("x4") = a4;
  register long x5 __asm__("x5") = a5;
  register long x16 __asm__("x16") = n;
  long cs;
  __asm__ volatile("svc #0x80\n\tcset %[cs], cs"
                   : "+r"(x0), "+r"(x1), [cs] "=r"(cs)
                   : "r"(x2), "r"(x3), "r"(x4), "r"(x5), "r"(x16)
                   : "memory", "cc");
  struct sys_ret r = {x0, x1, cs ? (int)x0 : 0};
  return r;
}
#define SYS(n, ...) sys_n(n, __VA_ARGS__)
static inline struct sys_ret sys_n_(long n, long a0, long a1, long a2,
                                    long a3, long a4, long a5) {
  return sys6(n, a0, a1, a2, a3, a4, a5);
}
#define sys0(n) sys6(n, 0, 0, 0, 0, 0, 0)
#define sys1(n, a) sys6(n, (long)(a), 0, 0, 0, 0, 0)
#define sys2(n, a, b) sys6(n, (long)(a), (long)(b), 0, 0, 0, 0)
#define sys3(n, a, b, c) sys6(n, (long)(a), (long)(b), (long)(c), 0, 0, 0)
#define sys4(n, a, b, c, d) sys6(n, (long)(a), (long)(b), (long)(c), (long)(d), 0, 0)
#define sys5(n, a, b, c, d, e) sys6(n, (long)(a), (long)(b), (long)(c), (long)(d), (long)(e), 0)

static inline long trap8(long n, long a0, long a1, long a2, long a3, long a4,
                         long a5, long a6, long a7) {
  register long x0 __asm__("x0") = a0;
  register long x1 __asm__("x1") = a1;
  register long x2 __asm__("x2") = a2;
  register long x3 __asm__("x3") = a3;
  register long x4 __asm__("x4") = a4;
  register long x5 __asm__("x5") = a5;
  register long x6 __asm__("x6") = a6;
  register long x7 __asm__("x7") = a7;
  register long x16 __asm__("x16") = n;
  __asm__ volatile("svc #0x80"
                   : "+r"(x0), "+r"(x1)
                   : "r"(x2), "r"(x3), "r"(x4), "r"(x5), "r"(x6), "r"(x7), "r"(x16)
                   : "memory", "cc");
  return x0;
}
#define trap(n, ...) trap_args(n, __VA_ARGS__, 0, 0, 0, 0, 0, 0, 0, 0)
#define trap_args(n, a, b, c, d, e, f, g, h, ...) \
  ((kern_return_t)trap8(-(n), (long)(a), (long)(b), (long)(c), (long)(d), (long)(e), (long)(f), (long)(g), (long)(h)))

/* BSD numbers used by the C code (bsd/kern/syscalls.master) */
enum {
  SYS_exit = 1, SYS_write = 4, SYS_open = 5, SYS_close = 6, SYS_kill = 37,
  SYS_pipe = 42, SYS_sigaction = 46, SYS_sigprocmask = 48, SYS_ioctl = 54,
  SYS_munmap = 73, SYS_mprotect = 74, SYS_madvise = 75, SYS_fcntl = 92,
  SYS_sigsuspend = 111, SYS_gettimeofday = 116, SYS_sigreturn = 184,
  SYS_mmap = 197, SYS_sysctl = 202, SYS_open_dprotected_np = 216,
  SYS_posix_spawn = 244, SYS_shm_open = 266, SYS_sem_open = 268,
  SYS_iopolicysys = 322, SYS_process_policy = 323, SYS_pthread_kill = 328,
  SYS_pthread_sigmask = 329, SYS_disable_threadsignal = 331,
  SYS_pthread_markcancel = 332, SYS_pthread_canceled = 333,
  SYS_proc_info = 336, SYS_pthread_fchdir = 349, SYS_bsdthread_create = 360,
  SYS_bsdthread_terminate = 361, SYS_bsdthread_register = 366,
  SYS_workq_open = 367, SYS_workq_kernreturn = 368, SYS_thread_selfid = 372,
  SYS_bsdthread_ctl = 478, SYS_openat_dprotected_np = 218, SYS_open_nocancel = 398, SYS_fcntl_nocancel = 406,
  SYS_sigsuspend_nocancel = 410, SYS_guarded_open_np = 441,
  SYS_proc_rlimit_control = 446, SYS_clonefileat = 462, SYS_openat = 463,
  SYS_openat_nocancel = 464, SYS_csrctl = 483, SYS_renameatx_np = 488,
  SYS_persona = 494, SYS_work_interval_ctl = 499, SYS_ulock_wait = 515,
  SYS_ulock_wake = 516, SYS_fs_snapshot = 518, SYS_terminate_with_payload = 520,
  SYS_abort_with_payload = 521, SYS_setattrlistat = 524,
  SYS_kqueue_workloop_ctl = 530, SYS_openat_authenticated_np = 535,
  SYS_ulock_wait2 = 544, SYS_proc_info_extended_id = 545,
};
/* Mach trap numbers (osfmk/kern/syscall_sw.c), passed negated in x16 */
enum {
  TRAP_vm_allocate = 10, TRAP_vm_deallocate = 12, TRAP_vm_protect = 14,
  TRAP_vm_map = 15, TRAP_port_allocate = 16, TRAP_port_deallocate = 18,
  TRAP_port_mod_refs = 19, TRAP_port_insert_right = 21,
  TRAP_port_construct = 24, TRAP_port_destruct = 25, TRAP_reply_port = 26,
  TRAP_thread_self = 27, TRAP_task_self = 28, TRAP_host_self = 29,
  TRAP_msg = 31, TRAP_semaphore_timedwait = 38,
  TRAP_semaphore_timedwait_signal = 39, TRAP_thread_get_special_reply_port = 50,
  TRAP_swtch_pri = 59, TRAP_thread_switch = 61,
};

/* ulock operations (sys/ulock.h) */
#define UL_COMPARE_AND_WAIT 1
#define UL_UNFAIR_LOCK 2
#define UL_COMPARE_AND_WAIT_SHARED 3
#define UL_UNFAIR_LOCK64_SHARED 4
#define UL_COMPARE_AND_WAIT64 5
#define UL_COMPARE_AND_WAIT64_SHARED 6
#define ULF_WAKE_ALL 0x00000100
#define ULF_WAKE_THREAD 0x00000200
#define ULF_WAIT_WORKQ_DATA_CONTENTION 0x00010000
#define ULF_NO_ERRNO 0x01000000

/* returns >= 0, or -errno */
static inline int ulock_wait(uint32_t op, void *addr, uint64_t value, uint64_t timeout_ns) {
  struct sys_ret r = sys5(SYS_ulock_wait2, op | ULF_NO_ERRNO, addr, value, timeout_ns, 0);
  return (int)r.v;
}
static inline int ulock_wake(uint32_t op, void *addr, uint64_t wake_value) {
  struct sys_ret r = sys3(SYS_ulock_wake, op | ULF_NO_ERRNO, addr, wake_value);
  return (int)r.v;
}

/* commpage (osfmk/arm/cpu_capabilities.h) */
#define COMMPAGE_BASE 0x0000000FFFFFC000ull
#define COMMPAGE_CPU_CAPABILITIES64 (COMMPAGE_BASE + 0x010)
#define COMMPAGE_NCPUS (COMMPAGE_BASE + 0x022)
#define COMMPAGE_USER_PAGE_SHIFT_64 (COMMPAGE_BASE + 0x025)
#define COMMPAGE_KERNEL_PAGE_SHIFT (COMMPAGE_BASE + 0x037)
#define COMMPAGE_TIMEBASE_OFFSET (COMMPAGE_BASE + 0x088)
#define COMMPAGE_USER_TIMEBASE (COMMPAGE_BASE + 0x090)
#define COMMPAGE_CONT_HWCLOCK (COMMPAGE_BASE + 0x091)
#define COMMPAGE_CONT_TIMEBASE (COMMPAGE_BASE + 0x098)
#define COMMPAGE_BOOTTIME_USEC (COMMPAGE_BASE + 0x0A0)
#define COMMPAGE_CONT_HW_TIMEBASE (COMMPAGE_BASE + 0x0A8)
#define COMMPAGE_APPROX_TIME (COMMPAGE_BASE + 0x0C0)
#define COMMPAGE_APPROX_TIME_SUPPORTED (COMMPAGE_BASE + 0x0C8)
#define COMMPAGE_CPU_QUIESCENT_COUNTER (COMMPAGE_BASE + 0x0D0)

#define PAGE16K 0x4000ul

/* shared with libsystem_kernel: report a call the library does not implement */
void __sable_unimplemented(const char *name);
int *__error(void);
#define errno (*__error())

/* memory helpers that never call out (the compiler may emit calls to these) */
static inline void sable_bzero(void *p, size_t n) {
  volatile unsigned char *c = p;
  while (n--) *c++ = 0;
}
static inline void sable_copy(void *d, const void *s, size_t n) {
  volatile unsigned char *a = d;
  const unsigned char *b = s;
  while (n--) *a++ = *b++;
}
static inline size_t sable_strlen(const char *s) {
  size_t n = 0;
  while (s[n]) n++;
  return n;
}

struct timespec { time_t tv_sec; long tv_nsec; };
struct timeval { time_t tv_sec; int tv_usec; };
typedef struct { unsigned int tv_sec; int tv_nsec; } mach_timespec_t;

#endif
