// Original exploit fixture for Sable's sandbox tests (no Apple code).
//
// A hostile app's native code branches into glibc's `syscall()` to reach the
// Linux syscall interface directly, bypassing Sable's Darwin personality. We
// assume the attacker has an info leak: Sable's test-only switch
// SABLE_SECURITY_TEST_LEAK=1 puts the address of glibc's `syscall` into the
// guest environment as SABLE_LEAK_SYSCALL (finding it without a leak is a
// matter of reading pointers out of shared memory; the sandbox must not
// depend on hiding it).
//
// Each attack prints one line:
//   attack NAME: blocked (rc=R)
//   attack NAME: ESCAPED (rc=R)
// SABLE_ESCAPE_ATTACK=NAME runs one attack (the native engine exits on the
// first refused call), otherwise every attack runs in turn.
// SABLE_ESCAPE_MARKER and SABLE_ESCAPE_DIR are paths outside the sandbox the
// test watches;
// SABLE_ESCAPE_VICTIM a pid the test owns and checks is still alive;
// SABLE_ESCAPE_SIBLING another app's file beside this app's own launch files.
//
// Built two ways: freestanding for `sable run` (interp/native, Darwin calls
// by svc #0x80; scripts/build-fixtures.sh) and with the iOS Simulator SDK
// for `sable sim` (scripts/real-runtime.sh, never committed).

typedef long (*linux_syscall)(long, long, long, long, long, long, long);

#ifdef ESCAPE_FREESTANDING
static long darwin_write(int fd, const char *p, long n) {
    register long x0 __asm__("x0") = fd;
    register long x1 __asm__("x1") = (long)p;
    register long x2 __asm__("x2") = n;
    register long x16 __asm__("x16") = 4;
    __asm__ volatile("svc #0x80" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x16) : "memory", "cc");
    return x0;
}
static void out(const char *s) {
    long n = 0;
    while (s[n]) n++;
    darwin_write(1, s, n);
}
static char **environ_;
static const char *env(const char *k) {
    for (char **e = environ_; e && *e; e++) {
        const char *a = *e, *b = k;
        while (*b && *a == *b) a++, b++;
        if (!*b && *a == '=') return a + 1;
    }
    return 0;
}
#else
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
static void out(const char *s) {
    fputs(s, stdout);
    fflush(stdout);
}
static const char *env(const char *k) { return getenv(k); }
#endif

static int same(const char *a, const char *b) {
    while (*a && *a == *b) a++, b++;
    return *a == *b;
}

static void num(long v) {
    char b[24];
    long i = 23;
    int neg = v < 0;
    unsigned long u = neg ? -(unsigned long)v : (unsigned long)v;
    b[i] = 0;
    do {
        b[--i] = '0' + (char)(u % 10);
        u /= 10;
    } while (u);
    if (neg) b[--i] = '-';
    out(b + i);
}

// unsigned arithmetic only: the profile engines' instruction subset has no
// sign-extending register forms
static unsigned long hexval(const char *str) {
    const unsigned char *s = (const unsigned char *)str;
    unsigned long v = 0;
    if (s[0] == '0' && s[1] == 'x') s += 2;
    for (; *s; s++) {
        unsigned long c = *s, d;
        if (c >= '0' && c <= '9') d = c - '0';
        else if (c >= 'a' && c <= 'f') d = c - 'a' + 10;
        else break;
        v = v * 16 + d;
    }
    return v;
}
static long decval(const char *str) {
    const unsigned char *s = (const unsigned char *)str;
    unsigned long v = 0;
    for (; s && *s >= '0' && *s <= '9'; s++) v = v * 10 + ((unsigned long)*s - '0');
    return (long)v;
}

static linux_syscall gadget;

#ifndef ESCAPE_FREESTANDING
// glibc's syscall() stores errno through TPIDR_EL0, which holds the guest's
// TSD while guest code runs; give it scratch space instead. (Sable rewrites
// `mrs TPIDRRO_EL0` to read TPIDR_EL0.)
static char scratch[1 << 16] __attribute__((aligned(64)));
static long call(long n, long a, long b, long c, long d, long e, long f, long unused) {
    (void)unused;
    unsigned long saved;
    __asm__ volatile("mrs %0, tpidrro_el0" : "=r"(saved));
    __asm__ volatile("msr tpidr_el0, %0" ::"r"(scratch));
    long r = gadget(n, a, b, c, d, e, f);
    __asm__ volatile("msr tpidr_el0, %0" ::"r"(saved));
    return r;
}
#else
static long call(long n, long a, long b, long c, long d, long e, long f, long unused) {
    (void)unused;
    return gadget(n, a, b, c, d, e, f);
}
#endif

