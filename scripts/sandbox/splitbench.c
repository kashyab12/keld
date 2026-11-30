// Round trip of one guest call: Sable today (in-process SIGSYS) against the
// split address space of docs/sandboxing.md section 7 (the guest in its own
// process, Sable's personality in a supervisor). Linux arm64 only.
//
// Build: gcc -O2 -pthread -o splitbench splitbench.c   Run: ./splitbench [N]
// Prints "name ns_per_call" lines. Each guest call is `getpgid` (trapped by
// seccomp where a mode needs a trap); the supervisor's "work" is one store.
//
//   inproc_sigsys       seccomp RET_TRAP -> SIGSYS handler in the same process
//                       (what Sable does today for every Darwin call)
//   split_sigsys_futex  SIGSYS in the guest, request through a shared page,
//                       futex doorbell to a supervisor process and back
//   split_sigsys_spin   the same, both sides spinning on the shared slot
//   split_sigsys_hybrid spin up to 20 us, then sleep on the futex
//   split_direct_futex  no signal: the guest's svc rewritten to a call into a
//                       stub (as the native backend does), futex doorbell
//   split_direct_hybrid the same, spinning up to 20 us before sleeping
//   split_direct_spin   the same, spinning
//   user_notif          seccomp RET_USER_NOTIF: the kernel parks the thread
//                       and the supervisor answers through the listener fd
//   vm_readv_64/_4096   process_vm_readv of another process's memory (the
//                       supervisor reading guest memory it does not map)
//   proc_mem_pread_64   the same through /proc/PID/mem
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <sys/uio.h>
#include <linux/filter.h>
#include <linux/futex.h>
#include <linux/seccomp.h>
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <ucontext.h>
#include <unistd.h>

#define NR_TRAPPED SYS_getpgid

struct slot {
    _Alignas(64) atomic_int state; // 0 idle, 1 request, 2 reply
    long nr, args[6], ret;
    _Alignas(64) atomic_int quit;
};

static struct slot *S;
static int mode_spin, mode_hybrid;

static double now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec * 1e9 + t.tv_nsec;
}

static long futex(atomic_int *a, int op, int v) {
    return syscall(SYS_futex, a, op, v, NULL, NULL, 0);
}

static void pin(int cpu) {
    cpu_set_t s;
    CPU_ZERO(&s);
    CPU_SET(cpu, &s);
    sched_setaffinity(0, sizeof s, &s);
}

static inline void relax(void) { __asm__ volatile("yield" ::: "memory"); }

// wait until *a == want: spin, hybrid or futex
static void wait_for(atomic_int *a, int want) {
    if (mode_spin) {
        while (atomic_load_explicit(a, memory_order_acquire) != want) relax();
        return;
    }
    if (mode_hybrid) {
        double t0 = now();
        while (atomic_load_explicit(a, memory_order_acquire) != want) {
            relax();
            if (now() - t0 > 20000) break;
        }
    }
    int v;
    while ((v = atomic_load_explicit(a, memory_order_acquire)) != want) futex(a, FUTEX_WAIT, v);
}

static void post(atomic_int *a, int v) {
    atomic_store_explicit(a, v, memory_order_release);
    if (!mode_spin) futex(a, FUTEX_WAKE, 1);
}

// guest side of one call through the shared slot
static long call(long nr, long a0) {
    S->nr = nr;
    S->args[0] = a0;
    post(&S->state, 1);
    wait_for(&S->state, 2);
    long r = S->ret;
    atomic_store_explicit(&S->state, 0, memory_order_relaxed);
    return r;
}

static void supervisor(void) {
    pin(3);
    for (;;) {
        if (mode_spin || mode_hybrid) {
            while (atomic_load_explicit(&S->state, memory_order_acquire) != 1) {
                if (atomic_load(&S->quit)) _exit(0);
                relax();
            }
        } else {
            int v;
            while ((v = atomic_load_explicit(&S->state, memory_order_acquire)) != 1) {
                if (atomic_load(&S->quit)) _exit(0);
                futex(&S->state, FUTEX_WAIT, v);
            }
        }
        S->ret = S->nr + S->args[0]; // Sable's work would go here
        post(&S->state, 2);
    }
}

static void on_sigsys_inproc(int sig, siginfo_t *si, void *ucv) {
    ucontext_t *uc = ucv;
    uc->uc_mcontext.regs[0] = uc->uc_mcontext.regs[8] + uc->uc_mcontext.regs[0];
}

static void on_sigsys_split(int sig, siginfo_t *si, void *ucv) {
    ucontext_t *uc = ucv;
    uc->uc_mcontext.regs[0] = call(uc->uc_mcontext.regs[8], uc->uc_mcontext.regs[0]);
}

static int install(unsigned action, int flags) {
    struct sock_filter f[] = {
        BPF_STMT(BPF_LD | BPF_W | BPF_ABS, offsetof(struct seccomp_data, nr)),
        BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, NR_TRAPPED, 0, 1),
        BPF_STMT(BPF_RET | BPF_K, action),
        BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ALLOW),
    };
    struct sock_fprog p = {4, f};
    prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
    return syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER, flags, &p);
}

static void handler(void (*h)(int, siginfo_t *, void *)) {
    struct sigaction sa = {0};
    sa.sa_sigaction = h;
    sa.sa_flags = SA_SIGINFO | SA_NODEFER;
    sigaction(SIGSYS, &sa, 0);
}

static void report(const char *name, double t0, long n) {
    printf("%s %.0f\n", name, (now() - t0) / n);
    fflush(stdout);
}

