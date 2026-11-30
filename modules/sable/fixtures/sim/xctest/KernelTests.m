// An XCTest bundle of kernel-level tests, run by the runtime's own xctest
// (RuntimeRoot/Developer/usr/bin/xctest) on the real Simulator and under
// Sable (tests/kernel.rs). XCTest itself comes from Xcode's iPhoneSimulator
// platform, as on the Simulator. Each test asserts what the kernel
// personality must do; testDeliberateFailure fails on purpose, so failure
// reporting and the exit status are compared too.
#import <XCTest/XCTest.h>
#include <fcntl.h>
#include <mach/mach.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <sys/event.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <unistd.h>

@interface KernelTests : XCTestCase
@end

static atomic_int counter;
static volatile sig_atomic_t got_signal;

static void *bump(void *arg) {
    for (int i = 0; i < 1000; i++) atomic_fetch_add(&counter, 1);
    return arg;
}

static void on_usr1(int sig) { got_signal = sig; }

@implementation KernelTests

- (void)testThreadsJoin {
    atomic_store(&counter, 0);
    pthread_t t[8];
    for (int i = 0; i < 8; i++) XCTAssertEqual(pthread_create(&t[i], NULL, bump, (void *)(long)i), 0);
    for (int i = 0; i < 8; i++) {
        void *r = NULL;
        XCTAssertEqual(pthread_join(t[i], &r), 0);
        XCTAssertEqual((long)r, i);
    }
    XCTAssertEqual(atomic_load(&counter), 8000);
}

- (void)testDispatchApplyAndGroups {
    __block atomic_int sum = 0;
    dispatch_apply(1000, DISPATCH_APPLY_AUTO, ^(size_t i) { atomic_fetch_add(&sum, (int)i); });
    XCTAssertEqual(atomic_load(&sum), 499500);
    dispatch_group_t g = dispatch_group_create();
    dispatch_queue_t q = dispatch_queue_create("kernel.serial", DISPATCH_QUEUE_SERIAL);
    __block int order = 0;
    for (int i = 0; i < 100; i++) {
        dispatch_group_async(g, q, ^{
            XCTAssertEqual(order, i);
            order++;
        });
    }
    XCTAssertEqual(dispatch_group_wait(g, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC)), 0);
    XCTAssertEqual(order, 100);
    dispatch_semaphore_t s = dispatch_semaphore_create(0);
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{ dispatch_semaphore_signal(s); });
    XCTAssertEqual(dispatch_semaphore_wait(s, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC)), 0);
}

- (void)testMachMessageRoundTrip {
    mach_port_t task = mach_task_self(), p = MACH_PORT_NULL;
    XCTAssertEqual(mach_port_allocate(task, MACH_PORT_RIGHT_RECEIVE, &p), KERN_SUCCESS);
    XCTAssertEqual(mach_port_insert_right(task, p, p, MACH_MSG_TYPE_MAKE_SEND), KERN_SUCCESS);
    mach_port_urefs_t refs = 0;
    XCTAssertEqual(mach_port_get_refs(task, p, MACH_PORT_RIGHT_SEND, &refs), KERN_SUCCESS);
    XCTAssertEqual(refs, 1u);
    struct {
        mach_msg_header_t h;
        int body;
        mach_msg_trailer_t t;
    } m = {0};
    m.h.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0);
    m.h.msgh_size = sizeof m.h + sizeof m.body;
    m.h.msgh_remote_port = p;
    m.h.msgh_id = 4242;
    m.body = 7;
    XCTAssertEqual(mach_msg(&m.h, MACH_SEND_MSG, m.h.msgh_size, 0, MACH_PORT_NULL, 0, MACH_PORT_NULL), KERN_SUCCESS);
    memset(&m, 0, sizeof m);
    XCTAssertEqual(mach_msg(&m.h, MACH_RCV_MSG | MACH_RCV_TIMEOUT, 0, sizeof m, p, 1000, MACH_PORT_NULL), KERN_SUCCESS);
    XCTAssertEqual(m.h.msgh_id, 4242);
    XCTAssertEqual(m.body, 7);
    XCTAssertEqual(mach_msg(&m.h, MACH_RCV_MSG | MACH_RCV_TIMEOUT, 0, sizeof m, p, 10, MACH_PORT_NULL),
                   MACH_RCV_TIMED_OUT);
    XCTAssertEqual(mach_port_mod_refs(task, p, MACH_PORT_RIGHT_RECEIVE, -1), KERN_SUCCESS);
    mach_port_type_t type = 0;
    XCTAssertEqual(mach_port_type(task, p, &type), KERN_SUCCESS);
    XCTAssertEqual(type, MACH_PORT_TYPE_DEAD_NAME);
    XCTAssertEqual(mach_port_deallocate(task, p), KERN_SUCCESS);
}

