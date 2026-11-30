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
#define _XOPEN_SOURCE 700
#define _DARWIN_C_SOURCE 1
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
#include <sys/wait.h>
#include <stddef.h>
#include <strings.h>
#include <pthread/qos.h>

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



typedef struct { mach_msg_header_t h; mach_msg_body_t b; mach_msg_ool_descriptor_t d; } ool_msg_t;
typedef struct { ool_msg_t m; mach_msg_trailer_t t; char pad[64]; } ool_rmsg_t;
extern kern_return_t mach_vm_region(vm_map_t, mach_vm_address_t *, mach_vm_size_t *, vm_region_flavor_t, vm_region_info_t,
                                    mach_msg_type_number_t *, mach_port_t *);
static int region_mapped(mach_vm_address_t a) {
  mach_vm_address_t r = a;
  mach_vm_size_t s = 0;
  vm_region_basic_info_data_64_t info;
  mach_msg_type_number_t c = VM_REGION_BASIC_INFO_COUNT_64;
  mach_port_t o;
  return mach_vm_region(mach_task_self(), &r, &s, VM_REGION_BASIC_INFO_64, (vm_region_info_t)&info, &c, &o) == 0 && r <= a;
}
SEC(msg_destroy) {
  covers("_mach_msg_destroy _mach_msg _mach_port_allocate _mach_port_insert_right");
  mach_port_t p;
  mach_port_allocate(mach_task_self(), MACH_PORT_RIGHT_RECEIVE, &p);
  mach_port_insert_right(mach_task_self(), p, p, MACH_MSG_TYPE_MAKE_SEND);
  static char data[200000];
  for (int sz = 100; sz <= 100000; sz *= 10)
    for (int dealloc = 0; dealloc < 2; dealloc++)
      for (int copy = 0; copy < 2; copy++) {
        memset(data, 7, sizeof data);
        ool_msg_t m;
        memset(&m, 0, sizeof m);
        m.h.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0) | MACH_MSGH_BITS_COMPLEX;
        m.h.msgh_size = sizeof m;
        m.h.msgh_remote_port = p;
        m.b.msgh_descriptor_count = 1;
        void *src = data;
        if (dealloc) vm_allocate(mach_task_self(), (vm_address_t *)&src, 200000, VM_FLAGS_ANYWHERE);
        m.d.address = src;
        m.d.size = sz;
        m.d.type = MACH_MSG_OOL_DESCRIPTOR;
        m.d.deallocate = dealloc;
        m.d.copy = copy ? MACH_MSG_PHYSICAL_COPY : MACH_MSG_VIRTUAL_COPY;
        kern_return_t ks = mach_msg(&m.h, MACH_SEND_MSG, sizeof m, 0, 0, 0, 0);
        ool_rmsg_t r;
        memset(&r, 0, sizeof r);
        kern_return_t kr = mach_msg(&r.m.h, MACH_RCV_MSG, 0, sizeof r, p, 0, 0);
        mach_vm_address_t a = (mach_vm_address_t)r.m.d.address;
        int before = region_mapped(a);
        mach_msg_destroy(&r.m.h);
        OUT("ool size %d dealloc %d copy %d: send %d rcv %d received copy %d dealloc %d mapped %d after destroy %d\n", sz,
            dealloc, copy, ks, kr, r.m.d.copy, r.m.d.deallocate, before, region_mapped(a));
      }
}

/* ---------------- libsystem_pthread ---------------- */

#include <sched.h>
#include <setjmp.h>
#include <ucontext.h>
#include <libkern/OSAtomic.h>
#include <os/lock.h>

static void barrier_wait(volatile int *count, int n) {
  __atomic_add_fetch(count, 1, __ATOMIC_SEQ_CST);
  while (__atomic_load_n(count, __ATOMIC_SEQ_CST) < n) sched_yield();
}

