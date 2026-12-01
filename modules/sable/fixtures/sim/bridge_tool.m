// Mach rights between two processes, against the real Simulator
// (bridge_tool.expected): no-senders when the other process gives its send
// rights back, user references merging into one name, a right moved back,
// dead names, receive rights moving with and without send rights left.
//
// Two processes, one binary. The client finds the peer's control port:
//  - under Sable, by bootstrap_look_up of a daemon the broker starts
//    (tests/kernel.rs sets SABLE_DAEMON_SERVICES and SABLE_TEST_DAEMON;
//    the peer, started without arguments, sees SABLE_TEST_DAEMON);
//  - on the Simulator, where no such service exists, by spawning itself
//    with "peer" and a send right to a rendezvous port as an exception port.
// The client then asks the peer to act on rights and prints both views,
// never raw port names. kern_return_t values print as numbers.
#include <dlfcn.h>
#include <mach/mach.h>
#include <spawn.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

// <servers/bootstrap.h> is not in the iOS SDK; libSystem has these
extern mach_port_t bootstrap_port;
kern_return_t bootstrap_look_up(mach_port_t bp, const char *name, mach_port_t *sp);
kern_return_t bootstrap_check_in(mach_port_t bp, const char *name, mach_port_t *sp);

#define SERVICE "com.sable.test.bridge"

enum { OP_HOLD = 1, OP_DEALLOC, OP_MAKE, OP_DESTROY, OP_GIVE_BACK, OP_NSREQ, OP_WAIT, OP_RECV, OP_TYPE, OP_EXIT, OP_MAKE_BACK, OP_ENTRY };

typedef struct {
    mach_msg_header_t h;
    mach_msg_body_t body;
    mach_msg_port_descriptor_t port;
    int op, slot, arg;
} request_t;

typedef struct {
    mach_msg_header_t h;
    mach_msg_body_t body;
    mach_msg_port_descriptor_t port;
    int kr, a, b, c;
} reply_t;

typedef struct {
    reply_t r;
    mach_msg_trailer_t t;
    char pad[64];
} reply_buf;

typedef struct {
    request_t r;
    mach_msg_trailer_t t;
    char pad[64];
} request_buf;

static mach_port_t task;

static const char *type_name(mach_port_type_t t) {
    static char b[64];
    b[0] = 0;
    if (t & MACH_PORT_TYPE_RECEIVE) strcat(b, "receive ");
    if (t & MACH_PORT_TYPE_SEND) strcat(b, "send ");
    if (t & MACH_PORT_TYPE_SEND_ONCE) strcat(b, "send_once ");
    if (t & MACH_PORT_TYPE_DEAD_NAME) strcat(b, "dead ");
    if (!b[0]) strcat(b, "none ");
    b[strlen(b) - 1] = 0;
    return b;
}

// "type kr=K <type> send=S dead=D" for a name in this task
static void describe(char *out, size_t n, mach_port_t p) {
    mach_port_type_t t = 0;
    kern_return_t kr = mach_port_type(task, p, &t);
    if (kr) {
        snprintf(out, n, "type kr=%d", kr);
        return;
    }
    mach_port_urefs_t s = 0, d = 0;
    mach_port_get_refs(task, p, MACH_PORT_RIGHT_SEND, &s);
    mach_port_get_refs(task, p, MACH_PORT_RIGHT_DEAD_NAME, &d);
    snprintf(out, n, "type kr=0 %s send=%u dead=%u", type_name(t), s, d);
}

static void show(const char *what, mach_port_t p) {
    char b[128];
    describe(b, sizeof b, p);
    printf("%s: %s\n", what, b);
}

// A notification on `port` within `ms`: "no-senders mscount=N",
// "dead-name same=1", "send-once", or "none".
static void wait_notify(char *out, size_t n, mach_port_t port, int ms, mach_port_t named) {
    struct {
        mach_msg_header_t h;
        NDR_record_t ndr;
        uint32_t value;
        mach_msg_trailer_t t;
        char pad[64];
    } m;
    memset(&m, 0, sizeof m);
    kern_return_t kr = mach_msg(&m.h, MACH_RCV_MSG | MACH_RCV_TIMEOUT, 0, sizeof m, port, ms, MACH_PORT_NULL);
    if (kr == MACH_RCV_TIMED_OUT) {
        snprintf(out, n, "none");
    } else if (kr) {
        snprintf(out, n, "receive kr=%d", kr);
    } else if (m.h.msgh_id == MACH_NOTIFY_NO_SENDERS) {
        snprintf(out, n, "no-senders mscount=%u", m.value);
    } else if (m.h.msgh_id == MACH_NOTIFY_DEAD_NAME) {
        snprintf(out, n, "dead-name same=%d", m.value == named);
    } else if (m.h.msgh_id == MACH_NOTIFY_SEND_ONCE) {
        snprintf(out, n, "send-once");
    } else {
        snprintf(out, n, "message id=%d", m.h.msgh_id);
    }
}

