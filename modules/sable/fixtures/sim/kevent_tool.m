// kqueue edge cases, against the real Simulator (kevent_tool.expected):
// EV_ONESHOT, EV_DISPATCH, EV_CLEAR, EV_RECEIPT, EV_DISABLE/ENABLE with a
// pending trigger, timer expiration counts, pipes (data, EOF), EVFILT_SIGNAL,
// EVFILT_MACHPORT with EV_DISPATCH, and errors for missing knotes.
#include <dispatch/dispatch.h>
#include <errno.h>
#include <pthread.h>
#include <mach/mach.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/event.h>
#include <unistd.h>

static int kq;

static int poll1(struct kevent64_s *out, int max, long ms) {
    struct timespec ts = {ms / 1000, (ms % 1000) * 1000000};
    return kevent64(kq, NULL, 0, out, max, 0, &ts);
}

static int change(uint64_t ident, int16_t filter, uint16_t flags, uint32_t fflags, int64_t data,
                  struct kevent64_s *out) {
    struct kevent64_s c;
    EV_SET64(&c, ident, filter, flags, fflags, data, 0x1234, 0, 0);
    return kevent64(kq, &c, 1, out, out ? 1 : 0, 0, &(struct timespec){0, 0});
}

static void show(const char *what, int n, struct kevent64_s *e) {
    printf("%s: n=%d", what, n);
    for (int i = 0; i < n; i++)
        printf(" [ident=%llu filter=%d flags=%#x fflags=%#x data=%lld udata=%#llx]", e[i].ident,
               e[i].filter, e[i].flags & ~EV_ADD, e[i].fflags, e[i].data, e[i].udata);
    printf("\n");
}

extern int _pthread_workloop_create(uint64_t, uint64_t, const pthread_attr_t *);
extern int _pthread_workloop_destroy(uint64_t);
extern void dispatch_workloop_set_scheduler_priority(dispatch_workloop_t, int, uint64_t);

static void attributed_workloop(void) {
    // A dynamic workloop ID may have the same number as a live kqueue fd.
    uint64_t id = (uint64_t)kq;
    pthread_attr_t attr;
    pthread_attr_init(&attr);
    int empty = _pthread_workloop_create(id, 0, &attr);
    struct sched_param param = {.sched_priority = 31};
    pthread_attr_setschedparam(&attr, &param);
    int create = _pthread_workloop_create(id, 0, &attr);
    int duplicate = _pthread_workloop_create(id, 0, &attr);
    int destroy = _pthread_workloop_destroy(id);
    int missing = _pthread_workloop_destroy(id);
    pthread_attr_destroy(&attr);
    printf("attributed workloop lifecycle: %d %d %d %d %d\n", empty, create, duplicate, destroy, missing);

    dispatch_workloop_t wl = dispatch_workloop_create_inactive("kevent.workloop");
    dispatch_workloop_set_scheduler_priority(wl, 31, 0);
    dispatch_activate(wl);
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    dispatch_source_t src = dispatch_source_create(DISPATCH_SOURCE_TYPE_DATA_ADD, 0, 0, wl);
    dispatch_source_set_event_handler(src, ^{ dispatch_semaphore_signal(done); });
    dispatch_source_set_cancel_handler(src, ^{ dispatch_semaphore_signal(done); });
    dispatch_activate(src);
    dispatch_source_merge_data(src, 1);
    long event = dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC));
    dispatch_source_cancel(src);
    long cancel = dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 10 * NSEC_PER_SEC));
    printf("attributed workloop source: event=%d cancel=%d\n", event == 0, cancel == 0);
}