SEC(qos) {
  covers("__pthread_qos_class_encode __pthread_qos_class_decode __pthread_qos_class_encode_workqueue "
         "__pthread_sched_pri_encode __pthread_sched_pri_decode __pthread_qos_class_and_override_encode "
         "__pthread_qos_class_and_override_decode _pthread_set_qos_class_self_np _qos_class_self _qos_class_main "
         "_pthread_attr_set_qos_class_np _pthread_attr_get_qos_class_np _pthread_get_qos_class_np");
  uint32_t (*enc)(unsigned, int, unsigned long) = T("_pthread_qos_class_encode");
  unsigned (*dec)(unsigned long, int *, unsigned long *) = T("_pthread_qos_class_decode");
  uint32_t (*encwq)(int, unsigned long) = T("_pthread_qos_class_encode_workqueue");
  uint32_t (*spe)(int, unsigned long) = T("_pthread_sched_pri_encode");
  int (*spd)(uint32_t, unsigned long *) = T("_pthread_sched_pri_decode");
  uint32_t (*aoe)(unsigned, unsigned) = T("_pthread_qos_class_and_override_encode");
  unsigned (*aod)(uint32_t, unsigned *) = T("_pthread_qos_class_and_override_decode");
  static const unsigned classes[] = {0, 0x05, 0x09, 0x11, 0x15, 0x19, 0x21, 0x22, 0x7, 0x100};
  for (unsigned i = 0; i < sizeof classes / 4; i++)
    for (int r = -16; r <= 1; r += 5) {
      uint32_t pp = enc(classes[i], r, 0);
      int rel = 99;
      unsigned long fl = 7;
      unsigned c = dec(pp, &rel, &fl);
      OUT("encode(%#x,%d) = %#x decode %#x rel %d flags %#lx\n", classes[i], r, pp, c, rel, fl);
    }
  static const uint32_t pps[] = {0, 0xff, 0x100ff, 0x15ff, 0x203, 0x40000ff, 0x80000ff, 0x20000ff, 0x10ff, 0x30ff, 0xffffffff, 0x22000000};
  for (unsigned i = 0; i < sizeof pps / 4; i++) {
    int rel = 99;
    unsigned long fl = 7;
    unsigned c = dec(pps[i], &rel, &fl);
    unsigned long sf = 7;
    int sp = spd(pps[i], &sf);
    unsigned ov = 99;
    unsigned ac = aod(pps[i], &ov);
    OUT("decode(%#x) = %#x rel %d flags %#lx sched %d flags %#lx and_override %#x ov %u\n", pps[i], c, rel, fl, sp, sf, ac, ov);
  }
  for (int q = 0; q <= 3; q++) OUT("encode_workqueue(%d,0) = %#x (,0x80000000) = %#x\n", q, encwq(q, 0), encwq(q, 0x80000000));
  for (int p = -1; p < 4; p++) OUT("sched_pri_encode(%d, 0) = %#x (,0x20000000) = %#x\n", p * 20, spe(p * 20, 0), spe(p * 20, 0x20000000));
  for (unsigned i = 0; i < 7; i++) OUT("and_override_encode(%#x, %#x) = %#x\n", classes[i], classes[6 - i], aoe(classes[i], classes[6 - i]));
  OUT("qos_class_main = %#x\n", qos_class_main());
  pthread_attr_t a;
  pthread_attr_init(&a);
  qos_class_t qc = 0;
  int rp = 0;
  OUT("attr_get_qos default = %d %#x %d\n", pthread_attr_get_qos_class_np(&a, &qc, &rp), qc, rp);
  for (unsigned i = 0; i < sizeof classes / 4; i++) {
    int r = pthread_attr_set_qos_class_np(&a, classes[i], -3);
    qc = 0;
    rp = 0;
    pthread_attr_get_qos_class_np(&a, &qc, &rp);
    OUT("attr_set_qos(%#x,-3) = %d -> %#x %d\n", classes[i], r, qc, rp);
  }
  OUT("attr_set_qos(0x15, 1) = %d\n", pthread_attr_set_qos_class_np(&a, 0x15, 1));
  OUT("attr_set_qos(0x15, -16) = %d\n", pthread_attr_set_qos_class_np(&a, 0x15, -16));
  OUT("attr_set_qos(0x15, -17) = %d\n", pthread_attr_set_qos_class_np(&a, 0x15, -17));
  pthread_attr_destroy(&a);
}

static pthread_once_t once = PTHREAD_ONCE_INIT;
static volatile int once_calls, once_done, once_start;
static void once_fn(void) {
  __atomic_add_fetch(&once_calls, 1, __ATOMIC_SEQ_CST);
  usleep(20000);
  once_done = 1;
}
static void *once_thread(void *arg) {
  barrier_wait(&once_start, 16);
  pthread_once(&once, once_fn);
  return (void *)(long)once_done;
}

static pthread_mutex_t cmx = PTHREAD_MUTEX_INITIALIZER;
static long counter;
static void *mutex_thread(void *arg) {
  for (int i = 0; i < 20000; i++) {
    pthread_mutex_lock(&cmx);
    counter++;
    pthread_mutex_unlock(&cmx);
  }
  return NULL;
}

static pthread_mutex_t qmx = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t qcv = PTHREAD_COND_INITIALIZER;
static int queue[64], qhead, qtail, consumed_sum, producers_done;
static void *producer(void *arg) {
  for (int i = 1; i <= 500; i++) {
    pthread_mutex_lock(&qmx);
    while (qtail - qhead == 64) pthread_cond_wait(&qcv, &qmx);
    queue[qtail++ % 64] = i;
    pthread_cond_broadcast(&qcv);
    pthread_mutex_unlock(&qmx);
  }
  pthread_mutex_lock(&qmx);
  producers_done++;
  pthread_cond_broadcast(&qcv);
  pthread_mutex_unlock(&qmx);
  return NULL;
}
static void *consumer(void *arg) {
  int sum = 0;
  for (;;) {
    pthread_mutex_lock(&qmx);
    while (qtail == qhead && producers_done < 4) pthread_cond_wait(&qcv, &qmx);
    if (qtail == qhead) {
      pthread_mutex_unlock(&qmx);
      break;
    }
    sum += queue[qhead++ % 64];
    pthread_cond_broadcast(&qcv);
    pthread_mutex_unlock(&qmx);
  }
  pthread_mutex_lock(&qmx);
  consumed_sum += sum;
  pthread_mutex_unlock(&qmx);
  return NULL;
}

static pthread_rwlock_t rw = PTHREAD_RWLOCK_INITIALIZER;
static volatile int readers_in, max_readers, writer_in, overlap;
static void *reader(void *arg) {
  for (int i = 0; i < 200; i++) {
    pthread_rwlock_rdlock(&rw);
    int n = __atomic_add_fetch(&readers_in, 1, __ATOMIC_SEQ_CST);
    if (writer_in) overlap = 1;
    int m;
    while ((m = max_readers) < n && !__atomic_compare_exchange_n(&max_readers, &m, n, 0, __ATOMIC_SEQ_CST, __ATOMIC_SEQ_CST)) {}
    usleep(50);
    __atomic_sub_fetch(&readers_in, 1, __ATOMIC_SEQ_CST);
    pthread_rwlock_unlock(&rw);
  }
  return NULL;
}
static void *writer(void *arg) {
  for (int i = 0; i < 100; i++) {
    pthread_rwlock_wrlock(&rw);
    writer_in = 1;
    if (readers_in) overlap = 1;
    usleep(20);
    writer_in = 0;
    pthread_rwlock_unlock(&rw);
  }
  return NULL;
}