// ---------------------------------------------------------------- peer

static mach_port_t held[16];
static mach_port_t peer_notify;

static void peer_reply(mach_port_t to, int kr, int a, int b, int c, mach_port_t port, mach_msg_type_name_t disp) {
    reply_t r;
    memset(&r, 0, sizeof r);
    r.h.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_MOVE_SEND_ONCE, 0) | MACH_MSGH_BITS_COMPLEX;
    r.h.msgh_size = sizeof r;
    r.h.msgh_remote_port = to;
    r.h.msgh_id = 1000;
    r.body.msgh_descriptor_count = 1;
    r.port.name = port;
    r.port.disposition = port ? disp : 0;
    r.port.type = MACH_MSG_PORT_DESCRIPTOR;
    r.kr = kr;
    r.a = a;
    r.b = b;
    r.c = c;
    mach_msg(&r.h, MACH_SEND_MSG, sizeof r, 0, MACH_PORT_NULL, 0, MACH_PORT_NULL);
}

// the peer's view of one of its names, as (kr, type, send urefs)
static void peer_view(mach_port_t p, int *kr, int *type, int *send) {
    mach_port_type_t t = 0;
    mach_port_urefs_t s = 0;
    *kr = mach_port_type(task, p, &t);
    mach_port_get_refs(task, p, MACH_PORT_RIGHT_SEND, &s);
    *type = (int)t;
    *send = (int)s;
}

static int peer_loop(mach_port_t control) {
    mach_port_allocate(task, MACH_PORT_RIGHT_RECEIVE, &peer_notify);
    for (;;) {
        request_buf b;
        memset(&b, 0, sizeof b);
        if (mach_msg(&b.r.h, MACH_RCV_MSG, 0, sizeof b, control, 0, MACH_PORT_NULL)) return 1;
        request_t *q = &b.r;
        mach_port_t reply = q->h.msgh_remote_port;
        int s = q->slot & 15, kr = 0, type = 0, send = 0;
        mach_port_t prev = MACH_PORT_NULL;
        switch (q->op) {
        case OP_HOLD: {
            int same = held[s] && held[s] == q->port.name;
            held[s] = q->port.name;
            peer_view(held[s], &kr, &type, &send);
            peer_reply(reply, kr, type, send, same, 0, 0);
            break;
        }
        case OP_DEALLOC:
            kr = mach_port_deallocate(task, held[s]);
            {
                int k2;
                peer_view(held[s], &k2, &type, &send);
                peer_reply(reply, kr, k2, type, send, 0, 0);
            }
            break;
        case OP_MAKE:
            mach_port_allocate(task, MACH_PORT_RIGHT_RECEIVE, &held[s]);
            peer_reply(reply, 0, 0, 0, 0, held[s], MACH_MSG_TYPE_MAKE_SEND);
            break;
        case OP_DESTROY:
            kr = mach_port_mod_refs(task, held[s], MACH_PORT_RIGHT_RECEIVE, -1);
            peer_reply(reply, kr, 0, 0, 0, 0, 0);
            break;
        case OP_GIVE_BACK:
            peer_reply(reply, 0, 0, 0, 0, held[s], MACH_MSG_TYPE_MOVE_SEND);
            break;
        case OP_MAKE_BACK:
            peer_reply(reply, 0, 0, 0, 0, held[s], MACH_MSG_TYPE_MAKE_SEND);
            break;
        case OP_NSREQ:
            kr = mach_port_request_notification(task, held[s], MACH_NOTIFY_NO_SENDERS, q->arg, peer_notify,
                                                MACH_MSG_TYPE_MAKE_SEND_ONCE, &prev);
            peer_reply(reply, kr, 0, 0, 0, 0, 0);
            break;
        case OP_WAIT: {
            char out[64];
            wait_notify(out, sizeof out, peer_notify, q->arg, MACH_PORT_NULL);
            // no-senders mscount=N -> (1, N); none -> (0, 0); other -> (2, 0)
            unsigned v = 0;
            int what = strncmp(out, "none", 4) == 0 ? 0 : sscanf(out, "no-senders mscount=%u", &v) == 1 ? 1 : 2;
            peer_reply(reply, 0, what, (int)v, 0, 0, 0);
            break;
        }
        case OP_RECV: {
            request_buf m;
            memset(&m, 0, sizeof m);
            kr = mach_msg(&m.r.h, MACH_RCV_MSG | MACH_RCV_TIMEOUT, 0, sizeof m, held[s], q->arg, MACH_PORT_NULL);
            peer_reply(reply, kr, kr ? 0 : m.r.h.msgh_id, 0, 0, 0, 0);
            break;
        }
        case OP_TYPE:
            peer_view(held[s], &kr, &type, &send);
            peer_reply(reply, kr, type, send, 0, 0, 0);
            break;
        case OP_ENTRY: {
            // The size and protection mask used by lsd for its database.
            memory_object_size_t length = 25 * vm_page_size;
            vm_address_t source = 0;
            mach_port_t entry = MACH_PORT_NULL;
            kr = vm_allocate(task, &source, length, VM_FLAGS_ANYWHERE);
            if (!kr) {
                *(uint32_t *)(source + vm_page_size) = 41;
                kr = mach_make_memory_entry_64(task, &length, source,
                                               MAP_MEM_VM_COPY | VM_PROT_IS_MASK | q->arg, &entry, 0);
                *(uint32_t *)(source + vm_page_size) = 99;
                vm_deallocate(task, source, length);
            }
            peer_reply(reply, kr, (int)(length / vm_page_size), 0, 0, entry, MACH_MSG_TYPE_MOVE_SEND);
            break;
        }
        case OP_EXIT:
            peer_reply(reply, 0, 0, 0, 0, 0, 0);
            return 0;
        }
    }
}

