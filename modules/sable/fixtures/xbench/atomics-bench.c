// SPDX-License-Identifier: MIT
// pthread + C11 atomics stress test. Prints a deterministic checksum and the
// number of litmus violations, which must be 0 on a correct implementation.
//
//   1. fetch_add: THREADS threads add to one counter.
//   2. CAS loop: threads add distinct values with compare_exchange_weak and
//      track a CAS-maintained maximum.
//   3. mutex: a pthread_mutex protects a non-atomic counter and accumulator.
//   4. store buffering (Dekker), seq_cst: forbidden outcome r0 == r1 == 0.
//   5. message passing, release/acquire: reader must see the data written
//      before the flag.
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#ifndef THREADS
#define THREADS 4
#endif
#ifndef OPS
#define OPS 8000000
#endif
#ifndef LITMUS
#define LITMUS 1000000
#endif

static atomic_ullong counter;
static atomic_ullong cas_sum;
static atomic_ullong cas_max;
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static unsigned long long locked_count;

static void *adders(void *arg) {
    unsigned long long id = (unsigned long long)(uintptr_t)arg;
    for (int i = 0; i < OPS; i++) atomic_fetch_add_explicit(&counter, 1, memory_order_relaxed);
    for (int i = 0; i < OPS / 4; i++) {
        unsigned long long v = (id + 1) * 1000003ull + (unsigned long long)i;
        unsigned long long old = atomic_load_explicit(&cas_sum, memory_order_relaxed);
        while (!atomic_compare_exchange_weak_explicit(&cas_sum, &old, old + v, memory_order_acq_rel,
                                                      memory_order_relaxed)) {
        }
        unsigned long long m = atomic_load_explicit(&cas_max, memory_order_relaxed);
        while (m < v && !atomic_compare_exchange_weak(&cas_max, &m, v)) {
        }
    }
    for (int i = 0; i < OPS / 16; i++) {
        pthread_mutex_lock(&lock);
        locked_count++;
        pthread_mutex_unlock(&lock);
    }
    return 0;
}

// Two-party sense-reversing spin barrier.
static atomic_uint arrived, generation;
static void barrier2(void) {
    unsigned gen = atomic_load(&generation);
    if (atomic_fetch_add(&arrived, 1) == 1) {
        atomic_store(&arrived, 0);
        atomic_fetch_add(&generation, 1);
        return;
    }
    unsigned spins = 0;
    while (atomic_load(&generation) == gen)
        if (++spins % 4096 == 0) sched_yield();
}

static atomic_int x, y;
static int r0[LITMUS], r1[LITMUS];
static atomic_int flag;
static int data;
static int mp_bad;

static void *litmus0(void *arg) {
    (void)arg;
    for (int i = 0; i < LITMUS; i++) {
        barrier2();
        atomic_store(&x, 1);
        r0[i] = atomic_load(&y);
        barrier2();
        if (i == 0 || i % 2) continue;
        // message passing round (writer)
        data = i;
        atomic_store_explicit(&flag, i, memory_order_release);
        barrier2();
    }
    return 0;
}

static void *litmus1(void *arg) {
    (void)arg;
    for (int i = 0; i < LITMUS; i++) {
        barrier2();
        atomic_store(&y, 1);
        r1[i] = atomic_load(&x);
        barrier2();
        if (i == 0 || i % 2) { // store-buffer only; the next barrier publishes the reset
            atomic_store(&x, 0);
            atomic_store(&y, 0);
            continue;
        }
        while (atomic_load_explicit(&flag, memory_order_acquire) != i) {
        }
        if (data != i) mp_bad++;
        atomic_store(&x, 0);
        atomic_store(&y, 0);
        barrier2();
    }
    return 0;
}

int main(void) {
    pthread_t t[THREADS];
    for (int i = 0; i < THREADS; i++)
        if (pthread_create(&t[i], 0, adders, (void *)(uintptr_t)i)) return 2;
    for (int i = 0; i < THREADS; i++) pthread_join(t[i], 0);

    unsigned long long want_sum = 0, want_max = 0;
    for (unsigned long long id = 0; id < THREADS; id++)
        for (int i = 0; i < OPS / 4; i++) {
            unsigned long long v = (id + 1) * 1000003ull + (unsigned long long)i;
            want_sum += v;
            if (v > want_max) want_max = v;
        }
    int ok = atomic_load(&counter) == (unsigned long long)THREADS * OPS && atomic_load(&cas_sum) == want_sum &&
             atomic_load(&cas_max) == want_max && locked_count == (unsigned long long)THREADS * (OPS / 16);
    printf("threads %d ops %d fetch_add %llu cas_sum %llu cas_max %llu mutex_count %llu\n", THREADS, OPS,
           (unsigned long long)atomic_load(&counter), (unsigned long long)atomic_load(&cas_sum),
           (unsigned long long)atomic_load(&cas_max), locked_count);

    pthread_t a, b;
    if (pthread_create(&a, 0, litmus0, 0) || pthread_create(&b, 0, litmus1, 0)) return 2;
    pthread_join(a, 0);
    pthread_join(b, 0);
    int sb_bad = 0;
    for (int i = 0; i < LITMUS; i++) sb_bad += r0[i] == 0 && r1[i] == 0;
    printf("litmus store-buffer iterations %d violations %d\n", LITMUS, sb_bad);
    printf("litmus message-passing iterations %d violations %d\n", (LITMUS - 1) / 2, mp_bad);

    unsigned long long sum = atomic_load(&counter) * 0x9e3779b97f4a7c15ull ^ atomic_load(&cas_sum) ^
                             (atomic_load(&cas_max) << 17) ^ locked_count * 31;
    printf("checksum %016llx violations %d\n", sum, sb_bad + mp_bad);
    if (!ok || sb_bad || mp_bad) { printf("atomics-bench FAIL\n"); return 1; }
    printf("atomics-bench OK\n");
    return 0;
}