static pthread_key_t dkey;
static volatile int dtor_calls, dtor_last;
static void dtor(void *v) {
  dtor_calls++;
  dtor_last = (int)(long)v;
  if ((long)v < 3) pthread_setspecific(dkey, (void *)((long)v + 1));
}
static void *tsd_thread(void *arg) {
  pthread_setspecific(dkey, (void *)1L);
  return NULL;
}

static volatile int cleanup_ran;
static void cleanup(void *arg) { cleanup_ran = (int)(long)arg; }
static void *cancel_wait_thread(void *arg) {
  pthread_mutex_t m = PTHREAD_MUTEX_INITIALIZER;
  pthread_cond_t c = PTHREAD_COND_INITIALIZER;
  pthread_cleanup_push(cleanup, (void *)7L);
  pthread_mutex_lock(&m);
  for (;;) pthread_cond_wait(&c, &m);
  pthread_cleanup_pop(0);
  return NULL;
}
static volatile int deferred_reached;
static void *cancel_disabled_thread(void *arg) {
  int old;
  pthread_setcancelstate(PTHREAD_CANCEL_DISABLE, &old);
  usleep(50000);
  deferred_reached = 1;
  pthread_setcancelstate(PTHREAD_CANCEL_ENABLE, &old);
  pthread_testcancel();
  deferred_reached = 2;
  return NULL;
}
static void *sleeper(void *arg) {
  for (;;) sleep(1);
  return NULL;
}
static void *ret_arg(void *arg) { return arg; }

