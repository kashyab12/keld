// Original microbenchmark of Sable's trap path (no Apple code). Built with the
// iOS Simulator SDK (scripts/real-runtime.sh); never committed as a binary.
//
// Prints nanoseconds per call for:
//   mach_task_self  a Mach trap Sable answers without any Linux syscall
//   getppid         a BSD call Sable answers with one Linux syscall
//   kevent0         kevent with nothing to wait for (a poll-style call)
// usage: trapbench [ITERATIONS]
#include <mach/mach.h>
#include <mach/mach_time.h>
#include <mach/mach_traps.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/event.h>
#include <unistd.h>

static double ns_per(uint64_t t0, uint64_t t1, long n) {
    mach_timebase_info_data_t tb;
    mach_timebase_info(&tb);
    return (double)(t1 - t0) * tb.numer / tb.denom / (double)n;
}

int main(int argc, char **argv) {
    long n = argc > 1 ? atol(argv[1]) : 200000;
    volatile unsigned sink = 0;
    for (long i = 0; i < 1000; i++) sink += task_self_trap();
    uint64_t t0 = mach_absolute_time();
    for (long i = 0; i < n; i++) sink += task_self_trap();
    uint64_t t1 = mach_absolute_time();
    printf("mach_task_self %.0f ns\n", ns_per(t0, t1, n));
    t0 = mach_absolute_time();
    for (long i = 0; i < n; i++) sink += (unsigned)getppid();
    t1 = mach_absolute_time();
    printf("getppid %.0f ns\n", ns_per(t0, t1, n));
    int kq = kqueue();
    struct kevent ev;
    struct timespec zero = {0, 0};
    t0 = mach_absolute_time();
    for (long i = 0; i < n / 4; i++) sink += (unsigned)kevent(kq, NULL, 0, &ev, 1, &zero);
    t1 = mach_absolute_time();
    printf("kevent0 %.0f ns\n", ns_per(t0, t1, n / 4));
    return (int)(sink & 0);
}
