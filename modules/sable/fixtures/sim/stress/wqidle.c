// Idle workqueue threads retire (tests/kernel.rs).
//
// XNU retires a workqueue thread that has been idle for 5 seconds (fewer
// when many are idle) and keeps one. A burst of parallel work brings up a
// worker per CPU; after 8 idle seconds the process is back to a handful of
// threads. On the real Simulator: 2-3.
//
// usage: wqidle   Prints "wqidle busy=B idle=I" (thread counts during the
// burst and after idling) and exits 0 when the idle count is at most 6.
#include <dispatch/dispatch.h>
#include <mach/mach.h>
#include <stdatomic.h>
#include <stdio.h>
#include <unistd.h>

static int threads(void) {
    thread_act_array_t list;
    mach_msg_type_number_t n = 0;
    if (task_threads(mach_task_self(), &list, &n) != KERN_SUCCESS) return -1;
    for (mach_msg_type_number_t i = 0; i < n; i++) mach_port_deallocate(mach_task_self(), list[i]);
    vm_deallocate(mach_task_self(), (vm_address_t)list, n * sizeof(list[0]));
    return (int)n;
}

int main(void) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    static atomic_int busy;
    static atomic_long sum;
    dispatch_apply(256, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t i) {
        int t = threads();
        int seen = atomic_load(&busy);
        while (t > seen && !atomic_compare_exchange_weak(&busy, &seen, t)) {}
        for (volatile long k = 0; k < 200000; k++) atomic_fetch_add_explicit(&sum, 1, memory_order_relaxed);
    });
    sleep(8);
    int idle = threads();
    printf("wqidle busy=%d idle=%d\n", atomic_load(&busy), idle);
    return idle <= 6 ? 0 : 1;
}
