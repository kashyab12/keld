// Workloop stress for Sable's kqueue personality (tests/kernel.rs).
//
// Every serial queue that targets a global queue is a libdispatch workloop
// ("base wlh"): its thread requests, sync waits and lock hand-offs go through
// kevent_id(EVFILT_WORKLOOP). This tool mixes the transitions that race in a
// real app: async enqueues from many threads, contended dispatch_sync (lock
// hand-off from a drainer or a sync owner to a waiter), dispatch_async_and_wait,
// suspend/resume, and a dispatch_workloop with queues under it.
//
// A kernel that hands a thread request to a servicer while a sync owner still
// holds the queue (or after the owner took the queue off its workloop) makes
// libdispatch stop with "BUG IN LIBDISPATCH: Invalid wlh state". A lost wake
// leaves a thread blocked and trips the watchdog below.
//
// usage: wlstress [rounds]   (default 4000 per thread)
// Prints "wlstress ok <total>" and exits 0 when every block ran exactly once.
#include <dispatch/dispatch.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

#define NQUEUES 8
#define NTHREADS 8

static dispatch_queue_t queues[NQUEUES];
static dispatch_queue_t wlqueues[2];
static long counts[NQUEUES + 2];
static atomic_long expected[NQUEUES + 2];
static atomic_long progress;
static int rounds = 4000;

static void bump(void *ctx) {
    long i = (long)ctx;
    counts[i]++; // serial queue: no lock needed
    atomic_fetch_add_explicit(&progress, 1, memory_order_relaxed);
}

static unsigned next(unsigned *s) {
    *s = *s * 1103515245u + 12345u;
    return *s >> 8;
}

static void *worker(void *arg) {
    long me = (long)arg;
    unsigned seed = (unsigned)me * 2654435761u + 1;
    for (int r = 0; r < rounds; r++) {
        unsigned x = next(&seed);
        long i = (long)(x % (NQUEUES + 2));
        dispatch_queue_t q = i < NQUEUES ? queues[i] : wlqueues[i - NQUEUES];
        atomic_fetch_add_explicit(&expected[i], 1, memory_order_relaxed);
        switch ((x >> 8) % 8) {
        case 0:
        case 1:
        case 2:
            dispatch_async_f(q, (void *)i, bump);
            break;
        case 3:
        case 4:
            dispatch_sync_f(q, (void *)i, bump);
            break;
        case 5:
            dispatch_async_and_wait_f(q, (void *)i, bump);
            break;
        case 6: {
            // an async that itself syncs onto another queue: a servicer
            // waiting for ownership of a queue another thread drains.
            // Syncs only go to lower-numbered queues, so none can deadlock.
            long j = (long)((x >> 12) % NQUEUES);
            atomic_fetch_add_explicit(&expected[j], 1, memory_order_relaxed);
            dispatch_queue_t other = queues[j];
            dispatch_async(q, ^{
                bump((void *)i);
                if (j < i) {
                    dispatch_sync_f(other, (void *)j, bump);
                } else {
                    dispatch_async_f(other, (void *)j, bump);
                }
            });
            break;
        }
        default:
            // suspend while others enqueue and sync: the drainer leaves
            // the queue with ENQUEUED cleared, then resume re-enqueues it.
            // Each queue has one suspending thread: with two, a resume can
            // take the lock, find the queue suspended again by the other and
            // clear ENQUEUED under a servicer already on its way, which trips
            // "Invalid wlh state" on Apple's own Simulator too (1 in 200 runs).
            if (i < NQUEUES && i % NTHREADS == me) {
                dispatch_suspend(q);
                dispatch_async_f(q, (void *)i, bump);
                usleep(x % 50);
                dispatch_resume(q);
            } else {
                dispatch_sync_f(q, (void *)i, bump);
            }
            break;
        }
    }
    return NULL;
}

static void *watchdog(void *arg) {
    (void)arg;
    long last = -1;
    for (int still = 0;; ) {
        sleep(1);
        long now = atomic_load(&progress);
        still = now == last ? still + 1 : 0;
        if (still >= 20) {
            fprintf(stderr, "wlstress: no progress for 20 s at %ld blocks (a lost wake?)\n", now);
            _exit(4);
        }
        last = now;
    }
    return NULL;
}

int main(int argc, char **argv) {
    if (argc > 1) rounds = atoi(argv[1]);
    setvbuf(stdout, NULL, _IOLBF, 0);
    char name[32];
    for (int i = 0; i < NQUEUES; i++) {
        snprintf(name, sizeof name, "wlstress.%d", i);
        queues[i] = dispatch_queue_create(name, DISPATCH_QUEUE_SERIAL);
        if (i & 1) {
            dispatch_set_target_queue(queues[i], dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0));
        }
    }
    dispatch_workloop_t wl = dispatch_workloop_create("wlstress.workloop");
    for (int i = 0; i < 2; i++) {
        snprintf(name, sizeof name, "wlstress.wl.%d", i);
        wlqueues[i] = dispatch_queue_create_with_target(name, DISPATCH_QUEUE_SERIAL, wl);
    }
    pthread_t w, t[NTHREADS];
    pthread_create(&w, NULL, watchdog, NULL);
    for (long i = 0; i < NTHREADS; i++) pthread_create(&t[i], NULL, worker, (void *)i);
    for (int i = 0; i < NTHREADS; i++) pthread_join(t[i], NULL);
    // drain: a sync on every queue runs after everything enqueued before it
    long total = 0;
    for (int pass = 0; pass < 2; pass++) {
        for (int i = 0; i < NQUEUES; i++) dispatch_sync(queues[i], ^{});
        for (int i = 0; i < 2; i++) dispatch_sync(wlqueues[i], ^{});
    }
    for (int i = 0; i < NQUEUES + 2; i++) {
        long e = atomic_load(&expected[i]);
        if (counts[i] != e) {
            printf("wlstress: queue %d ran %ld blocks, expected %ld\n", i, counts[i], e);
            return 1;
        }
        total += e;
    }
    printf("wlstress ok %ld\n", total);
    return 0;
}
