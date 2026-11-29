// Milestone 1, second tool: threads, run loops, timers and socket primitives
// (no NSURLSession). Output is deterministic so the real Simulator and Sable
// can be compared byte for byte.
#import <Foundation/Foundation.h>
#include <arpa/inet.h>
#include <dispatch/dispatch.h>
#include <netdb.h>
#include <netinet/in.h>
#include <stdio.h>
#include <sys/socket.h>
#include <unistd.h>

static void line(NSString *s) {
    fputs(s.UTF8String, stdout);
    fputc('\n', stdout);
}

@interface Worker : NSObject
@property(atomic) NSInteger received;
- (void)work:(NSNumber *)n;
@end

@implementation Worker
- (void)work:(NSNumber *)n {
    self.received += n.integerValue;
}
@end

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        // NSThread + NSCondition handshake
        NSCondition *cond = [NSCondition new];
        __block int stage = 0;
        __block long threadSum = 0;
        NSThread *t = [[NSThread alloc] initWithBlock:^{
            long s = 0;
            for (int i = 1; i <= 1000; i++) s += i;
            [cond lock];
            threadSum = s;
            stage = 1;
            [cond signal];
            [cond unlock];
        }];
        t.name = @"sable.worker";
        [t start];
        [cond lock];
        while (stage == 0) [cond wait];
        [cond unlock];
        line([NSString stringWithFormat:@"thread: sum=%ld name=%@ main=%d", threadSum, t.name, [NSThread isMainThread]]);

        // CFRunLoop timer on the main run loop: fire 5 times, then stop
        __block int fires = 0;
        CFRunLoopTimerRef timer = CFRunLoopTimerCreateWithHandler(NULL, CFAbsoluteTimeGetCurrent() + 0.01, 0.01, 0, 0,
            ^(CFRunLoopTimerRef tm) {
                fires++;
                if (fires == 5) {
                    CFRunLoopTimerInvalidate(tm);
                    CFRunLoopStop(CFRunLoopGetCurrent());
                }
            });
        CFRunLoopAddTimer(CFRunLoopGetCurrent(), timer, kCFRunLoopDefaultMode);
        CFRunLoopRun();
        CFRelease(timer);
        line([NSString stringWithFormat:@"cftimer: fires=%d", fires]);

        // NSTimer + dispatch_after on the main queue, both serviced by the run loop
        __block int nsFires = 0;
        __block BOOL afterRan = NO;
        // stop once both have happened, whatever the host's timing
        [NSTimer scheduledTimerWithTimeInterval:0.005 repeats:YES block:^(NSTimer *tm) {
            if (++nsFires == 3) {
                [tm invalidate];
                if (afterRan) CFRunLoopStop(CFRunLoopGetMain());
            }
        }];
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 20 * NSEC_PER_MSEC), dispatch_get_main_queue(), ^{
            afterRan = YES;
            if (nsFires >= 3) CFRunLoopStop(CFRunLoopGetMain());
        });
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 5.0, false);
        line([NSString stringWithFormat:@"nstimer: fires=%d after=%d", nsFires, afterRan]);

        // A thread with its own run loop; performSelector:onThread:
        Worker *w = [Worker new];
        __block NSThread *rlThread = nil;
        dispatch_semaphore_t ready = dispatch_semaphore_create(0);
        rlThread = [[NSThread alloc] initWithBlock:^{
            [[NSRunLoop currentRunLoop] addPort:[NSMachPort port] forMode:NSDefaultRunLoopMode];
            dispatch_semaphore_signal(ready);
            while (![[NSThread currentThread] isCancelled]) {
                [[NSRunLoop currentRunLoop] runMode:NSDefaultRunLoopMode beforeDate:[NSDate dateWithTimeIntervalSinceNow:0.05]];
            }
        }];
        [rlThread start];
        dispatch_semaphore_wait(ready, DISPATCH_TIME_FOREVER);
        for (int i = 1; i <= 4; i++) {
            [w performSelector:@selector(work:) onThread:rlThread withObject:@(i * 10) waitUntilDone:YES];
        }
        [rlThread cancel];
        line([NSString stringWithFormat:@"perform: received=%ld", (long)w.received]);

        // socketpair: write on one end, read on the other
        int sv[2];
        int sp = socketpair(AF_UNIX, SOCK_STREAM, 0, sv);
        const char *msg = "ping over socketpair";
        ssize_t wn = write(sv[0], msg, strlen(msg));
        char buf[64] = {0};
        ssize_t rn = read(sv[1], buf, sizeof buf - 1);
        line([NSString stringWithFormat:@"socketpair: rc=%d wrote=%zd read=%zd text=%s", sp, wn, rn, buf]);
        close(sv[0]);
        close(sv[1]);

        // TCP over loopback with a dispatch read source on the accepted socket
        int ls = socket(AF_INET, SOCK_STREAM, 0);
        int one = 1;
        setsockopt(ls, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
        struct sockaddr_in addr = {0};
        addr.sin_len = sizeof addr;
        addr.sin_family = AF_INET;
        addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
        addr.sin_port = 0;
        int b = bind(ls, (struct sockaddr *)&addr, sizeof addr);
        int l = listen(ls, 4);
        socklen_t alen = sizeof addr;
        getsockname(ls, (struct sockaddr *)&addr, &alen);
        int cs = socket(AF_INET, SOCK_STREAM, 0);
        int c = connect(cs, (struct sockaddr *)&addr, sizeof addr);
        struct sockaddr_in peer = {0};
        socklen_t plen = sizeof peer;
        int as = accept(ls, (struct sockaddr *)&peer, &plen);
        __block NSMutableString *got = [NSMutableString string];
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        dispatch_source_t src = dispatch_source_create(DISPATCH_SOURCE_TYPE_READ, as, 0,
                                                       dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0));
        dispatch_source_set_event_handler(src, ^{
            char rb[128];
            ssize_t n = read(as, rb, sizeof rb);
            if (n > 0) [got appendString:[[NSString alloc] initWithBytes:rb length:n encoding:NSUTF8StringEncoding]];
            if (n <= 0 || [got hasSuffix:@"."]) {
                dispatch_source_cancel(src);
                dispatch_semaphore_signal(done);
            }
        });
        dispatch_resume(src);
        const char *tcp = "hello over tcp loopback.";
        send(cs, tcp, strlen(tcp), 0);
        dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC));
        line([NSString stringWithFormat:@"tcp: bind=%d listen=%d connect=%d accept=%d portset=%d peer=%s text=%@", b, l, c,
              as >= 0, ntohs(addr.sin_port) != 0, inet_ntoa(peer.sin_addr), got]);
        close(cs);
        close(as);
        close(ls);

        // numeric getaddrinfo (no DNS)
        struct addrinfo hints = {0}, *res = NULL;
        hints.ai_family = AF_INET;
        hints.ai_socktype = SOCK_STREAM;
        hints.ai_flags = AI_NUMERICHOST | AI_NUMERICSERV;
        int g = getaddrinfo("127.0.0.1", "8080", &hints, &res);
        char host[64] = "?";
        if (g == 0) inet_ntop(AF_INET, &((struct sockaddr_in *)res->ai_addr)->sin_addr, host, sizeof host);
        line([NSString stringWithFormat:@"getaddrinfo: rc=%d host=%s port=%d", g, host,
              g == 0 ? ntohs(((struct sockaddr_in *)res->ai_addr)->sin_port) : -1]);
        if (res) freeaddrinfo(res);
    }
    fflush(stdout);
    return 0;
}