static void guest_loop(const char *name, long n, int direct) {
    long sink = 0;
    for (long i = 0; i < n / 10; i++) sink += direct ? call(NR_TRAPPED, i) : syscall(NR_TRAPPED, i);
    double t0 = now();
    for (long i = 0; i < n; i++) sink += direct ? call(NR_TRAPPED, i) : syscall(NR_TRAPPED, i);
    report(name, t0, n);
    if (sink == 42) puts("");
}

// One mode in a fresh guest process (filters cannot be removed).
static void run(const char *name, long n, int spin, int hybrid, int direct, int split) {
    mode_spin = spin;
    mode_hybrid = hybrid;
    memset(S, 0, sizeof *S);
    pid_t sup = -1;
    if (split) {
        sup = fork();
        if (sup == 0) supervisor();
    }
    pid_t g = fork();
    if (g == 0) {
        pin(2);
        if (!direct) {
            handler(split ? on_sigsys_split : on_sigsys_inproc);
            install(SECCOMP_RET_TRAP, 0);
        }
        guest_loop(name, n, direct);
        _exit(0);
    }
    int st;
    waitpid(g, &st, 0);
    if (split) {
        atomic_store(&S->quit, 1);
        S->state = 1;
        futex(&S->state, FUTEX_WAKE, 1);
        waitpid(sup, &st, 0);
    }
}

// SECCOMP_RET_USER_NOTIF: the guest installs the filter and hands the
// listener to the supervisor (here: its parent) over a socketpair.
static void run_user_notif(long n) {
    int sv[2];
    socketpair(AF_UNIX, SOCK_STREAM, 0, sv);
    pid_t g = fork();
    if (g == 0) {
        pin(2);
        int fd = install(SECCOMP_RET_USER_NOTIF, SECCOMP_FILTER_FLAG_NEW_LISTENER);
        if (fd < 0) {
            perror("user_notif");
            _exit(1);
        }
        char c = 0;
        struct iovec io = {&c, 1};
        char ctl[CMSG_SPACE(sizeof(int))] = {0};
        struct msghdr m = {.msg_iov = &io, .msg_iovlen = 1, .msg_control = ctl, .msg_controllen = sizeof ctl};
        struct cmsghdr *cm = CMSG_FIRSTHDR(&m);
        cm->cmsg_level = SOL_SOCKET;
        cm->cmsg_type = SCM_RIGHTS;
        cm->cmsg_len = CMSG_LEN(sizeof(int));
        memcpy(CMSG_DATA(cm), &fd, sizeof fd);
        sendmsg(sv[0], &m, 0);
        close(fd);
        guest_loop("user_notif", n, 0);
        _exit(0);
    }
    pin(3);
    char c;
    struct iovec io = {&c, 1};
    char ctl[CMSG_SPACE(sizeof(int))];
    struct msghdr m = {.msg_iov = &io, .msg_iovlen = 1, .msg_control = ctl, .msg_controllen = sizeof ctl};
    if (recvmsg(sv[1], &m, 0) <= 0) return;
    int fd;
    memcpy(&fd, CMSG_DATA(CMSG_FIRSTHDR(&m)), sizeof fd);
    struct seccomp_notif req;
    struct seccomp_notif_resp resp;
    for (;;) {
        memset(&req, 0, sizeof req);
        if (ioctl(fd, SECCOMP_IOCTL_NOTIF_RECV, &req) != 0) break;
        resp.id = req.id;
        resp.val = req.data.nr + (long)req.data.args[0];
        resp.error = 0;
        resp.flags = 0;
        if (ioctl(fd, SECCOMP_IOCTL_NOTIF_SEND, &resp) != 0 && errno != ENOENT) break;
    }
    int st;
    waitpid(g, &st, 0);
}

int main(int argc, char **argv) {
    long n = argc > 1 ? atol(argv[1]) : 200000;
    S = mmap(0, 4096, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    run("inproc_sigsys", n, 0, 0, 0, 0);
    run("split_sigsys_futex", n / 4, 0, 0, 0, 1);
    run("split_sigsys_hybrid", n / 4, 0, 1, 0, 1);
    run("split_sigsys_spin", n, 1, 0, 0, 1);
    run("split_direct_futex", n / 4, 0, 0, 1, 1);
    run("split_direct_hybrid", n, 0, 1, 1, 1);
    run("split_direct_spin", n, 1, 0, 1, 1);
    run_user_notif(n / 4);
    // reading a child's memory without a shared mapping
    static char buf[4096] = {1};
    pid_t c = fork();
    if (c == 0) {
        pause();
        _exit(0);
    }
    usleep(10000);
    char out[4096];
    for (int size = 64; size <= 4096; size *= 64) {
        struct iovec l = {out, (size_t)size}, r = {buf, (size_t)size};
        double t0 = now();
        for (long i = 0; i < n / 4; i++) syscall(SYS_process_vm_readv, c, &l, 1, &r, 1, 0);
        printf("vm_readv_%d %.0f\n", size, (now() - t0) / (n / 4));
    }
    char path[64];
    snprintf(path, sizeof path, "/proc/%d/mem", c);
    int mf = open(path, O_RDONLY);
    double t0 = now();
    for (long i = 0; i < n / 4; i++) pread(mf, out, 64, (long)buf);
    printf("proc_mem_pread_64 %.0f\n", (now() - t0) / (n / 4));
    kill(c, SIGKILL);
    waitpid(c, 0, 0);
    return 0;
}