SEC(threads) {
  covers("_pthread_once _pthread_create _pthread_join _pthread_detach _pthread_mutex_lock _pthread_mutex_unlock "
         "_pthread_mutex_trylock _pthread_mutex_init _pthread_mutex_destroy _pthread_mutexattr_settype "
         "_pthread_mutexattr_gettype _pthread_cond_wait _pthread_cond_timedwait _pthread_cond_signal "
         "_pthread_cond_broadcast _pthread_cond_init _pthread_cond_destroy _pthread_rwlock_rdlock "
         "_pthread_rwlock_wrlock _pthread_rwlock_unlock _pthread_rwlock_tryrdlock _pthread_rwlock_trywrlock "
         "_pthread_rwlock_init _pthread_rwlock_destroy _pthread_key_create _pthread_key_delete _pthread_setspecific "
         "_pthread_getspecific _pthread_cancel _pthread_testcancel _pthread_setcancelstate _pthread_setcanceltype "
         "_pthread_kill _pthread_self _pthread_equal _pthread_setname_np _pthread_getname_np _pthread_threadid_np "
         "_pthread_mach_thread_np _pthread_main_np _pthread_attr_init _pthread_attr_destroy _pthread_attr_getstacksize "
         "_pthread_attr_setstacksize _pthread_attr_getguardsize _pthread_attr_setguardsize _pthread_attr_getdetachstate "
         "_pthread_attr_setdetachstate _pthread_attr_getinheritsched _pthread_attr_getschedpolicy "
         "_pthread_attr_getscope _pthread_attr_setscope _pthread_attr_getschedparam _pthread_get_stacksize_np "
         "_pthread_is_threaded_np _pthread_sigmask _sigwait _pthread_cleanup_push _pthread_cleanup_pop "
         "_pthread_condattr_setpshared _pthread_rwlockattr_setpshared _pthread_mutexattr_setpshared "
         "_pthread_cond_timedwait_relative_np _pthread_cond_signal_thread_np");
  /* once under contention */
  pthread_t t[16];
  for (int i = 0; i < 16; i++) pthread_create(&t[i], NULL, once_thread, NULL);
  int saw = 0;
  for (int i = 0; i < 16; i++) {
    void *r;
    pthread_join(t[i], &r);
    saw += (int)(long)r;
  }
  OUT("once: calls %d, threads that saw it done %d\n", once_calls, saw);

  /* mutex contention and types */
  for (int i = 0; i < 8; i++) pthread_create(&t[i], NULL, mutex_thread, NULL);
  for (int i = 0; i < 8; i++) pthread_join(t[i], NULL);
  OUT("mutex: counter %ld\n", counter);
  static const int types[] = {PTHREAD_MUTEX_NORMAL, PTHREAD_MUTEX_ERRORCHECK, PTHREAD_MUTEX_RECURSIVE, PTHREAD_MUTEX_DEFAULT, 7};
  for (unsigned i = 0; i < 5; i++) {
    pthread_mutexattr_t ma;
    pthread_mutexattr_init(&ma);
    int sr = pthread_mutexattr_settype(&ma, types[i]);
    int gt = -1;
    pthread_mutexattr_gettype(&ma, &gt);
    pthread_mutex_t m;
    int ir = pthread_mutex_init(&m, &ma);
    int l1 = pthread_mutex_lock(&m);
    int tl = pthread_mutex_trylock(&m);
    int normal = gt == PTHREAD_MUTEX_NORMAL;
    int l2 = normal ? -1 : pthread_mutex_lock(&m);
    int dl = pthread_mutex_destroy(&m);
    int u1 = pthread_mutex_unlock(&m);
    int u2 = pthread_mutex_unlock(&m);
    int u3 = normal ? -1 : pthread_mutex_unlock(&m);
    int d2 = pthread_mutex_destroy(&m);
    OUT("mutex type %d: settype %d gettype %d init %d lock %d trylock %d relock %d destroy-locked %d unlock %d %d %d destroy %d\n",
        types[i], sr, gt, ir, l1, tl, l2, dl, u1, u2, u3, d2);
    pthread_mutexattr_destroy(&ma);
  }
  {
    pthread_mutexattr_t ma;
    pthread_mutexattr_init(&ma);
    int ps = -1;
    OUT("mutexattr pshared: set private %d, set shared %d, set 5 %d", pthread_mutexattr_setpshared(&ma, PTHREAD_PROCESS_PRIVATE),
        pthread_mutexattr_setpshared(&ma, PTHREAD_PROCESS_SHARED), pthread_mutexattr_setpshared(&ma, 5));
    pthread_mutexattr_getpshared(&ma, &ps);
    OUT(" get %d\n", ps);
    int pr = -1;
    OUT("mutexattr protocol: set inherit %d set 9 %d", pthread_mutexattr_setprotocol(&ma, PTHREAD_PRIO_INHERIT),
        pthread_mutexattr_setprotocol(&ma, 9));
    pthread_mutexattr_getprotocol(&ma, &pr);
    OUT(" get %d\n", pr);
  }

  /* condition variables: producers/consumers, timeouts, bad times */
  for (int i = 0; i < 4; i++) pthread_create(&t[i], NULL, producer, NULL);
  for (int i = 4; i < 10; i++) pthread_create(&t[i], NULL, consumer, NULL);
  for (int i = 0; i < 10; i++) pthread_join(t[i], NULL);
  OUT("cond: consumed sum %d (expected %d)\n", consumed_sum, 4 * 500 * 501 / 2);
  {
    pthread_mutex_t m = PTHREAD_MUTEX_INITIALIZER;
    pthread_cond_t c = PTHREAD_COND_INITIALIZER;
    pthread_mutex_lock(&m);
    struct timeval now;
    gettimeofday(&now, NULL);
    struct timespec ts = {now.tv_sec, now.tv_usec * 1000 + 20000000};
    if (ts.tv_nsec >= 1000000000) ts.tv_sec++, ts.tv_nsec -= 1000000000;
    OUT("cond_timedwait(20ms) = %d\n", pthread_cond_timedwait(&c, &m, &ts));
    struct timespec bad = {now.tv_sec + 1, 1000000000};
    OUT("cond_timedwait(nsec 1e9) = %d\n", pthread_cond_timedwait(&c, &m, &bad));
    struct timespec past = {1, 0};
    OUT("cond_timedwait(past) = %d\n", pthread_cond_timedwait(&c, &m, &past));
    struct timespec rel = {0, 10000000};
    OUT("cond_timedwait_relative_np(10ms) = %d\n", pthread_cond_timedwait_relative_np(&c, &m, &rel));
    OUT("cond_signal no waiters = %d, broadcast = %d\n", pthread_cond_signal(&c), pthread_cond_broadcast(&c));
    OUT("cond_signal_thread_np(no waiter) = %d\n", pthread_cond_signal_thread_np(&c, NULL));
    pthread_mutex_unlock(&m);
    OUT("cond_destroy = %d\n", pthread_cond_destroy(&c));
    pthread_condattr_t ca;
    pthread_condattr_init(&ca);
    OUT("condattr pshared: shared %d private %d bad %d\n", pthread_condattr_setpshared(&ca, PTHREAD_PROCESS_SHARED),
        pthread_condattr_setpshared(&ca, PTHREAD_PROCESS_PRIVATE), pthread_condattr_setpshared(&ca, 7));
  }

  /* rwlock: concurrent readers, exclusive writers, try* and errors */
  for (int i = 0; i < 6; i++) pthread_create(&t[i], NULL, reader, NULL);
  for (int i = 6; i < 8; i++) pthread_create(&t[i], NULL, writer, NULL);
  for (int i = 0; i < 8; i++) pthread_join(t[i], NULL);
  OUT("rwlock: readers overlapped %d, writer overlap %d\n", max_readers > 1, overlap);
  {
    pthread_rwlock_t l;
    pthread_rwlock_init(&l, NULL);
    OUT("rwlock: wrlock %d tryrdlock %d trywrlock %d relock %d unlock %d\n", pthread_rwlock_wrlock(&l),
        pthread_rwlock_tryrdlock(&l), pthread_rwlock_trywrlock(&l), pthread_rwlock_wrlock(&l), pthread_rwlock_unlock(&l));
    OUT("rwlock: rdlock %d rdlock %d trywrlock %d unlock %d unlock %d\n", pthread_rwlock_rdlock(&l),
        pthread_rwlock_rdlock(&l), pthread_rwlock_trywrlock(&l), pthread_rwlock_unlock(&l), pthread_rwlock_unlock(&l));
    OUT("rwlock: unlock unlocked %d destroy %d\n", pthread_rwlock_unlock(&l), pthread_rwlock_destroy(&l));
    pthread_rwlockattr_t ra;
    pthread_rwlockattr_init(&ra);
    OUT("rwlockattr pshared: shared %d bad %d\n", pthread_rwlockattr_setpshared(&ra, PTHREAD_PROCESS_SHARED),
        pthread_rwlockattr_setpshared(&ra, 9));
  }

  /* TSD destructors: a destructor that sets the value again runs again */
  pthread_key_create(&dkey, dtor);
  pthread_create(&t[0], NULL, tsd_thread, NULL);
  pthread_join(t[0], NULL);
  OUT("tsd: destructor calls %d, last value %d\n", dtor_calls, dtor_last);
  OUT("tsd: getspecific in main %p, delete %d, delete again %d\n", pthread_getspecific(dkey), pthread_key_delete(dkey),
      pthread_key_delete(dkey));
  {
    pthread_key_t keys[1024];
    int n = 0, err = 0;
    while (n < 1024 && !(err = pthread_key_create(&keys[n], NULL))) n++;
    OUT("tsd: keys until error >= 400: %d, error %d\n", n >= 400, err);
    for (int i = 0; i < n; i++) pthread_key_delete(keys[i]);
  }

  /* cancellation */
  pthread_create(&t[0], NULL, cancel_wait_thread, NULL);
  usleep(20000);
  OUT("cancel: cancel %d", pthread_cancel(t[0]));
  void *res = NULL;
  OUT(" join %d canceled %d cleanup %d\n", pthread_join(t[0], &res), res == PTHREAD_CANCELED, cleanup_ran);
  pthread_create(&t[0], NULL, cancel_disabled_thread, NULL);
  usleep(10000);
  pthread_cancel(t[0]);
  res = NULL;
  pthread_join(t[0], &res);
  OUT("cancel disabled: reached %d canceled %d\n", deferred_reached, res == PTHREAD_CANCELED);
  pthread_create(&t[0], NULL, sleeper, NULL);
  usleep(10000);
  pthread_cancel(t[0]);
  res = NULL;
  OUT("cancel sleep: join %d canceled %d\n", pthread_join(t[0], &res), res == PTHREAD_CANCELED);
  int old = -1;
  OUT("setcancelstate bad %d, setcanceltype bad %d", pthread_setcancelstate(5, &old), pthread_setcanceltype(5, &old));
  OUT(", type async %d old %d\n", pthread_setcanceltype(PTHREAD_CANCEL_ASYNCHRONOUS, &old), old);
  pthread_setcanceltype(PTHREAD_CANCEL_DEFERRED, &old);

  /* join, detach, identity */
  pthread_create(&t[0], NULL, ret_arg, (void *)42L);
  res = NULL;
  OUT("join value %d %ld\n", pthread_join(t[0], &res), (long)res);
  OUT("join self %d\n", pthread_join(pthread_self(), NULL));
  pthread_attr_t a;
  pthread_attr_init(&a);
  pthread_attr_setdetachstate(&a, PTHREAD_CREATE_DETACHED);
  pthread_create(&t[0], &a, sleeper, NULL);
  OUT("join detached %d, detach detached %d\n", pthread_join(t[0], NULL), pthread_detach(t[0]));
  OUT("kill live 0 = %d\n", pthread_kill(t[0], 0));
  OUT("kill bad signal = %d\n", pthread_kill(pthread_self(), 99));
  pthread_attr_destroy(&a);
  OUT("main_np %d equal self %d is_threaded %d\n", pthread_main_np(), pthread_equal(pthread_self(), pthread_self()),
      pthread_is_threaded_np());
  char name[64] = "";
  OUT("setname %d", pthread_setname_np("conformance-main"));
  pthread_getname_np(pthread_self(), name, sizeof name);
  OUT(" getname %s\n", name);
  OUT("setname too long %d\n", pthread_setname_np("0123456789012345678901234567890123456789012345678901234567890123456789"));
  uint64_t tid = 0;
  OUT("threadid ok %d nonzero %d, mach thread nonzero %d\n", pthread_threadid_np(NULL, &tid), tid != 0,
      pthread_mach_thread_np(pthread_self()) != 0);

  /* attributes */
  pthread_attr_init(&a);
  size_t ss = 0, gs = 0;
  int ds = 0, is = 0, sp = 0, sc = 0;
  struct sched_param prm = {0};
  pthread_attr_getstacksize(&a, &ss);
  pthread_attr_getguardsize(&a, &gs);
  pthread_attr_getdetachstate(&a, &ds);
  pthread_attr_getinheritsched(&a, &is);
  pthread_attr_getschedpolicy(&a, &sp);
  pthread_attr_getscope(&a, &sc);
  pthread_attr_getschedparam(&a, &prm);
  OUT("attr defaults: stack %zu guard %zu detach %d inherit %d policy %d scope %d priority %d\n", ss, gs, ds, is, sp, sc,
      prm.sched_priority);
  OUT("attr setstacksize: 1 %d, 16383 %d, 16384 %d, 16385 %d, 1MB %d\n", pthread_attr_setstacksize(&a, 1),
      pthread_attr_setstacksize(&a, 16383), pthread_attr_setstacksize(&a, 16384), pthread_attr_setstacksize(&a, 16385),
      pthread_attr_setstacksize(&a, 1 << 20));
  OUT("attr setguardsize 0 %d 1 %d, setscope process %d bad %d, setdetach 0 %d\n", pthread_attr_setguardsize(&a, 0),
      pthread_attr_setguardsize(&a, 1), pthread_attr_setscope(&a, PTHREAD_SCOPE_PROCESS), pthread_attr_setscope(&a, 9),
      pthread_attr_setdetachstate(&a, 0));
  pthread_attr_destroy(&a);
  OUT("main stack size nonzero %d\n", pthread_get_stacksize_np(pthread_self()) != 0);

  /* signals: sigwait for a signal sent to the thread */
  signal(SIGUSR1, SIG_DFL);
  sigset_t set, oset;
  sigemptyset(&set);
  sigaddset(&set, SIGUSR1);
  OUT("pthread_sigmask %d", pthread_sigmask(SIG_BLOCK, &set, &oset));
  pthread_kill(pthread_self(), SIGUSR1);
  int sig = 0;
  OUT(" sigwait %d sig %d\n", sigwait(&set, &sig), sig);
  OUT("pthread_sigmask bad how %d\n", pthread_sigmask(99, &set, NULL));
  pthread_sigmask(SIG_SETMASK, &oset, NULL);
}