- (void)testKqueueTimerAndPipe {
    int kq = kqueue();
    XCTAssertGreaterThanOrEqual(kq, 0);
    struct kevent c, e;
    EV_SET(&c, 1, EVFILT_TIMER, EV_ADD | EV_ONESHOT, NOTE_USECONDS, 20000, NULL);
    XCTAssertEqual(kevent(kq, &c, 1, NULL, 0, NULL), 0);
    struct timespec ts = {2, 0};
    XCTAssertEqual(kevent(kq, NULL, 0, &e, 1, &ts), 1);
    XCTAssertEqual(e.filter, EVFILT_TIMER);
    int fds[2];
    XCTAssertEqual(pipe(fds), 0);
    EV_SET(&c, fds[0], EVFILT_READ, EV_ADD, 0, 0, NULL);
    XCTAssertEqual(kevent(kq, &c, 1, NULL, 0, NULL), 0);
    struct timespec zero = {0, 0};
    XCTAssertEqual(kevent(kq, NULL, 0, &e, 1, &zero), 0);
    XCTAssertEqual(write(fds[1], "abc", 3), 3);
    XCTAssertEqual(kevent(kq, NULL, 0, &e, 1, &ts), 1);
    XCTAssertEqual((int)e.ident, fds[0]);
    XCTAssertEqual(e.data, 3);
    close(fds[0]);
    close(fds[1]);
    close(kq);
}

- (void)testFilesInTheTemporaryDirectory {
    NSString *dir = NSTemporaryDirectory();
    XCTAssertNotNil(dir);
    const char *a = [[dir stringByAppendingPathComponent:@"kernel-a"] fileSystemRepresentation];
    const char *b = [[dir stringByAppendingPathComponent:@"kernel-b"] fileSystemRepresentation];
    unlink(a);
    unlink(b);
    int fd = open(a, O_CREAT | O_EXCL | O_RDWR, 0600);
    XCTAssertGreaterThanOrEqual(fd, 0);
    XCTAssertEqual(write(fd, "hello", 5), 5);
    XCTAssertEqual(lseek(fd, 0, SEEK_SET), 0);
    char buf[8] = {0};
    XCTAssertEqual(read(fd, buf, sizeof buf), 5);
    XCTAssertEqual(strcmp(buf, "hello"), 0);
    close(fd);
    XCTAssertEqual(rename(a, b), 0);
    struct stat st;
    XCTAssertEqual(stat(b, &st), 0);
    XCTAssertEqual(st.st_size, 5);
    XCTAssertEqual(st.st_mode & 0777, 0600);
    XCTAssertEqual(stat(a, &st), -1);
    XCTAssertEqual(errno, ENOENT);
    XCTAssertEqual(unlink(b), 0);
}

- (void)testSignalHandler {
    struct sigaction sa = {0}, old;
    sa.sa_handler = on_usr1;
    XCTAssertEqual(sigaction(SIGUSR1, &sa, &old), 0);
    got_signal = 0;
    XCTAssertEqual(raise(SIGUSR1), 0);
    XCTAssertEqual((int)got_signal, SIGUSR1);
    sigset_t set, prev;
    sigemptyset(&set);
    sigaddset(&set, SIGUSR1);
    XCTAssertEqual(pthread_sigmask(SIG_BLOCK, &set, &prev), 0);
    got_signal = 0;
    XCTAssertEqual(raise(SIGUSR1), 0);
    XCTAssertEqual((int)got_signal, 0);
    sigset_t pending;
    XCTAssertEqual(sigpending(&pending), 0);
    XCTAssertTrue(sigismember(&pending, SIGUSR1));
    XCTAssertEqual(pthread_sigmask(SIG_SETMASK, &prev, NULL), 0);
    XCTAssertEqual((int)got_signal, SIGUSR1);
    sigaction(SIGUSR1, &old, NULL);
}

- (void)testUnixSocketPair {
    int sv[2];
    XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, sv), 0);
    XCTAssertEqual(send(sv[0], "ping", 4, 0), 4);
    char buf[8] = {0};
    XCTAssertEqual(recv(sv[1], buf, sizeof buf, 0), 4);
    XCTAssertEqual(memcmp(buf, "ping", 4), 0);
    close(sv[0]);
    XCTAssertEqual(recv(sv[1], buf, sizeof buf, 0), 0);
    close(sv[1]);
}

- (void)testAnonymousMemory {
    size_t len = 4 * (size_t)getpagesize();
    char *p = mmap(NULL, len, PROT_READ | PROT_WRITE, MAP_ANON | MAP_PRIVATE, -1, 0);
    XCTAssertEqual(len, (size_t)16384 * 4, @"getpagesize");
    XCTAssertNotEqual(p, MAP_FAILED);
    if (p == MAP_FAILED) return;
    XCTAssertEqual(p[0], 0);
    p[len - 1] = 9;
    XCTAssertEqual(mprotect(p, len, PROT_READ), 0);
    XCTAssertEqual(p[len - 1], 9);
    XCTAssertEqual(munmap(p, len), 0);
    vm_address_t a = 0;
    XCTAssertEqual(vm_allocate(mach_task_self(), &a, len, VM_FLAGS_ANYWHERE), KERN_SUCCESS);
    XCTAssertEqual(((char *)a)[100], 0);
    XCTAssertEqual(vm_deallocate(mach_task_self(), a, len), KERN_SUCCESS);
}

- (void)testRunLoopTimerAndExpectation {
    XCTestExpectation *fired = [self expectationWithDescription:@"timer"];
    [NSTimer scheduledTimerWithTimeInterval:0.02
                                    repeats:NO
                                      block:^(NSTimer *t) { [fired fulfill]; }];
    XCTestExpectation *queued = [self expectationWithDescription:@"operation"];
    NSOperationQueue *oq = [NSOperationQueue new];
    [oq addOperationWithBlock:^{ [queued fulfill]; }];
    [self waitForExpectations:@[ fired, queued ] timeout:5];
}

- (void)testDeliberateFailure {
    XCTAssertEqual(1 + 1, 3, @"fails on purpose: failure reporting is compared too");
}

@end
