// Prints what a program can observe of libsystem_kernel, libsystem_platform
// and libsystem_pthread: values, error codes and orderings that do not depend
// on the machine. Sable's own libraries must print the same as Apple's.
#import <Foundation/Foundation.h>
#include <errno.h>
#include <fcntl.h>
#include <libkern/OSAtomic.h>
#include <mach/mach.h>
#include <mach/mach_time.h>
#include <os/lock.h>
#include <pthread.h>
#include <sched.h>
#include <setjmp.h>
#include <string.h>
#include <sys/qos.h>
#include <unistd.h>

extern int __unix_conforming;

/* Worker threads write their line here; the main thread prints it once the
 * worker is joined or has signalled, so the output order is fixed. */
static char worker_line[256];
static dispatch_semaphore_t worker_done;

static void *thread_qos(void *arg) {
  (void)arg;
  qos_class_t q = qos_class_self();
  snprintf(worker_line, sizeof(worker_line), "thread: main=%d qos=0x%x stack=%zu\n", pthread_main_np(), q,
           pthread_get_stacksize_np(pthread_self()));
  return (void *)42;
}

static void *thread_named(void *arg) {
  pthread_setname_np("probe.named");
  char name[64] = {0};
  pthread_getname_np(pthread_self(), name, sizeof(name));
  snprintf(worker_line, sizeof(worker_line), "name: %s long=%d\n", name,
           pthread_setname_np("0123456789012345678901234567890123456789012345678901234567890123456789"));
  if (arg) dispatch_semaphore_signal((__bridge dispatch_semaphore_t)arg);
  return NULL;
}

static int dtor_calls;
static void dtor(void *v) {
  (void)v;
  dtor_calls++;
}
static void *thread_tsd(void *key) {
  pthread_setspecific(*(pthread_key_t *)key, (void *)1);
  return NULL;
}

static pthread_once_t once = PTHREAD_ONCE_INIT;
static int once_runs;
static void once_fn(void) { once_runs++; }