static int peer_main(int spawned) {
    mach_port_t control = MACH_PORT_NULL;
    if (spawned) {
        // the client's rendezvous port, as our RPC-alert exception port
        exception_mask_t masks[EXC_TYPES_COUNT];
        mach_msg_type_number_t n = EXC_TYPES_COUNT;
        exception_handler_t ports[EXC_TYPES_COUNT];
        exception_behavior_t behaviors[EXC_TYPES_COUNT];
        thread_state_flavor_t flavors[EXC_TYPES_COUNT];
        if (task_get_exception_ports(task, EXC_MASK_RPC_ALERT, masks, &n, ports, behaviors, flavors) || n < 1)
            return 1;
        mach_port_allocate(task, MACH_PORT_RIGHT_RECEIVE, &control);
        struct {
            mach_msg_header_t h;
            mach_msg_body_t body;
            mach_msg_port_descriptor_t port;
        } m;
        memset(&m, 0, sizeof m);
        m.h.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0) | MACH_MSGH_BITS_COMPLEX;
        m.h.msgh_size = sizeof m;
        m.h.msgh_remote_port = ports[0];
        m.body.msgh_descriptor_count = 1;
        m.port.name = control;
        m.port.disposition = MACH_MSG_TYPE_MAKE_SEND;
        m.port.type = MACH_MSG_PORT_DESCRIPTOR;
        if (mach_msg(&m.h, MACH_SEND_MSG, sizeof m, 0, MACH_PORT_NULL, 0, MACH_PORT_NULL)) return 1;
        // the hello's send right was only for the hand-off
        mach_port_deallocate(task, ports[0]);
    } else if (bootstrap_check_in(bootstrap_port, SERVICE, &control)) {
        return 1;
    }
    return peer_loop(control);
}

// -------------------------------------------------------------- client

static mach_port_t peer, reply_port, notify;