int main(void) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    kq = kqueue();
    struct kevent64_s e[8], r;

    // EVFILT_USER: trigger, EV_CLEAR, EV_DISPATCH, disabled with a pending trigger
    change(1, EVFILT_USER, EV_ADD | EV_CLEAR, 0, 0, NULL);
    show("user before trigger", poll1(e, 8, 0), e);
    change(1, EVFILT_USER, 0, NOTE_TRIGGER | NOTE_FFOR | 0x5, 0, NULL);
    show("user triggered", poll1(e, 8, 0), e);
    show("user cleared", poll1(e, 8, 0), e);
    change(2, EVFILT_USER, EV_ADD | EV_DISPATCH, 0, 0, NULL);
    change(2, EVFILT_USER, 0, NOTE_TRIGGER, 0, NULL);
    show("dispatch fires", poll1(e, 8, 0), e);
    change(2, EVFILT_USER, 0, NOTE_TRIGGER, 0, NULL);
    show("dispatch disabled after delivery", poll1(e, 8, 0), e);
    change(2, EVFILT_USER, EV_ENABLE, 0, 0, NULL);
    show("dispatch re-enabled", poll1(e, 8, 0), e);
    change(3, EVFILT_USER, EV_ADD | EV_DISABLE | EV_CLEAR, 0, 0, NULL);
    change(3, EVFILT_USER, 0, NOTE_TRIGGER, 0, NULL);
    show("disabled with trigger", poll1(e, 8, 0), e);
    change(3, EVFILT_USER, EV_ENABLE, 0, 0, NULL);
    show("enabled after trigger", poll1(e, 8, 0), e);
    change(1, EVFILT_USER, EV_DELETE, 0, 0, NULL);
    change(2, EVFILT_USER, EV_DELETE, 0, 0, NULL);
    change(3, EVFILT_USER, EV_DELETE, 0, 0, NULL);

    // EV_RECEIPT and errors
    show("receipt add", change(9, EVFILT_USER, EV_ADD | EV_RECEIPT, 0, 0, &r), &r);
    show("delete missing", change(77, EVFILT_USER, EV_DELETE | EV_RECEIPT, 0, 0, &r), &r);
    show("enable missing", change(78, EVFILT_USER, EV_ENABLE, 0, 0, &r), &r);
    change(9, EVFILT_USER, EV_DELETE, 0, 0, NULL);

    // timers: oneshot fires once and is gone; periodic counts expirations
    int n;
    change(10, EVFILT_TIMER, EV_ADD | EV_ONESHOT, NOTE_USECONDS, 20000, NULL);
    n = poll1(e, 8, 500);
    // data counts the intervals elapsed before delivery: 1, or more when the
    // read comes late (a loaded host); print whether it fired at all
    if (n == 1 && e[0].data >= 1) e[0].data = 1;
    show("oneshot timer (data clamped to 1)", n, e);
    show("oneshot gone", change(10, EVFILT_TIMER, EV_DELETE | EV_RECEIPT, 0, 0, &r), &r);
    change(11, EVFILT_TIMER, EV_ADD, NOTE_USECONDS, 10000, NULL);
    usleep(55000);
    n = poll1(e, 8, 0);
    printf("periodic timer after 55 ms: n=%d expirations>=4:%d\n", n, n == 1 && e[0].data >= 4);
    change(11, EVFILT_TIMER, EV_DELETE, 0, 0, NULL);

    // pipes: readable bytes, writable, EOF
    int fds[2];
    pipe(fds);
    dup2(fds[0], 50); // a fixed descriptor number for the output
    close(fds[0]);
    fds[0] = 50;
    change(fds[0], EVFILT_READ, EV_ADD, 0, 0, NULL);
    show("pipe empty", poll1(e, 8, 0), e);
    write(fds[1], "hello", 5);
    show("pipe 5 bytes", poll1(e, 8, 0), e);
    char buf[8];
    read(fds[0], buf, 2);
    show("pipe 3 left", poll1(e, 8, 0), e);
    read(fds[0], buf, 3);
    close(fds[1]);
    n = poll1(e, 8, 0);
    printf("pipe writer closed: n=%d eof=%d data=%lld\n", n, n == 1 && (e[0].flags & EV_EOF) != 0,
           n == 1 ? e[0].data : -1);
    change(fds[0], EVFILT_READ, EV_DELETE, 0, 0, NULL);
    close(fds[0]);

    // EVFILT_SIGNAL counts deliveries even when the signal is ignored
    signal(SIGUSR1, SIG_IGN);
    change(SIGUSR1, EVFILT_SIGNAL, EV_ADD | EV_CLEAR, 0, 0, NULL);
    raise(SIGUSR1);
    raise(SIGUSR1);
    show("signal twice", poll1(e, 8, 100), e);
    change(SIGUSR1, EVFILT_SIGNAL, EV_DELETE, 0, 0, NULL);

    // EVFILT_MACHPORT with EV_DISPATCH
    mach_port_t p;
    mach_port_allocate(mach_task_self(), MACH_PORT_RIGHT_RECEIVE, &p);
    mach_port_insert_right(mach_task_self(), p, p, MACH_MSG_TYPE_MAKE_SEND);
    change(p, EVFILT_MACHPORT, EV_ADD | EV_DISPATCH, 0, 0, NULL);
    show("port empty", poll1(e, 8, 0), e);
    mach_msg_header_t h = {.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0), .msgh_size = sizeof h,
                           .msgh_remote_port = p, .msgh_id = 7};
    mach_msg(&h, MACH_SEND_MSG, sizeof h, 0, 0, 0, 0);
    n = poll1(e, 8, 0);
    printf("port message: n=%d same_port=%d\n", n, n == 1 && e[0].ident == p);
    printf("port dispatch disabled: n=%d\n", poll1(e, 8, 0));
    change(p, EVFILT_MACHPORT, EV_ENABLE, 0, 0, NULL);
    printf("port re-enabled, still queued: n=%d\n", poll1(e, 8, 0));
    attributed_workloop();
    return 0;
}