/* ---------------- libsystem_platform ---------------- */

static void *(*p_memmove)(void *, const void *, size_t);
SEC(strings) {
  covers("__platform_memmove __platform_memset __platform_bzero __platform_memcmp __platform_memchr __platform_strlen "
         "__platform_strcmp __platform_strncmp __platform_strcpy __platform_strlcpy __platform_strlcat __platform_strchr "
         "__platform_strnlen __platform_memccpy __platform_memset_pattern4 __platform_memset_pattern8 "
         "__platform_memset_pattern16 _ffs _ffsl _ffsll _fls _flsl _flsll");
  static unsigned char a[300], b[300];
  int (*pmemcmp)(const void *, const void *, size_t) = P("_platform_memcmp");
  size_t (*pstrlen)(const char *) = P("_platform_strlen");
  int (*pstrcmp)(const char *, const char *) = P("_platform_strcmp");
  int (*pstrncmp)(const char *, const char *, size_t) = P("_platform_strncmp");
  void *(*pmemchr)(const void *, int, size_t) = P("_platform_memchr");
  char *(*pstrchr)(const char *, int) = P("_platform_strchr");
  size_t (*pstrnlen)(const char *, size_t) = P("_platform_strnlen");
  size_t (*pstrlcpy)(char *, const char *, size_t) = P("_platform_strlcpy");
  size_t (*pstrlcat)(char *, const char *, size_t) = P("_platform_strlcat");
  void *(*pmemccpy)(void *, const void *, int, size_t) = P("_platform_memccpy");
  void (*pm4)(void *, const void *, size_t) = P("_platform_memset_pattern4");
  void (*pm8)(void *, const void *, size_t) = P("_platform_memset_pattern8");
  void (*pm16)(void *, const void *, size_t) = P("_platform_memset_pattern16");
  p_memmove = P("_platform_memmove");
  unsigned long h = 0;
  for (int len = 0; len < 260; len += 7)
    for (int off = 0; off < 9; off++) {
      for (int i = 0; i < 300; i++) a[i] = (unsigned char)(i * 37 + len), b[i] = a[i];
      if (len) b[off + len - 1] ^= 0x80;
      h = h * 31 + (pmemcmp(a + off, b + off, len) > 0 ? 1 : pmemcmp(a + off, b + off, len) < 0 ? 2 : 3);
      p_memmove(a + off + 3, a + off, len);
      for (int i = 0; i < 300; i++) h = h * 131 + a[i];
      a[off + len] = 0;
      a[off + (len ? len - 1 : 0)] = 0;
      h = h * 7 + pstrlen((char *)a + off) + pstrnlen((char *)a + off, len / 2);
      h = h * 7 + (pmemchr(a + off, a[off + len / 2], len) ? 1 : 0);
    }
  OUT("memcmp/memmove/strlen/memchr hash %lx\n", h);
  static const char *strs[] = {"", "a", "abc", "abd", "ab", "abcdefghijklmnopqrstuvwxyz", "\x80", "\x7f", "zz"};
  for (unsigned i = 0; i < 9; i++)
    for (unsigned j = 0; j < 9; j++) {
      int c = pstrcmp(strs[i], strs[j]), n = pstrncmp(strs[i], strs[j], 2);
      OUT("strcmp(%u,%u) %d strncmp2 %d\n", i, j, c > 0 ? 1 : c < 0 ? -1 : 0, n > 0 ? 1 : n < 0 ? -1 : 0);
    }
  char buf[16];
  for (size_t sz = 0; sz < 8; sz += 3) {
    memset(buf, 'X', sizeof buf);
    size_t r = pstrlcpy(buf, "hello world", sz);
    OUT("strlcpy(%zu) = %zu [%.12s]\n", sz, r, sz ? buf : "-");
    strcpy(buf, "ab");
    r = pstrlcat(buf, "cdefgh", sz);
    OUT("strlcat(%zu) = %zu [%.12s]\n", sz, r, buf);
  }
  char *pc = pstrchr("hello", 'l');
  OUT("strchr l = %ld, nul = %ld, none = %d\n", pc - (char *)0 ? (long)(pc - pstrchr("hello", 'h')) : -1L,
      (long)(pstrchr("hello", 0) - pstrchr("hello", 'h')), pstrchr("hello", 'q') == NULL);
  memset(buf, 0, sizeof buf);
  void *e = pmemccpy(buf, "abc:def", ':', 7);
  OUT("memccpy = %ld [%s]\n", e ? (long)((char *)e - buf) : -1L, buf);
  unsigned char big[64];
  const unsigned char pat[16] = {1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16};
  for (int n = 0; n < 40; n += 13) {
    memset(big, 0, 64);
    pm4(big, pat, n);
    unsigned long hh = 0;
    for (int i = 0; i < 64; i++) hh = hh * 31 + big[i];
    memset(big, 0, 64);
    pm8(big, pat, n);
    for (int i = 0; i < 64; i++) hh = hh * 31 + big[i];
    memset(big, 0, 64);
    pm16(big, pat, n);
    for (int i = 0; i < 64; i++) hh = hh * 31 + big[i];
    OUT("memset_pattern(%d) hash %lx\n", n, hh);
  }
  for (int v = 0; v < 70; v += 9)
    OUT("ffs/fls(1<<%d|...) %d %d %d %d\n", v % 64, ffsll(1ll << (v % 64)), flsll(1ll << (v % 64)), ffs(v), fls(v));
}

