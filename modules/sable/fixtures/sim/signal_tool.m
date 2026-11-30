// Signal delivery, against the real Simulator (signal_tool.expected):
// handlers with siginfo, masks and pending signals, delivery to a chosen
// thread, sigsuspend, SA_RESETHAND, EINTR vs SA_RESTART, SIGALRM timers.
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>
#include <sys/time.h>
#include <unistd.h>

static atomic_int hits[32];
static atomic_int last_code, last_pid_ok;
static pthread_t worker;
static atomic_int on_worker;

static void handler(int sig, siginfo_t *si, void *ctx) {
    (void)ctx;
    atomic_fetch_add(&hits[sig], 1);
    atomic_store(&last_code, si->si_code);
    atomic_store(&last_pid_ok, si->si_pid == getpid());
    if (pthread_equal(pthread_self(), worker)) atomic_store(&on_worker, 1);
}

static void install(int sig, int flags) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = handler;
    sa.sa_flags = SA_SIGINFO | flags;
    sigemptyset(&sa.sa_mask);
    sigaction(sig, &sa, NULL);
}

static void *worker_main(void *arg) {
    (void)arg;
    sigset_t s;
    sigemptyset(&s);
    sigaddset(&s, SIGUSR1);
    pthread_sigmask(SIG_UNBLOCK, &s, NULL);
    for (int i = 0; i < 200 && !atomic_load(&on_worker); i++) usleep(5000);
    return NULL;
}

static void *late_writer(void *arg) {
    usleep(100000);
    write(*(int *)arg, "x", 1);
    return NULL;
}

int main(void) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    install(SIGUSR1, 0);
    install(SIGUSR2, SA_RESETHAND);

    raise(SIGUSR1);
    printf("raise: hits=%d code=%d pid_ok=%d\n", hits[SIGUSR1], last_code, last_pid_ok);
    kill(getpid(), SIGUSR1);
    printf("kill self: hits=%d code=%d\n", hits[SIGUSR1], last_code);

    // blocked: pending, delivered once on unblock
    sigset_t s, old, pend;
    sigemptyset(&s);
    sigaddset(&s, SIGUSR1);
    sigprocmask(SIG_BLOCK, &s, &old);
    raise(SIGUSR1);
    raise(SIGUSR1);
    sigpending(&pend);
    printf("blocked: hits=%d pending=%d\n", hits[SIGUSR1], sigismember(&pend, SIGUSR1));
    sigprocmask(SIG_SETMASK, &old, NULL);
    printf("unblocked: hits=%d\n", hits[SIGUSR1]);

    // SA_RESETHAND: the second one would take the default action, so check the disposition
    raise(SIGUSR2);
    struct sigaction now;
    sigaction(SIGUSR2, NULL, &now);
    printf("resethand: hits=%d now_default=%d\n", hits[SIGUSR2], now.sa_handler == SIG_DFL);

    // delivery to one thread: main blocks SIGUSR1, the worker unblocks it
    sigprocmask(SIG_BLOCK, &s, NULL);
    pthread_create(&worker, NULL, worker_main, NULL);
    usleep(20000);
    pthread_kill(worker, SIGUSR1);
    pthread_join(worker, NULL);
    printf("pthread_kill: on_worker=%d hits=%d\n", on_worker, hits[SIGUSR1]);

    // sigsuspend returns after the handler ran, with EINTR
    raise(SIGUSR1); // pending again while blocked
    sigset_t none;
    sigemptyset(&none);
    int r = sigsuspend(&none);
    printf("sigsuspend: r=%d errno_eintr=%d hits=%d\n", r, errno == EINTR, hits[SIGUSR1]);
    sigprocmask(SIG_UNBLOCK, &s, NULL);

    // SIGALRM from setitimer interrupts a read without SA_RESTART
    install(SIGALRM, 0);
    int fds[2];
    pipe(fds);
    struct itimerval it = {{0, 0}, {0, 30000}};
    setitimer(ITIMER_REAL, &it, NULL);
    char c;
    ssize_t n = read(fds[0], &c, 1);
    printf("alarm read: n=%zd eintr=%d alarms=%d\n", n, n < 0 && errno == EINTR, hits[SIGALRM]);
    // with SA_RESTART the read restarts; the writer ends it
    install(SIGALRM, SA_RESTART);
    setitimer(ITIMER_REAL, &it, NULL);
    pthread_t w;
    pthread_create(&w, NULL, late_writer, &fds[1]);
    n = read(fds[0], &c, 1);
    pthread_join(w, NULL);
    printf("restart read: n=%zd alarms=%d\n", n, hits[SIGALRM]);
    printf("ignored: %d\n", signal(SIGUSR1, SIG_IGN) != SIG_ERR && raise(SIGUSR1) == 0);
    return 0;
}
