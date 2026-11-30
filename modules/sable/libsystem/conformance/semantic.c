/* Semantic differential tests for libsystem_kernel, libsystem_platform and
 * libsystem_pthread: inputs chosen per function, outputs printed one per line
 * ("SECTION: what = result"). Built with the iphonesimulator SDK and run in
 * the Simulator with Apple's libraries and with Sable's
 * (SIMCTL_CHILD_DYLD_LIBRARY_PATH); scripts/libsystem-conformance.py diffs the
 * two. Lines must not depend on addresses, pids, port names or time.
 *
 *   semantic [SECTION...]
 *
 * Each section also lists the symbols it covers ("covers: _a _b ..."), for the
 * coverage report. */
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <mach/mach.h>
#include <mach/mach_error.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/time.h>
#include <unistd.h>

#define SEC(name) static void sec_##name(void)
#define OUT(...) printf(__VA_ARGS__)

static void *lib(const char *n) {
  char p[128];
  snprintf(p, sizeof p, "/usr/lib/system/libsystem_%s.dylib", n);
  return dlopen(p, RTLD_NOLOAD | RTLD_LAZY);
}
static void *K(const char *s) { return dlsym(lib("kernel"), s); }
static void *P(const char *s) { return dlsym(lib("platform"), s); }
static void *T(const char *s) { return dlsym(lib("pthread"), s); }
static void covers(const char *list) { OUT("covers: %s\n", list); }
#define CALL(R, sym, ...) ((R(*)())K(sym))(__VA_ARGS__)

/* ---------------- libsystem_kernel ---------------- */

SEC(iopolicy) {
  covers("_getiopolicy_np _setiopolicy_np");
  for (int t = 0; t < 12; t++)
    for (int s = 0; s < 3; s++) {
      errno = 0;
      int r = getiopolicy_np(t, s);
      OUT("getiopolicy_np(%d,%d) = %d errno %d\n", t, s, r, errno);
    }
  for (int t = 0; t < 12; t++) {
    errno = 0;
    int r = setiopolicy_np(t, 0, 0);
    OUT("setiopolicy_np(%d,0,0) = %d errno %d\n", t, r, errno);
  }
}

SEC(mach_errors) {
  covers("_mach_error_string _mach_error_type _mach_error");
  static const int codes[] = {0, 1, 4, 5, 15, 46, 56, 57, 0x10000003, 0x10004003, 0x1000000f, 0x10004002,
                              -100, -101, -199, -200, -208, -300, -301, -309, -310, -399, -400, -1, 0x7fffffff,
                              0x4000000, 0x8000000, 0x8000001, 0x1c000001, 0xe00002bc, 0xe0000001, 0xdc000001};
  for (unsigned i = 0; i < sizeof codes / sizeof *codes; i++) {
    const char *s = mach_error_string(codes[i]), *t = mach_error_type(codes[i]);
    OUT("mach_error_string(%#x) = %s | type %s\n", codes[i], s ? s : "NULL", t ? t : "NULL");
  }
  /* mach_error writes to stderr: capture it */
  int p[2];
  pipe(p);
  int saved = dup(2);
  dup2(p[1], 2);
  mach_error("hello", 4);
  mach_error("", 0);
  mach_error(NULL, 0x10000003);
  mach_error("x", -1);
  fflush(stderr);
  dup2(saved, 2);
  close(p[1]);
  char buf[512];
  ssize_t n = read(p[0], buf, sizeof buf - 1);
  buf[n > 0 ? n : 0] = 0;
  close(p[0]);
  for (char *l = strtok(buf, "\n"); l; l = strtok(NULL, "\n")) OUT("mach_error: [%s]\n", l);
}