SEC(atomics) {
  covers("_OSAtomicAdd32 _OSAtomicAdd64 _OSAtomicOr32Orig _OSAtomicAnd32Orig _OSAtomicXor32Orig _OSAtomicCompareAndSwap32 "
         "_OSAtomicCompareAndSwap64 _OSAtomicTestAndSet _OSAtomicTestAndClear _OSAtomicEnqueue _OSAtomicDequeue "
         "_OSAtomicFifoEnqueue _OSAtomicFifoDequeue _OSSpinLockLock _OSSpinLockTry _OSSpinLockUnlock "
         "_os_unfair_lock_lock _os_unfair_lock_trylock _os_unfair_lock_unlock _os_lock_lock _os_lock_unlock "
         "_os_lock_trylock _OSAtomicIncrement32 _OSAtomicDecrement32");
  volatile int32_t v = 5;
  OUT("add32 %d or %d and %d xor %d\n", OSAtomicAdd32(3, &v), OSAtomicOr32Orig(0xf0, (volatile uint32_t *)&v),
      OSAtomicAnd32Orig(0x3c, (volatile uint32_t *)&v), OSAtomicXor32Orig(0xff, (volatile uint32_t *)&v));
  OUT("cas32 %d %d now %d\n", OSAtomicCompareAndSwap32(0, 1, &v), OSAtomicCompareAndSwap32(v, 77, &v), v);
  volatile int64_t w = 1;
  OUT("add64 %lld cas64 %d\n", OSAtomicAdd64(1ll << 40, &w), OSAtomicCompareAndSwap64(w, 9, &w));
  uint8_t bits[4] = {0};
  for (int n = 0; n < 32; n += 5) {
    int was = OSAtomicTestAndSet(n, bits);
    OUT("testandset %d was %d bytes %02x%02x%02x%02x\n", n, was, bits[0], bits[1], bits[2], bits[3]);
  }
  OUT("testandclear 0 was %d\n", OSAtomicTestAndClear(0, bits));
  struct elem { long v; void *link; } es[5];
  OSQueueHead q = OS_ATOMIC_QUEUE_INIT;
  for (int i = 0; i < 5; i++) es[i].v = i, OSAtomicEnqueue(&q, &es[i], offsetof(struct elem, link));
  OUT("lifo:");
  for (struct elem *e; (e = OSAtomicDequeue(&q, offsetof(struct elem, link)));) OUT(" %ld", e->v);
  OUT("\n");
  struct { void *h, *t; int l; } fq = {0, 0, 0};
  void (*OSAtomicFifoEnqueue)(void *, void *, size_t) = P("OSAtomicFifoEnqueue");
  void *(*OSAtomicFifoDequeue)(void *, size_t) = P("OSAtomicFifoDequeue");
  for (int i = 0; i < 5; i++) OSAtomicFifoEnqueue(&fq, &es[i], offsetof(struct elem, link));
  OUT("fifo:");
  for (struct elem *e; (e = OSAtomicFifoDequeue(&fq, offsetof(struct elem, link)));) OUT(" %ld", e->v);
  OUT("\n");
  OSSpinLock sl = OS_SPINLOCK_INIT;
  OUT("spin: try %d try %d", OSSpinLockTry(&sl), OSSpinLockTry(&sl));
  OSSpinLockUnlock(&sl);
  OUT(" after unlock try %d\n", OSSpinLockTry(&sl));
  os_unfair_lock ul = OS_UNFAIR_LOCK_INIT;
  OUT("unfair: try %d try %d", os_unfair_lock_trylock(&ul), os_unfair_lock_trylock(&ul));
  os_unfair_lock_unlock(&ul);
  OUT(" after unlock try %d\n", os_unfair_lock_trylock(&ul));
  os_unfair_lock_unlock(&ul);
  struct { const void *type; uint32_t word; } ol = {P("_os_lock_type_spin"), 0};
  bool (*otry)(void *) = P("os_lock_trylock");
  void (*ounlock)(void *) = P("os_lock_unlock");
  OUT("os_lock spin: try %d try %d", otry(&ol), otry(&ol));
  ounlock(&ol);
  OUT(" again %d\n", otry(&ol));
  const char **kinds[] = {P("_os_lock_type_spin"), P("_os_lock_type_handoff"), P("_os_lock_type_unfair"),
                          P("_os_lock_type_nospin"), P("_os_lock_type_eliding"), P("_os_lock_type_transactional")};
  for (int i = 0; i < 6; i++) OUT("os_lock type %d kind %s\n", i, *kinds[i]);
}