int main(void) {
  @autoreleasepool {
    setvbuf(stdout, NULL, _IOLBF, 0);
    printf("main: main=%d qos-main=0x%x qos-self=0x%x conforming=%d\n", pthread_main_np(), qos_class_main(),
           qos_class_self(), __unix_conforming);
    printf("sched: min=%d max=%d\n", sched_get_priority_min(SCHED_OTHER), sched_get_priority_max(SCHED_OTHER));
    int policy = -1;
    struct sched_param sp = {0};
    pthread_getschedparam(pthread_self(), &policy, &sp);
    printf("schedparam: policy=%d priority=%d\n", policy, sp.sched_priority);

    pthread_attr_t a;
    pthread_attr_init(&a);
    size_t ss = 0, gs = 0;
    int ds = -1, inh = -1, scope = -1;
    pthread_attr_getstacksize(&a, &ss);
    pthread_attr_getguardsize(&a, &gs);
    pthread_attr_getdetachstate(&a, &ds);
    pthread_attr_getinheritsched(&a, &inh);
    pthread_attr_getscope(&a, &scope);
    qos_class_t aq = 1;
    int arel = 9;
    pthread_attr_get_qos_class_np(&a, &aq, &arel);
    printf("attr: stack=%zu guard=%zu detach=%d inherit=%d scope=%d qos=0x%x relpri=%d\n", ss, gs, ds, inh, scope, aq,
           arel);
    printf("attr-errors: small=%d odd=%d scope-process=%d\n", pthread_attr_setstacksize(&a, 100),
           pthread_attr_setstacksize(&a, 16384 * 3 + 1), pthread_attr_setscope(&a, PTHREAD_SCOPE_PROCESS));

    pthread_t t;
    void *ret = NULL;
    pthread_create(&t, NULL, thread_qos, NULL);
    int jn = pthread_join(t, &ret);
    fputs(worker_line, stdout);
    printf("join: %d ret=%ld self-join=%d\n", jn, (long)ret, pthread_join(pthread_self(), NULL));
    pthread_attr_set_qos_class_np(&a, QOS_CLASS_UTILITY, -3);
    pthread_attr_get_qos_class_np(&a, &aq, &arel);
    printf("attr-qos: 0x%x %d\n", aq, arel);
    pthread_attr_setstacksize(&a, 1024 * 1024);
    pthread_create(&t, &a, thread_qos, NULL);
    pthread_join(t, NULL);
    fputs(worker_line, stdout);
    pthread_create(&t, NULL, thread_named, NULL);
    pthread_join(t, NULL);
    fputs(worker_line, stdout);
    pthread_attr_setdetachstate(&a, PTHREAD_CREATE_DETACHED);
    worker_done = dispatch_semaphore_create(0);
    pthread_create(&t, &a, thread_named, (__bridge void *)worker_done);
    dispatch_semaphore_wait(worker_done, DISPATCH_TIME_FOREVER);
    fputs(worker_line, stdout);

    pthread_key_t k1, k2;
    pthread_key_create(&k1, dtor);
    pthread_key_create(&k2, NULL);
    printf("keys: consecutive=%d\n", (int)(k2 - k1));
    pthread_create(&t, NULL, thread_tsd, &k1);
    pthread_join(t, NULL);
    printf("tsd: dtor-calls=%d delete=%d delete-again=%d\n", dtor_calls, pthread_key_delete(k2),
           pthread_key_delete(k2));
    pthread_once(&once, once_fn);
    pthread_once(&once, once_fn);
    printf("once: %d\n", once_runs);

    pthread_mutex_t m = PTHREAD_MUTEX_INITIALIZER;
    pthread_mutexattr_t ma;
    pthread_mutexattr_init(&ma);
    int ty = -1;
    pthread_mutexattr_gettype(&ma, &ty);
    printf("mutex: default-type=%d lock=%d trylock=%d unlock=%d unlock-again=%d\n", ty, pthread_mutex_lock(&m),
           pthread_mutex_trylock(&m), pthread_mutex_unlock(&m), pthread_mutex_unlock(&m));
    pthread_mutexattr_settype(&ma, PTHREAD_MUTEX_ERRORCHECK);
    pthread_mutex_t me;
    pthread_mutex_init(&me, &ma);
    printf("errorcheck: lock=%d relock=%d unlock=%d unlock-again=%d\n", pthread_mutex_lock(&me),
           pthread_mutex_lock(&me), pthread_mutex_unlock(&me), pthread_mutex_unlock(&me));
    pthread_mutexattr_settype(&ma, PTHREAD_MUTEX_RECURSIVE);
    pthread_mutex_t mr;
    pthread_mutex_init(&mr, &ma);
    int r1 = pthread_mutex_lock(&mr), r2 = pthread_mutex_lock(&mr), r3 = pthread_mutex_trylock(&mr);
    int u1 = pthread_mutex_unlock(&mr), u2 = pthread_mutex_unlock(&mr), u3 = pthread_mutex_unlock(&mr);
    printf("recursive: %d %d %d / %d %d %d / again=%d destroy=%d\n", r1, r2, r3, u1, u2, u3, pthread_mutex_unlock(&mr),
           pthread_mutex_destroy(&mr));
    pthread_mutex_lock(&me);
    printf("destroy-locked: %d\n", pthread_mutex_destroy(&me));
    pthread_mutex_unlock(&me);
    pthread_mutex_t bad;
    memset(&bad, 0x5a, sizeof(bad));
    printf("garbage-mutex: %d\n", pthread_mutex_lock(&bad));

    pthread_cond_t c = PTHREAD_COND_INITIALIZER;
    struct timespec rel = {0, 20 * 1000 * 1000};
    pthread_mutex_lock(&m);
    printf("cond: relative=%d", pthread_cond_timedwait_relative_np(&c, &m, &rel));
    struct timespec past = {1, 0};
    printf(" past=%d signal=%d broadcast=%d\n", pthread_cond_timedwait(&c, &m, &past), pthread_cond_signal(&c),
           pthread_cond_broadcast(&c));
    pthread_mutex_unlock(&m);

    pthread_rwlock_t rw = PTHREAD_RWLOCK_INITIALIZER;
    int w = pthread_rwlock_wrlock(&rw), tr = pthread_rwlock_tryrdlock(&rw), tw = pthread_rwlock_trywrlock(&rw);
    int ww = pthread_rwlock_wrlock(&rw), wu = pthread_rwlock_unlock(&rw);
    int rr1 = pthread_rwlock_rdlock(&rw), rr2 = pthread_rwlock_rdlock(&rw), rtw = pthread_rwlock_trywrlock(&rw);
    int ru1 = pthread_rwlock_unlock(&rw), ru2 = pthread_rwlock_unlock(&rw);
    printf("rwlock: %d %d %d %d %d / %d %d %d %d %d\n", w, tr, tw, ww, wu, rr1, rr2, rtw, ru1, ru2);

    os_unfair_lock ul = OS_UNFAIR_LOCK_INIT;
    os_unfair_lock_lock(&ul);
    bool tl = os_unfair_lock_trylock(&ul);
    os_unfair_lock_assert_owner(&ul);
    os_unfair_lock_unlock(&ul);
    bool tl2 = os_unfair_lock_trylock(&ul);
    os_unfair_lock_unlock(&ul);
    printf("unfair: trylock-held=%d trylock-free=%d\n", tl, tl2);

#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    int32_t v32 = 5;
    int64_t v64 = 1ll << 40;
    uint8_t bits[2] = {0, 0};
    printf("atomic: add=%d inc=%d dec=%d and=%d or=%d xor=%d orig=%d cas=%d,%d add64=%lld\n", OSAtomicAdd32(3, &v32),
           OSAtomicIncrement32(&v32), OSAtomicDecrement32(&v32), OSAtomicAnd32(6, (volatile uint32_t *)&v32),
           OSAtomicOr32(1, (volatile uint32_t *)&v32), OSAtomicXor32(3, (volatile uint32_t *)&v32),
           OSAtomicOr32Orig(8, (volatile uint32_t *)&v32), OSAtomicCompareAndSwap32(14, 1, &v32),
           OSAtomicCompareAndSwap32(14, 1, &v32), OSAtomicAdd64(5, &v64));
    bool b0 = OSAtomicTestAndSet(0, bits), b9 = OSAtomicTestAndSet(9, bits), b9b = OSAtomicTestAndSet(9, bits);
    printf("testandset: %d %d %d bytes=%02x %02x clear=%d\n", b0, b9, b9b, bits[0], bits[1],
           OSAtomicTestAndClear(0, bits));
    struct elem { long v; void *link; } e1 = {1, 0}, e2 = {2, 0};
    OSQueueHead q = OS_ATOMIC_QUEUE_INIT;
    OSAtomicEnqueue(&q, &e1, offsetof(struct elem, link));
    OSAtomicEnqueue(&q, &e2, offsetof(struct elem, link));
    struct elem *d1 = OSAtomicDequeue(&q, offsetof(struct elem, link));
    struct elem *d2 = OSAtomicDequeue(&q, offsetof(struct elem, link));
    printf("queue: %ld %ld empty=%d\n", d1->v, d2->v, OSAtomicDequeue(&q, offsetof(struct elem, link)) == NULL);
    OSSpinLock sl = OS_SPINLOCK_INIT;
    bool st1 = OSSpinLockTry(&sl), st2 = OSSpinLockTry(&sl);
    OSSpinLockUnlock(&sl);
    printf("spinlock: %d %d\n", st1, st2);
#pragma clang diagnostic pop

    jmp_buf jb;
    volatile int jumps = 0;
    int jr = setjmp(jb);
    if (jumps++ < 2) longjmp(jb, jumps == 1 ? 0 : 7);
    sigjmp_buf sj;
    int sr = sigsetjmp(sj, 1);
    if (sr == 0) siglongjmp(sj, 3);
    printf("setjmp: last=%d jumps=%d sig=%d\n", jr, jumps, sr);

    char buf[32];
    unsigned pat4 = 0x64636261;
    memset(buf, 0, sizeof(buf));
    memset_pattern4(buf, &pat4, 11);
    size_t lc = strlcpy(buf + 16, "longer than eight", 8);
    size_t la = strlcat(buf + 16, "XYZ", 12);
    printf("string: pattern=%s strlcpy=%zu strlcat=%zu (%s) cmp=%d,%d memcmp=%d\n", buf, lc, la, buf + 16,
           strcmp("abc", "abd") < 0, strncmp("abcx", "abcy", 3), memcmp("\x01\xff", "\x01\x01", 2) > 0);
    char mc[8] = {0};
    void *mp = memccpy(mc, "hello", 'l', 5);
    printf("memccpy: %s %ld fls=%d,%d,%d ffs=%d\n", mc, (long)((char *)mp - mc), fls(0), fls(0x80), flsll(1ll << 40),
           ffs(0x30));
    char ov[16] = "0123456789";
    memmove(ov + 2, ov, 8);
    memmove(ov, ov + 3, 5);
    printf("memmove: %s strstr=%s strchr=%s\n", ov, strstr("needle in haystack", "in h"), strchr("a/b/c", '/'));

    errno = 0;
    int fd = open("/nonexistent/sable-probe", O_RDONLY);
    int open_errno = errno;
    fd = open("/", O_RDONLY | O_DIRECTORY);
    int fl = fcntl(fd, F_GETFD);
    int fl2 = fcntl(fd, F_SETFD, FD_CLOEXEC);
    printf("errno: open=%d %d after-success=%d fcntl=%d,%d,%d\n", fd > 0 ? 0 : -1, open_errno, errno, fl, fl2,
           fcntl(fd, F_GETFD));
    close(fd);
    printf("close-bad: %d %d\n", close(-5), errno);
    int pfd[2];
    printf("pipe: %d distinct=%d\n", pipe(pfd), pfd[0] != pfd[1]);
    write(pfd[1], "x", 1);
    char pc = 0;
    read(pfd[0], &pc, 1);
    printf("pipe-io: %c\n", pc);

    printf("mach: page=%lu kpage=%lu shift=%d task=%d strings=%s|%s|%s\n", (unsigned long)vm_page_size,
           (unsigned long)vm_kernel_page_size, vm_page_shift, MACH_PORT_VALID(mach_task_self()),
           mach_error_string(KERN_INVALID_ARGUMENT), mach_error_string(MACH_SEND_INVALID_DEST),
           mach_error_string(MIG_BAD_ID));
    mach_port_t port = MACH_PORT_NULL;
    kern_return_t kr = mach_port_allocate(mach_task_self(), MACH_PORT_RIGHT_RECEIVE, &port);
    mach_port_type_t ptype = 0;
    kern_return_t kr2 = mach_port_type(mach_task_self(), port, &ptype);
    printf("port: %d %d receive=%d destroy=%d\n", kr, kr2, (ptype & MACH_PORT_TYPE_RECEIVE) != 0,
           mach_port_mod_refs(mach_task_self(), port, MACH_PORT_RIGHT_RECEIVE, -1));
    vm_address_t va = 0;
    kr = vm_allocate(mach_task_self(), &va, 3 * vm_page_size, VM_FLAGS_ANYWHERE);
    ((char *)va)[0] = 1;
    printf("vm: %d aligned=%d dealloc=%d\n", kr, (va & (vm_page_size - 1)) == 0,
           vm_deallocate(mach_task_self(), va, 3 * vm_page_size));
    semaphore_t sem;
    semaphore_create(mach_task_self(), &sem, SYNC_POLICY_FIFO, 0);
    semaphore_signal(sem);
    mach_timespec_t zero = {0, 0};
    kern_return_t w1 = semaphore_wait(sem), w2 = semaphore_timedwait(sem, zero);
    printf("semaphore: %d %d destroy=%d\n", w1, w2, semaphore_destroy(mach_task_self(), sem));
    uint64_t t1 = mach_absolute_time(), t2 = mach_absolute_time();
    printf("time: monotonic=%d continuous>=abs=%d\n", t2 >= t1, mach_continuous_time() >= t1);
    uint64_t tid = 0;
    printf("threadid: %d nonzero=%d port=%d\n", pthread_threadid_np(NULL, &tid), tid != 0,
           MACH_PORT_VALID(pthread_mach_thread_np(pthread_self())));

    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
      printf("dispatch-utility: qos=0x%x main=%d\n", qos_class_self(), pthread_main_np());
      dispatch_semaphore_signal(done);
    });
    dispatch_semaphore_wait(done, DISPATCH_TIME_FOREVER);
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0), ^{
      printf("dispatch-default: qos=0x%x\n", qos_class_self());
      dispatch_semaphore_signal(done);
    });
    dispatch_semaphore_wait(done, DISPATCH_TIME_FOREVER);
    dispatch_queue_t serial = dispatch_queue_create("probe.serial", DISPATCH_QUEUE_SERIAL);
    dispatch_sync(serial, ^{
      printf("dispatch-sync: main=%d qos=0x%x\n", pthread_main_np(), qos_class_self());
    });
    dispatch_async(dispatch_get_main_queue(), ^{
      printf("main-queue: main=%d qos=0x%x\n", pthread_main_np(), qos_class_self());
      exit(0);
    });
    dispatch_main();
  }
}