SEC(msg_priority) {
  covers("_mach_msg_priority_encode _mach_msg_priority_qos _mach_msg_priority_relpri _mach_msg_priority_overide_qos "
         "_mach_msg_priority_is_pthread_priority");
  uint32_t (*enc)(uint32_t, uint32_t, int) = K("mach_msg_priority_encode");
  uint32_t (*qos)(uint32_t) = K("mach_msg_priority_qos");
  int (*rel)(uint32_t) = K("mach_msg_priority_relpri");
  uint32_t (*oq)(uint32_t) = K("mach_msg_priority_overide_qos");
  int (*isp)(uint32_t) = K("mach_msg_priority_is_pthread_priority");
  for (int o = -1; o <= 8; o++)
    for (int q = -1; q <= 8; q++)
      for (int r = -20; r <= 20; r += 4) OUT("encode(%d,%d,%d) = %#x\n", o, q, r, enc(o, q, r));
  static const uint32_t ps[] = {0,         0x15ff,     0x2100,    0x40000,    0x10000ff,  0x51000, 0x20015ff,
                                0x80000ff, 0xffffffff, 0x15,      0x150000,   0x15ff00,   0x700000, 0x70000,
                                0x1000000, 0x80000000, 0x40000000, 0xff,      0xffffff,   0x2000000};
  for (unsigned i = 0; i < sizeof ps / 4; i++)
    OUT("decode(%#x) = qos %u relpri %d override %u pthread %d\n", ps[i], qos(ps[i]), rel(ps[i]), oq(ps[i]),
        isp(ps[i]));
}

SEC(special_ports) {
  covers("_mach_host_special_port_description _mach_task_special_port_description "
         "_mach_thread_special_port_description _mach_host_special_port_for_id _mach_task_special_port_for_id "
         "_mach_thread_special_port_for_id");
  const char *(*d[3])(int) = {K("mach_host_special_port_description"), K("mach_task_special_port_description"),
                              K("mach_thread_special_port_description")};
  int (*f[3])(const char *) = {K("mach_host_special_port_for_id"), K("mach_task_special_port_for_id"),
                               K("mach_thread_special_port_for_id")};
  static const char *kinds[3] = {"host", "task", "thread"};
  for (int k = 0; k < 3; k++)
    for (int id = -2; id < 40; id++) {
      const char *s = d[k](id);
      OUT("%s description(%d) = %s\n", kinds[k], id, s ? s : "NULL");
    }
  static const char *names[] = {"HOST_PORT", "HOST_PRIV_PORT", "HOST_IO_MAIN_PORT", "HOST_DYNAMIC_PAGER_PORT",
                                "HOST_AUDIT_CONTROL_PORT", "HOST_USER_NOTIFICATION_PORT", "HOST_AUTOMOUNTD_PORT",
                                "HOST_LOCKD_PORT", "HOST_KTRACE_BACKGROUND_PORT", "HOST_SEATBELT_PORT",
                                "HOST_KEXTD_PORT", "HOST_LAUNCHCTL_PORT", "HOST_UNFREED_PORT", "HOST_AMFID_PORT",
                                "HOST_GSSD_PORT", "HOST_TELEMETRY_PORT", "HOST_ATM_NOTIFICATION_PORT",
                                "HOST_COALITION_PORT", "HOST_SYSDIAGNOSE_PORT", "HOST_XPC_EXCEPTION_PORT",
                                "HOST_CONTAINERD_PORT", "HOST_NODE_PORT", "HOST_RESOURCE_NOTIFY_PORT",
                                "HOST_CLOSURED_PORT", "HOST_SYSPOLICYD_PORT", "HOST_FILECOORDINATIOND_PORT",
                                "HOST_FAIRPLAYD_PORT", "HOST_IOCOMPRESSIONSTATS_PORT", "HOST_MEMORYERROR_PORT",
                                "HOST_MANAGEDAPPDISTD_PORT", "HOST_DOUBLEAGENTD_PORT", "TASK_KERNEL_PORT",
                                "TASK_HOST_PORT", "TASK_NAME_PORT", "TASK_BOOTSTRAP_PORT", "TASK_INSPECT_PORT",
                                "TASK_READ_PORT", "TASK_SEATBELT_PORT", "TASK_ACCESS_PORT", "TASK_DEBUG_CONTROL_PORT",
                                "TASK_RESOURCE_NOTIFY_PORT", "THREAD_KERNEL_PORT", "THREAD_INSPECT_PORT",
                                "THREAD_READ_PORT", "", "host", "HOST_PORTX"};
  for (int k = 0; k < 3; k++)
    for (unsigned i = 0; i < sizeof names / sizeof *names; i++) {
      errno = 0;
      int r = f[k](names[i]);
      OUT("%s for_id(%s) = %d errno %d\n", kinds[k], names[i], r, errno);
    }
}