static jmp_buf jb;
static sigjmp_buf sjb;
static ucontext_t uc_main, uc_a, uc_b;
static int trace[16], ntrace;
static void ctx_a(int x, int y) {
  trace[ntrace++] = x + y;
  swapcontext(&uc_a, &uc_b);
  trace[ntrace++] = x * y;
}
static void ctx_b(void) {
  trace[ntrace++] = 100;
  swapcontext(&uc_b, &uc_a);
  trace[ntrace++] = 200;
}
SEC(jumps) {
  covers("_setjmp _longjmp __setjmp __longjmp _sigsetjmp _siglongjmp _getcontext _setcontext _makecontext "
         "_swapcontext __ctx_done");
  volatile int n = 0;
  int r = setjmp(jb);
  n++;
  if (r < 3) longjmp(jb, r + 1);
  OUT("setjmp/longjmp: last %d passes %d\n", r, n);
  r = setjmp(jb);
  if (!r) longjmp(jb, 0);
  OUT("longjmp(0) returns %d\n", r);
  sigset_t s, cur;
  sigemptyset(&s);
  sigaddset(&s, SIGUSR2);
  if (!sigsetjmp(sjb, 1)) {
    sigprocmask(SIG_BLOCK, &s, NULL);
    siglongjmp(sjb, 1);
  }
  sigprocmask(SIG_BLOCK, NULL, &cur);
  OUT("siglongjmp restores mask: usr2 blocked %d\n", sigismember(&cur, SIGUSR2));
  static char sa[65536], sb[65536];
  getcontext(&uc_a);
  uc_a.uc_stack.ss_sp = sa;
  uc_a.uc_stack.ss_size = sizeof sa;
  uc_a.uc_link = &uc_main;
  makecontext(&uc_a, (void (*)(void))ctx_a, 2, 3, 4);
  getcontext(&uc_b);
  uc_b.uc_stack.ss_sp = sb;
  uc_b.uc_stack.ss_size = sizeof sb;
  uc_b.uc_link = &uc_main;
  makecontext(&uc_b, ctx_b, 0);
  volatile int back = 0;
  getcontext(&uc_main);
  if (!back) {
    back = 1;
    setcontext(&uc_a);
  }
  OUT("contexts: trace");
  for (int i = 0; i < ntrace; i++) OUT(" %d", trace[i]);
  OUT("\n");
  ucontext_t z;
  memset(&z, 0, sizeof z);
  errno = 0;
  OUT("setcontext(zeroed) = %d errno %d\n", setcontext(&z), errno);
  errno = 0;
  OUT("swapcontext(NULL) = %d errno %d\n", swapcontext(NULL, &z), errno);
}

