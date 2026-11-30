// Per-process identity as the guest sees it, for the fork-server test
// (tests/zygote.rs): every value must belong to this launch, not to the
// template it was forked from. Output is one `key=value` per line.
#import <Foundation/Foundation.h>
#include <stdlib.h>
#include <unistd.h>
#include <sys/time.h>

int main(int argc, char **argv) {
    @autoreleasepool {
        struct timeval tv;
        gettimeofday(&tv, NULL);
        printf("pid=%d\n", getpid());
        printf("processinfo_pid=%d\n", [[NSProcessInfo processInfo] processIdentifier]);
        printf("arc4random=%08x%08x\n", arc4random(), arc4random());
        printf("uuid=%s\n", [[[NSUUID UUID] UUIDString] UTF8String]);
        printf("time=%ld\n", (long)tv.tv_sec);
        printf("args=%d\n", argc);
        printf("home=%s\n", getenv("HOME"));
        printf("nshome=%s\n", [NSHomeDirectory() UTF8String]);
        printf("tmpdir=%s\n", getenv("TMPDIR"));
        // the main thread's dispatch queue and a worker still run
        dispatch_semaphore_t s = dispatch_semaphore_create(0);
        __block int worked = 0;
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0), ^{
            worked = 1;
            dispatch_semaphore_signal(s);
        });
        long r = dispatch_semaphore_wait(s, dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC));
        printf("dispatch=%s\n", r == 0 && worked ? "ok" : "timeout");
    }
    return 3;
}