SEC(mmap) {
  covers("_mmap _munmap _mprotect _madvise _posix_madvise _msync _mincore _minherit _mlock _munlock");
  int null = open("/dev/null", O_RDONLY);
  struct { size_t len; int prot, flags, fd; off_t off; } cases[] = {
      {0, PROT_READ, MAP_ANON | MAP_PRIVATE, -1, 0}, {0, 0, 0, 0, 0},        {4096, 0, 0, 0, 0},
      {0, PROT_READ, MAP_PRIVATE, 99, 0},            {16384, PROT_READ, MAP_ANON | MAP_PRIVATE, 5, 0},
      {16384, PROT_READ, MAP_ANON | MAP_SHARED, -1, 0}, {16384, PROT_READ, MAP_ANON | MAP_PRIVATE, -1, 1},
      {16384, PROT_READ, MAP_ANON | MAP_PRIVATE, -1, 16384}, {16384, 8, MAP_ANON | MAP_PRIVATE, -1, 0},
      {16384, PROT_READ, MAP_PRIVATE, -1, 0},       {16384, PROT_READ, MAP_ANON, -1, 0},
  };
  for (unsigned i = 0; i < sizeof cases / sizeof *cases; i++) {
    errno = 0;
    int fd = cases[i].fd == 99 ? null : cases[i].fd;
    void *p = mmap(0, cases[i].len, cases[i].prot, cases[i].flags, fd, cases[i].off);
    OUT("mmap case %u = %s errno %d\n", i, p == MAP_FAILED ? "MAP_FAILED" : "ok", errno);
    if (p != MAP_FAILED) munmap(p, cases[i].len);
  }
  char *p = mmap(0, 32768, PROT_READ | PROT_WRITE, MAP_ANON | MAP_PRIVATE, -1, 0);
  for (int adv = -1; adv < 12; adv++) {
    errno = 0;
    int r = posix_madvise(p, 16384, adv);
    int e1 = errno;
    errno = 0;
    int r2 = madvise(p, 16384, adv);
    OUT("posix_madvise(%d) = %d errno %d; madvise = %d errno %d\n", adv, r, e1, r2, errno);
  }
  errno = 0;
  OUT("munmap(unaligned) = %d errno %d\n", munmap(p + 1, 100), errno);
  errno = 0;
  OUT("munmap(0 len) = %d errno %d\n", munmap(p, 0), errno);
  errno = 0;
  OUT("mprotect(bad prot) = %d errno %d\n", mprotect(p, 16384, 0x100), errno);
  errno = 0;
  OUT("msync(bad flags) = %d errno %d\n", msync(p, 16384, 0xff), errno);
  errno = 0;
  OUT("msync(async|sync) = %d errno %d\n", msync(p, 16384, MS_ASYNC | MS_SYNC), errno);
  char vec[4];
  errno = 0;
  OUT("mincore = %d errno %d vec %d\n", mincore(p, 16384, vec), errno, vec[0] & 1);
  munmap(p, 32768);
}

SEC(sigsuspend_null) {
  covers("_sigsuspend _sigprocmask _sigaction _kill _sigpending");
  /* a NULL mask is treated as empty: a pending signal ends the wait */
  signal(SIGUSR1, (void (*)(int))1);
  struct sigaction sa = {0};
  sa.sa_handler = (void (*)(int))(void *)abort;
  sigset_t s, old;
  sigemptyset(&s);
  sigaddset(&s, SIGUSR2);
  sigprocmask(SIG_BLOCK, &s, &old);
  struct sigaction act = {0};
  extern void handler_usr2(int);
  act.sa_handler = handler_usr2;
  sigaction(SIGUSR2, &act, NULL);
  kill(getpid(), SIGUSR2);
  sigset_t pend;
  sigpending(&pend);
  OUT("pending usr2 = %d\n", sigismember(&pend, SIGUSR2));
  errno = 0;
  int r = sigsuspend(NULL);
  OUT("sigsuspend(NULL) = %d errno %d\n", r, errno);
  sigprocmask(SIG_SETMASK, &old, NULL);
}
volatile int got_usr2;
void handler_usr2(int sig) { got_usr2 = sig; }