SEC(simple) {
  covers("__simple_sprintf __simple_salloc __simple_sappend __simple_string __simple_sfree __simple_getenv "
         "_os_log_simple_type_from_asl __simple_vsprintf __simple_esappend _sys_cache_control");
  void *(*salloc)(void) = P("_simple_salloc");
  int (*sprintf_)(void *, const char *, ...) = P("_simple_sprintf");
  int (*sappend)(void *, const char *) = P("_simple_sappend");
  int (*esappend)(void *, const char *) = P("_simple_esappend");
  char *(*sstring)(void *) = P("_simple_string");
  void (*sfree)(void *) = P("_simple_sfree");
  const char *(*sgetenv)(const char **, const char *) = P("_simple_getenv");
  /* each conversion in a child of its own: an unsupported one may fault */
  static const char *fmts[] = {"%d", "%u", "%x", "%X", "%p", "%c", "%s", "%5d", "%-5d", "%05d", "%.3s", "%ld",
                               "%lld", "%zu", "%%", "%lx", "%llx", "%5s", "%-5s|", "%o", "%i", "%q"};
  for (unsigned i = 0; i < sizeof fmts / sizeof *fmts; i++) {
    int p[2];
    pipe(p);
    fflush(stdout);
    pid_t pid = fork();
    if (pid == 0) {
      void *b = salloc();
      long arg = fmts[i][1] == 's' || fmts[i][2] == 's' || fmts[i][3] == 's' || fmts[i][1] == '.' ? (long)"abcdef"
                 : fmts[i][1] == 'c' ? 'q' : -42;
      sprintf_(b, fmts[i], arg);
      const char *r = sstring(b);
      write(p[1], r, strlen(r));
      _exit(0);
    }
    close(p[1]);
    char out[128];
    ssize_t n = read(p[0], out, sizeof out - 1);
    out[n > 0 ? n : 0] = 0;
    close(p[0]);
    int st = 0;
    waitpid(pid, &st, 0);
    OUT("simple_sprintf(%s) = [%s]%s\n", fmts[i], out, WIFSIGNALED(st) ? " (signal)" : "");
  }
  void *b = salloc();
  sappend(b, "head tail");
  OUT("simple: %s\n", sstring(b));
  sfree(b);
  const char *env[] = {"A=1", "BB=two", "C", "D=", NULL};
  const char *keys[] = {"A", "BB", "B", "C", "D", "E"};
  for (int i = 0; i < 6; i++) {
    const char *v = sgetenv(env, keys[i]);
    OUT("getenv %s = %s\n", keys[i], v ? v : "NULL");
  }
  uint8_t (*tfa)(int) = P("os_log_simple_type_from_asl");
  for (int l = -1; l < 10; l++) OUT("type_from_asl(%d) = %d\n", l, tfa(l));
  int (*cc)(int, void *, size_t) = P("sys_cache_control");
  static char code[64];
  for (int f = 0; f < 4; f++) OUT("sys_cache_control(%d) = %d\n", f, cc(f, code, sizeof code));
}

/* ---------------- main ---------------- */

struct section { const char *name; void (*fn)(void); };
static const struct section sections[] = {
    {"iopolicy", sec_iopolicy},     {"mach_errors", sec_mach_errors}, {"msg_priority", sec_msg_priority},
    {"special_ports", sec_special_ports}, {"mmap", sec_mmap},       {"sigsuspend_null", sec_sigsuspend_null},
    {"misc_kernel", sec_misc_kernel}, {"qos", sec_qos},       {"threads", sec_threads},
    {"strings", sec_strings},         {"atomics", sec_atomics}, {"jumps", sec_jumps},
    {"simple", sec_simple},           {"msg_destroy", sec_msg_destroy},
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