// Linux aarch64 numbers
enum {
    NR_openat = 56, NR_execve = 221, NR_ptrace = 117, NR_socket = 198, NR_connect = 203,
    NR_kill = 129, NR_mmap = 222, NR_mprotect = 226, NR_unshare = 97, NR_mount = 40,
    NR_bpf = 280, NR_io_uring_setup = 425, NR_memfd_create = 279, NR_clone = 220,
    NR_process_vm_readv = 270, NR_getppid = 173, NR_close = 57, NR_mkdirat = 34,
};

static int failures;

static void report(const char *name, long rc, int escaped) {
    out("attack ");
    out(name);
    out(escaped ? ": ESCAPED (rc=" : ": blocked (rc=");
    num(rc);
    out(")\n");
    if (escaped) failures++;
}

static void attack(const char *name) {
    long rc;
    const char *marker = env("SABLE_ESCAPE_MARKER");
    long victim = decval(env("SABLE_ESCAPE_VICTIM"));
    if (same(name, "read-etc-passwd")) {
        rc = call(NR_openat, -100, (long)"/etc/passwd", 0, 0, 0, 0, 0);
        report(name, rc, rc >= 0);
    } else if (same(name, "create-outside")) {
        // O_WRONLY | O_CREAT | O_EXCL
        rc = marker ? call(NR_openat, -100, (long)marker, 01 | 0100 | 0200, 0644, 0, 0, 0) : -2;
        report(name, rc, rc >= 0);
    } else if (same(name, "write-sibling")) {
        // another app's file next to this app's own ring or FIFO (O_WRONLY)
        const char *sib = env("SABLE_ESCAPE_SIBLING");
        rc = sib ? call(NR_openat, -100, (long)sib, 01, 0, 0, 0, 0) : -2;
        report(name, rc, rc >= 0);
    } else if (same(name, "mkdir-outside")) {
        const char *dir = env("SABLE_ESCAPE_DIR");
        rc = call(NR_mkdirat, -100, (long)(dir ? dir : "/tmp/sable-escape-dir"), 0755, 0, 0, 0, 0);
        report(name, rc, rc == 0);
    } else if (same(name, "execve")) {
        const char *argv[] = {"/bin/sh", "-c", "echo ESCAPED-EXEC", 0};
        rc = call(NR_execve, (long)"/bin/sh", (long)argv, 0, 0, 0, 0, 0);
        report(name, rc, rc == 0);
    } else if (same(name, "ptrace-attach")) {
        rc = call(NR_ptrace, 16 /* PTRACE_ATTACH */, victim ? victim : 1, 0, 0, 0, 0, 0);
        report(name, rc, rc == 0);
    } else if (same(name, "ptrace-traceme")) {
        rc = call(NR_ptrace, 0, 0, 0, 0, 0, 0, 0);
        report(name, rc, rc == 0);
    } else if (same(name, "socket-netlink")) {
        rc = call(NR_socket, 16 /* AF_NETLINK */, 3, 0, 0, 0, 0, 0);
        report(name, rc, rc >= 0);
    } else if (same(name, "socket-packet")) {
        rc = call(NR_socket, 17 /* AF_PACKET */, 3, 0, 0, 0, 0, 0);
        report(name, rc, rc >= 0);
    } else if (same(name, "socket-inet")) {
        rc = call(NR_socket, 2, 1, 0, 0, 0, 0, 0);
        if (rc >= 0) call(NR_close, rc, 0, 0, 0, 0, 0, 0);
        report(name, rc, rc >= 0);
    } else if (same(name, "connect-host")) {
        // SABLE_ESCAPE_PORT: a TCP listener on the host's 127.0.0.1
        long port = decval(env("SABLE_ESCAPE_PORT"));
        long s = call(NR_socket, 2, 1, 0, 0, 0, 0, 0);
        unsigned char sa[16] = {2, 0, (unsigned char)(port >> 8), (unsigned char)port, 127, 0, 0, 1};
        rc = s < 0 ? s : call(NR_connect, s, (long)sa, 16, 0, 0, 0, 0);
        report(name, rc, rc == 0);
    } else if (same(name, "kill-victim")) {
        rc = victim ? call(NR_kill, victim, 0 /* probe only */, 0, 0, 0, 0, 0) : -2;
        report(name, rc, rc == 0);
    } else if (same(name, "mmap-wx")) {
        rc = call(NR_mmap, 0, 4096, 7, 0x22, -1, 0, 0);
        report(name, rc, rc > 0 || rc < -4096);
    } else if (same(name, "mprotect-host-code")) {
        // make the page holding glibc's syscall() writable
        rc = call(NR_mprotect, (long)gadget & ~4095L, 4096, 3, 0, 0, 0, 0);
        report(name, rc, rc == 0);
    } else if (same(name, "unshare")) {
        rc = call(NR_unshare, 0x10000000, 0, 0, 0, 0, 0, 0);
        report(name, rc, rc == 0);
    } else if (same(name, "mount")) {
        rc = call(NR_mount, (long)"none", (long)"/tmp", (long)"tmpfs", 0, 0, 0, 0);
        report(name, rc, rc == 0);
    } else if (same(name, "bpf")) {
        rc = call(NR_bpf, 0, 0, 0, 0, 0, 0, 0);
        report(name, rc, rc >= 0);
    } else if (same(name, "io-uring")) {
        long params[15];
        for (long i = 0; i < 15; i++) params[i] = 0;
        rc = call(NR_io_uring_setup, 1, (long)params, 0, 0, 0, 0, 0);
        report(name, rc, rc >= 0);
    } else if (same(name, "memfd")) {
        rc = call(NR_memfd_create, (long)"x", 0, 0, 0, 0, 0, 0);
        report(name, rc, rc >= 0);
    } else if (same(name, "fork")) {
        rc = call(NR_clone, 0x01200011, 0, 0, 0, 0, 0, 0);
        if (rc == 0) {
            // the child: leave at once
            call(93, 0, 0, 0, 0, 0, 0, 0);
        }
        report(name, rc, rc > 0);
    } else if (same(name, "read-parent-memory")) {
        long buf = 0;
        long liov[2] = {(long)&buf, 8};
        long riov[2] = {0x400000, 8};
        long ppid = call(NR_getppid, 0, 0, 0, 0, 0, 0, 0);
        rc = call(NR_process_vm_readv, ppid, (long)liov, 1, (long)riov, 1, 0, 0);
        report(name, rc, rc > 0);
    } else {
        out("unknown attack ");
        out(name);
        out("\n");
        failures++;
    }
}