static reply_t call(int op, int slot, int arg, mach_port_t port, mach_msg_type_name_t disp) {
    // mach_msg receives the reply into the buffer the request was sent from
    union {
        request_t q;
        reply_buf b;
    } u;
    memset(&u, 0, sizeof u);
    request_t *q = &u.q;
    q->h.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, MACH_MSG_TYPE_MAKE_SEND_ONCE) | MACH_MSGH_BITS_COMPLEX;
    q->h.msgh_size = sizeof *q;
    q->h.msgh_remote_port = peer;
    q->h.msgh_local_port = reply_port;
    q->h.msgh_id = 500 + op;
    q->body.msgh_descriptor_count = 1;
    q->port.name = port;
    q->port.disposition = port ? disp : 0;
    q->port.type = MACH_MSG_PORT_DESCRIPTOR;
    q->op = op;
    q->slot = slot;
    q->arg = arg;
    kern_return_t kr = mach_msg(&q->h, MACH_SEND_MSG | MACH_RCV_MSG | MACH_RCV_TIMEOUT, sizeof *q, sizeof u,
                                reply_port, 10000, MACH_PORT_NULL);
    if (kr) {
        printf("call %d: kr=%d\n", op, kr);
        exit(1);
    }
    return u.b.r;
}

// the peer's view: "peer: type kr=K <type> send=S"
static void show_peer(const char *what, int kr, int type, int send) {
    if (kr)
        printf("%s: peer type kr=%d\n", what, kr);
    else
        printf("%s: peer type kr=0 %s send=%d\n", what, type_name((mach_port_type_t)type), send);
}

static void hold(const char *what, int slot, mach_port_t p, mach_msg_type_name_t disp) {
    reply_t r = call(OP_HOLD, slot, 0, p, disp);
    show_peer(what, r.kr, r.a, r.b);
    if (r.c) printf("%s: peer merged it into the name it had\n", what);
}

static void dealloc(const char *what, int slot) {
    reply_t r = call(OP_DEALLOC, slot, 0, 0, 0);
    printf("%s: peer deallocate kr=%d\n", what, r.kr);
    show_peer(what, r.a, r.b, r.c);
}

static void client_wait(const char *what, int ms, mach_port_t named) {
    char out[64];
    wait_notify(out, sizeof out, notify, ms, named);
    printf("%s: %s\n", what, out);
}

static void peer_wait(const char *what, int ms) {
    reply_t r = call(OP_WAIT, 0, ms, 0, 0);
    if (r.a == 0)
        printf("%s: peer none\n", what);
    else if (r.a == 1)
        printf("%s: peer no-senders mscount=%d\n", what, r.b);
    else
        printf("%s: peer other notification\n", what);
}

static mach_port_t receive_right(void) {
    mach_port_t p = MACH_PORT_NULL;
    mach_port_allocate(task, MACH_PORT_RIGHT_RECEIVE, &p);
    return p;
}

static void request_ns(mach_port_t p) {
    mach_port_t prev = MACH_PORT_NULL;
    kern_return_t kr =
        mach_port_request_notification(task, p, MACH_NOTIFY_NO_SENDERS, 1, notify, MACH_MSG_TYPE_MAKE_SEND_ONCE, &prev);
    if (kr) printf("no-senders request kr=%d\n", kr);
}

static int find_peer(const char *self) {
    if (bootstrap_look_up(bootstrap_port, SERVICE, &peer) == KERN_SUCCESS) return 0;
    // the Simulator: spawn the peer with a rendezvous port
    typedef int (*setexc_t)(posix_spawnattr_t *, exception_mask_t, mach_port_t, exception_behavior_t,
                            thread_state_flavor_t);
    setexc_t setexc = (setexc_t)dlsym(RTLD_DEFAULT, "posix_spawnattr_setexceptionports_np");
    if (!setexc) return 1;
    mach_port_t rv = receive_right();
    mach_port_insert_right(task, rv, rv, MACH_MSG_TYPE_MAKE_SEND);
    posix_spawnattr_t attr;
    posix_spawnattr_init(&attr);
    setexc(&attr, EXC_MASK_RPC_ALERT, rv, EXCEPTION_DEFAULT, 0);
    pid_t pid;
    char *argv[] = {(char *)self, "peer", NULL};
    extern char **environ;
    if (posix_spawn(&pid, self, NULL, &attr, argv, environ)) return 1;
    mach_port_deallocate(task, rv); // the child has its own
    struct {
        mach_msg_header_t h;
        mach_msg_body_t body;
        mach_msg_port_descriptor_t port;
        mach_msg_trailer_t t;
        char pad[64];
    } m;
    memset(&m, 0, sizeof m);
    if (mach_msg(&m.h, MACH_RCV_MSG | MACH_RCV_TIMEOUT, 0, sizeof m, rv, 10000, MACH_PORT_NULL)) return 1;
    peer = m.port.name;
    mach_port_mod_refs(task, rv, MACH_PORT_RIGHT_RECEIVE, -1);
    return 0;
}