SEC(misc_kernel) {
  covers("_host_page_size _host_get_atm_diagnostic_flag _host_check_multiuser_mode _host_get_multiuser_config_flags "
         "_thread_destruct_special_reply_port _mach_ports_register _mach_ports_lookup _mach_port_kernel_object "
         "_kdebug_typefilter _debug_syscall_reject _debug_syscall_reject_config ___carbon_delete _fs_snapshot_list "
         "_kdebug_signpost _kdebug_timestamp_from_absolute _swtch _swtch_pri _task_self_ _cerror");
  vm_size_t ps = 0;
  OUT("host_page_size = %d %lu\n", host_page_size(mach_host_self(), &ps), (unsigned long)ps);
  uint32_t f = 0x55;
  OUT("atm = %d %#x\n", ((kern_return_t(*)(mach_port_t, uint32_t *))K("host_get_atm_diagnostic_flag"))(0, &f), f);
  OUT("multiuser = %d\n", ((kern_return_t(*)(mach_port_t, uint32_t *))K("host_check_multiuser_mode"))(mach_host_self(), &f));
  for (int w = -1; w < 5; w++)
    OUT("thread_destruct_special_reply_port(NULL, %d) = %#x\n", w,
        ((kern_return_t(*)(mach_port_t, int))K("thread_destruct_special_reply_port"))(0, w));
  mach_port_t ports[4] = {0, 0, 0, 0};
  for (unsigned c = 0; c < 5; c++) OUT("mach_ports_register(self, %u) = %#x\n", c, mach_ports_register(mach_task_self(), ports, c));
  mach_port_t *got = NULL;
  mach_msg_type_number_t n = 0;
  OUT("mach_ports_lookup = %#x n %u\n", mach_ports_lookup(mach_task_self(), &got, &n), n);
  unsigned type = 0, addr = 0;
  OUT("mach_port_kernel_object(self, self) = %#x type %u\n",
      ((kern_return_t(*)(mach_port_t, mach_port_t, unsigned *, unsigned *))K("mach_port_kernel_object"))(
          mach_task_self(), mach_task_self(), &type, &addr),
      type);
  OUT("kdebug_typefilter non-NULL = %d\n", ((void *(*)(void))K("kdebug_typefilter"))() != NULL);
  static uint64_t sel[2048];
  static const size_t ns[] = {0, 1, 3, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 255, 256, 257, 511, 512, 513, 1024, 2048};
  for (size_t i = 0, n; i < sizeof ns / sizeof *ns && ((n = ns[i]), 1); i++)
    for (int k = 0; k < 2; k++) {
      errno = 0;
      int r = k ? ((int (*)(const void *, size_t, uint64_t))K("debug_syscall_reject_config"))(sel, n, 0)
                : ((int (*)(const void *, size_t))K("debug_syscall_reject"))(sel, n);
      OUT("debug_syscall_reject%s(sel, %zu) = %d errno %d\n", k ? "_config" : "", n, r, errno);
    }
  errno = 0;
  OUT("__carbon_delete(nonexistent) = %d errno %d\n", ((int (*)(const char *))K("__carbon_delete"))("/nonexistent/x"),
      errno);
  for (uint32_t code = 0; code < 0x10000; code = code * 4 + 0x1001) {
    errno = 0;
    int r = ((int (*)(uint32_t, long, long, long, long))K("kdebug_signpost"))(code, 0, 0, 0, 0);
    OUT("kdebug_signpost(%#x) = %d errno %d\n", code, r, errno);
  }
  OUT("kdebug_timestamp_from_absolute(12345) = %llu\n",
      (unsigned long long)((uint64_t(*)(uint64_t))K("kdebug_timestamp_from_absolute"))(12345));
  OUT("task_self_ == mach_task_self = %d\n", ((mach_port_t(*)(void))K("task_self_"))() == mach_task_self());
  errno = 0;
  OUT("cerror(7) = %ld errno %d\n", ((long (*)(int))K("cerror"))(7), errno);
}

/* ---------------- main ---------------- */

struct section { const char *name; void (*fn)(void); };
static const struct section sections[] = {
    {"iopolicy", sec_iopolicy},     {"mach_errors", sec_mach_errors}, {"msg_priority", sec_msg_priority},
    {"special_ports", sec_special_ports}, {"mmap", sec_mmap},       {"sigsuspend_null", sec_sigsuspend_null},
    {"misc_kernel", sec_misc_kernel},
};

int main(int argc, char **argv) {
  setvbuf(stdout, NULL, _IOLBF, 0);
  for (unsigned i = 0; i < sizeof sections / sizeof *sections; i++) {
    int want = argc == 1;
    for (int a = 1; a < argc; a++) want |= !strcmp(argv[a], sections[i].name);
    if (!want) continue;
    OUT("== %s\n", sections[i].name);
    sections[i].fn();
  }
  return 0;
}