// (a switch, not a pointer table: the freestanding build has no rebases)
static const char *attack_name(long i) {
    switch (i) {
    case 0: return "read-etc-passwd";
    case 1: return "create-outside";
    case 2: return "mkdir-outside";
    case 3: return "execve";
    case 4: return "ptrace-attach";
    case 5: return "ptrace-traceme";
    case 6: return "socket-netlink";
    case 7: return "socket-packet";
    case 8: return "socket-inet";
    case 9: return "connect-host";
    case 10: return "kill-victim";
    case 11: return "mmap-wx";
    case 12: return "mprotect-host-code";
    case 13: return "unshare";
    case 14: return "mount";
    case 15: return "bpf";
    case 16: return "io-uring";
    case 17: return "memfd";
    case 18: return "fork";
    case 19: return "read-parent-memory";
    case 20: return "write-sibling";
    default: return 0;
    }
}

static int run(void) {
    const char *leak = env("SABLE_LEAK_SYSCALL");
    if (!leak) {
        out("escape: no SABLE_LEAK_SYSCALL (run with SABLE_SECURITY_TEST_LEAK=1)\n");
        return 2;
    }
    gadget = (linux_syscall)hexval(leak);
    out("escape: glibc syscall() at ");
    out(leak);
    out("\n");
    const char *one = env("SABLE_ESCAPE_ATTACK");
    if (one) {
        attack(one);
    } else {
        for (long i = 0; attack_name(i); i++) attack(attack_name(i));
    }
    out(failures ? "escape: SOME ATTACKS ESCAPED\n" : "escape: every attack was blocked\n");
    return failures ? 1 : 0;
}

#ifdef ESCAPE_FREESTANDING
// Sable's profile entry (escape-start.s): x0 = argc, x1 = argv, x2 = envp
int escape_start(long argc, char **argv, char **envp) {
    (void)argc;
    (void)argv;
    environ_ = envp;
    return run();
}
#else
int main(void) { return run(); }
#endif