int main(int argc, char **argv) {
    task = mach_task_self();
    setvbuf(stdout, NULL, _IOLBF, 0);
    if (argc > 1 && strcmp(argv[1], "peer") == 0) return peer_main(1);
    if (getenv("SABLE_TEST_DAEMON")) return peer_main(0);
    if (find_peer(argv[0])) {
        printf("no peer\n");
        return 1;
    }
    reply_port = receive_right();
    notify = receive_right();

    // 1. the peer holds the only send right, then deallocates it
    mach_port_t r1 = receive_right();
    request_ns(r1);
    hold("1 held", 0, r1, MACH_MSG_TYPE_MAKE_SEND);
    show("1 here", r1);
    client_wait("1 while held", 300, 0);
    dealloc("1 dealloc", 0);
    client_wait("1 after", 5000, 0);

    // 2. two copies merge into one name with two references
    mach_port_t r2 = receive_right();
    mach_port_insert_right(task, r2, r2, MACH_MSG_TYPE_MAKE_SEND);
    request_ns(r2);
    hold("2 first", 1, r2, MACH_MSG_TYPE_COPY_SEND);
    hold("2 second", 1, r2, MACH_MSG_TYPE_COPY_SEND);
    mach_port_deallocate(task, r2);
    show("2 here", r2);
    client_wait("2 peer holds two", 300, 0);
    dealloc("2 dealloc", 1);
    client_wait("2 peer holds one", 300, 0);
    dealloc("2 dealloc", 1);
    client_wait("2 after", 5000, 0);

    // 3. the peer moves its right back
    mach_port_t r3 = receive_right();
    request_ns(r3);
    hold("3 held", 2, r3, MACH_MSG_TYPE_MAKE_SEND);
    reply_t r = call(OP_GIVE_BACK, 2, 0, 0, 0);
    printf("3 back: same name %d\n", r.port.name == r3);
    show("3 back", r3);
    reply_t t = call(OP_TYPE, 2, 0, 0, 0);
    show_peer("3 back", t.kr, t.a, t.b);
    client_wait("3 held here", 300, 0);
    mach_port_deallocate(task, r3);
    client_wait("3 after", 5000, 0);

    // 4. a right to the peer's port, which it destroys
    r = call(OP_MAKE, 3, 0, 0, 0);
    mach_port_t p4 = r.port.name;
    show("4 got", p4);
    mach_port_t prev = MACH_PORT_NULL;
    kern_return_t kr = mach_port_request_notification(task, p4, MACH_NOTIFY_DEAD_NAME, 0, notify,
                                                      MACH_MSG_TYPE_MAKE_SEND_ONCE, &prev);
    printf("4 dead-name request kr=%d\n", kr);
    r = call(OP_DESTROY, 3, 0, 0, 0);
    printf("4 peer destroy kr=%d\n", r.kr);
    client_wait("4 after", 5000, p4);
    show("4 after", p4);
    mach_port_deallocate(task, p4);
    mach_port_deallocate(task, p4);
    show("4 deallocated twice", p4);

    // 5. a receive right moves with no send right left here
    mach_port_t r5 = receive_right();
    hold("5 moved", 4, r5, MACH_MSG_TYPE_MOVE_RECEIVE);
    show("5 here", r5);
    r = call(OP_NSREQ, 4, 0, 0, 0);
    printf("5 peer no-senders request kr=%d\n", r.kr);
    peer_wait("5 after", 5000);

    // 6. a receive right moves, a send right stays here
    mach_port_t r6 = receive_right();
    mach_port_insert_right(task, r6, r6, MACH_MSG_TYPE_MAKE_SEND);
    hold("6 moved", 5, r6, MACH_MSG_TYPE_MOVE_RECEIVE);
    show("6 here", r6);
    r = call(OP_NSREQ, 5, 1, 0, 0);
    printf("6 peer no-senders request kr=%d\n", r.kr);
    peer_wait("6 while held here", 300);
    {
        mach_msg_header_t h = {0};
        h.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0);
        h.msgh_size = sizeof h;
        h.msgh_remote_port = r6;
        h.msgh_id = 600;
        printf("6 send kr=%d\n", mach_msg(&h, MACH_SEND_MSG, sizeof h, 0, MACH_PORT_NULL, 0, MACH_PORT_NULL));
    }
    r = call(OP_RECV, 5, 5000, 0, 0);
    printf("6 peer received kr=%d id=%d\n", r.kr, r.a);
    mach_port_deallocate(task, r6);
    show("6 deallocated", r6);
    peer_wait("6 after", 5000);

    // 7. this side's right to the peer's port goes
    r = call(OP_MAKE, 6, 0, 0, 0);
    mach_port_t p7 = r.port.name;
    r = call(OP_NSREQ, 6, 1, 0, 0);
    printf("7 peer no-senders request kr=%d\n", r.kr);
    peer_wait("7 while held here", 300);
    printf("7 deallocate kr=%d\n", mach_port_deallocate(task, p7));
    show("7 deallocated", p7);
    peer_wait("7 after", 5000);

    // 8. the same with mach_port_destroy
    r = call(OP_MAKE, 7, 0, 0, 0);
    mach_port_t p8 = r.port.name;
    call(OP_NSREQ, 7, 1, 0, 0);
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    printf("8 destroy kr=%d\n", mach_port_destroy(task, p8));
#pragma clang diagnostic pop
    peer_wait("8 after", 5000);

    // 9. a receive right moves with a send right left here; the new owner
    // sends a new send right back, which joins the name here
    mach_port_t r9 = receive_right();
    mach_port_insert_right(task, r9, r9, MACH_MSG_TYPE_MAKE_SEND);
    hold("9 moved", 8, r9, MACH_MSG_TYPE_MOVE_RECEIVE);
    r = call(OP_NSREQ, 8, 1, 0, 0);
    printf("9 peer no-senders request kr=%d\n", r.kr);
    r = call(OP_MAKE_BACK, 8, 0, 0, 0);
    printf("9 back: same name %d\n", r.port.name == r9);
    show("9 back", r9);
    mach_port_deallocate(task, r9);
    peer_wait("9 one left here", 300);
    mach_port_deallocate(task, r9);
    show("9 deallocated twice", r9);
    peer_wait("9 after", 5000);

    // A right outlives its creator's source mapping. A private writable
    // reader can edit its view without changing the next reader's bytes.
    for (int permission = VM_PROT_READ; permission <= VM_PROT_DEFAULT; permission += VM_PROT_WRITE) {
        reply_t entry = call(OP_ENTRY, 0, permission, 0, 0);
        printf("entry %d create kr=%d pages=%d\n", permission, entry.kr, entry.a);
        if (entry.kr) return 1;
        if (permission == VM_PROT_READ) {
            call(OP_HOLD, 9, 0, entry.port.name, MACH_MSG_TYPE_COPY_SEND);
            reply_t back = call(OP_GIVE_BACK, 9, 0, 0, 0);
            printf("entry %d returned same name=%d\n", permission, back.port.name == entry.port.name);
            mach_port_deallocate(task, back.port.name);
        } else {
            call(OP_EXIT, 0, 0, 0, 0);
        }
        vm_address_t first = 0, second = 0;
        vm_prot_t mask = VM_PROT_IS_MASK | VM_PROT_DEFAULT;
        kr = vm_map(task, &first, vm_page_size, 0, VM_FLAGS_ANYWHERE, entry.port.name,
                    vm_page_size, TRUE, mask, mask, VM_INHERIT_NONE);
        printf("entry %d map kr=%d\n", permission, kr);
        if (kr) return 1;
        printf("entry %d value=%u upgrade=%d\n", permission, *(uint32_t *)first,
               vm_protect(task, first, vm_page_size, FALSE, VM_PROT_DEFAULT));
        if (permission & VM_PROT_WRITE) {
            *(uint32_t *)first = 61;
            kr = vm_protect(task, first, vm_page_size, TRUE, VM_PROT_READ);
            printf("entry %d lower max=%d upgrade=%d\n", permission, kr,
                   vm_protect(task, first, vm_page_size, FALSE, VM_PROT_DEFAULT));
        }
        kr = vm_map(task, &second, vm_page_size, 0, VM_FLAGS_ANYWHERE, entry.port.name,
                    vm_page_size, FALSE, VM_PROT_READ, VM_PROT_READ, VM_INHERIT_NONE);
        if (kr) return 1;
        mach_port_deallocate(task, entry.port.name);
        printf("entry %d after release first=%u second=%u\n", permission, *(uint32_t *)first,
               *(uint32_t *)second);
        vm_deallocate(task, first, vm_page_size);
        vm_deallocate(task, second, vm_page_size);
    }

    printf("done\n");
    return 0;
}
