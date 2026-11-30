// Workqueue thread requests (tests/kernel.rs).
//
// libdispatch asks the kernel for N worker threads for a global root queue
// (workq_kernreturn WQOPS_QUEUE_REQTHREADS, N in the third argument) and does
// not ask again until all N have arrived. dispatch_apply asks for several at
// once. A kernel that brings up fewer leaves the root queue without workers
// for good: later dispatch_async work on it never runs, and dispatch_apply's
// helper items pile up in it (the "animation leak": 4 MB/s of
// _dispatch_apply_invoke continuations in a SwiftUI app).
//
// usage: wqstress   Prints "wqstress ok" and exits 0 when every async ran.
#include <dispatch/dispatch.h>
#include <stdatomic.h>
#include <stdio.h>
#include <unistd.h>

static atomic_long sum;

int main(void) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    const qos_class_t qos[] = {QOS_CLASS_USER_INTERACTIVE, QOS_CLASS_USER_INITIATED,
                               QOS_CLASS_DEFAULT, QOS_CLASS_UTILITY, QOS_CLASS_BACKGROUND};
    const char *names[] = {"user-interactive", "user-initiated", "default", "utility", "background"};
    for (int round = 0; round < 20; round++) {
        for (int q = 0; q < 5; q++) {
            dispatch_queue_t g = dispatch_get_global_queue(qos[q], 0);
            // several threads at once for this root queue
            dispatch_apply(64, g, ^(size_t i) {
                atomic_fetch_add(&sum, (long)i);
                usleep(100);
            });
            // then plain async work on the same root queue must still run
            dispatch_group_t grp = dispatch_group_create();
            for (int i = 0; i < 32; i++) {
                dispatch_group_async(grp, g, ^{ atomic_fetch_add(&sum, 1); });
            }
            if (dispatch_group_wait(grp, dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC))) {
                printf("wqstress: %s global queue: async work did not run within 10 s (round %d)\n",
                       names[q], round);
                return 1;
            }
        }
    }
    printf("wqstress ok\n");
    return 0;
}
