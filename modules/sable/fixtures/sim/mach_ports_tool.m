// Mach port lifetimes, against the real Simulator (mach_ports_tool.expected):
// rights and reference counts, dead names, dead-name / no-senders /
// send-once notifications, port-set membership, queue limits.
// Prints one line per check; kern_return_t values as numbers.
#include <mach/mach.h>
#include <stdio.h>
#include <string.h>

static mach_port_t task;

static mach_port_t receive_right(void) {
    mach_port_t p = MACH_PORT_NULL;
    mach_port_allocate(task, MACH_PORT_RIGHT_RECEIVE, &p);
    return p;
}

static void refs(const char *what, mach_port_t p) {
    mach_port_urefs_t r = 0, s = 0, d = 0, so = 0;
    mach_port_get_refs(task, p, MACH_PORT_RIGHT_RECEIVE, &r);
    mach_port_get_refs(task, p, MACH_PORT_RIGHT_SEND, &s);
    mach_port_get_refs(task, p, MACH_PORT_RIGHT_SEND_ONCE, &so);
    mach_port_get_refs(task, p, MACH_PORT_RIGHT_DEAD_NAME, &d);
    printf("%s: receive=%u send=%u send_once=%u dead=%u\n", what, r, s, so, d);
}

static const char *type_name(mach_port_type_t t) {
    static char b[64];
    b[0] = 0;
    if (t & MACH_PORT_TYPE_RECEIVE) strcat(b, "receive ");
    if (t & MACH_PORT_TYPE_SEND) strcat(b, "send ");
    if (t & MACH_PORT_TYPE_SEND_ONCE) strcat(b, "send_once ");
    if (t & MACH_PORT_TYPE_PORT_SET) strcat(b, "set ");
    if (t & MACH_PORT_TYPE_DEAD_NAME) strcat(b, "dead ");
    if (!b[0]) strcat(b, "none ");
    return b;
}

static void type(const char *what, mach_port_t p) {
    mach_port_type_t t = 0;
    kern_return_t kr = mach_port_type(task, p, &t);
    printf("%s: type kr=%d %s\n", what, kr, kr ? "" : type_name(t));
}

typedef struct {
    mach_msg_header_t h;
    mach_msg_trailer_t t;
    char pad[64];
} rmsg;

static kern_return_t send_simple(mach_port_t to, int id, mach_msg_type_name_t disp, mach_port_t reply,
                                 mach_msg_type_name_t rdisp, mach_msg_option_t extra, mach_msg_timeout_t tmo) {
    mach_msg_header_t h = {0};
    h.msgh_bits = MACH_MSGH_BITS(disp, rdisp);
    h.msgh_size = sizeof h;
    h.msgh_remote_port = to;
    h.msgh_local_port = reply;
    h.msgh_id = id;
    return mach_msg(&h, MACH_SEND_MSG | extra, sizeof h, 0, MACH_PORT_NULL, tmo, MACH_PORT_NULL);
}

static kern_return_t receive(mach_port_t on, rmsg *m, mach_msg_timeout_t tmo) {
    memset(m, 0, sizeof *m);
    return mach_msg(&m->h, MACH_RCV_MSG | MACH_RCV_TIMEOUT, 0, sizeof *m, on, tmo, MACH_PORT_NULL);
}

int main(void) {
    setvbuf(stdout, NULL, _IOLBF, 0);
    task = mach_task_self();
    rmsg m;

    // 1. rights and references
    mach_port_t p = receive_right();
    refs("allocate", p);
    mach_port_insert_right(task, p, p, MACH_MSG_TYPE_MAKE_SEND);
    mach_port_insert_right(task, p, p, MACH_MSG_TYPE_MAKE_SEND);
    refs("two sends", p);
    type("two sends", p);
    printf("deallocate send kr=%d\n", mach_port_deallocate(task, p));
    refs("one send", p);
    printf("mod_refs send -5 kr=%d\n", mach_port_mod_refs(task, p, MACH_PORT_RIGHT_SEND, -5));

    // 2. a message to it and back
    printf("send kr=%d\n", send_simple(p, 100, MACH_MSG_TYPE_COPY_SEND, 0, 0, 0, 0));
    kern_return_t kr = receive(p, &m, 0);
    printf("receive kr=%d id=%d size=%u\n", kr, m.h.msgh_id, m.h.msgh_size);
    printf("receive empty kr=%#x\n", receive(p, &m, 0));

    // 3. dead names: the receive right goes, the send right becomes a dead name
    mach_port_t notify = receive_right();
    mach_port_t prev = MACH_PORT_NULL;
    kr = mach_port_request_notification(task, p, MACH_NOTIFY_DEAD_NAME, 0, notify,
                                        MACH_MSG_TYPE_MAKE_SEND_ONCE, &prev);
    printf("request dead-name kr=%d prev=%d\n", kr, prev != MACH_PORT_NULL);
    printf("destroy receive kr=%d\n", mach_port_mod_refs(task, p, MACH_PORT_RIGHT_RECEIVE, -1));
    type("after receive destroyed", p);
    refs("after receive destroyed", p);
    printf("send to dead name kr=%#x\n", send_simple(p, 101, MACH_MSG_TYPE_COPY_SEND, 0, 0, 0, 0));
    kr = receive(notify, &m, 100);
    printf("dead-name notification kr=%d id=%d\n", kr, kr ? 0 : m.h.msgh_id);
    printf("deallocate dead name kr=%d\n", mach_port_deallocate(task, p));
    type("dead name deallocated", p);

    // 4. no-senders
    mach_port_t q = receive_right();
    mach_port_insert_right(task, q, q, MACH_MSG_TYPE_MAKE_SEND);
    kr = mach_port_request_notification(task, q, MACH_NOTIFY_NO_SENDERS, 0, notify,
                                        MACH_MSG_TYPE_MAKE_SEND_ONCE, &prev);
    printf("request no-senders kr=%d\n", kr);
    printf("no notification yet kr=%#x\n", receive(notify, &m, 50));
    mach_port_deallocate(task, q);
    kr = receive(notify, &m, 100);
    printf("no-senders notification kr=%d id=%d\n", kr, kr ? 0 : m.h.msgh_id);
    type("receive only", q);

    // 5. send-once right destroyed unused
    mach_port_t so = MACH_PORT_NULL;
    mach_msg_type_name_t got = 0;
    kr = mach_port_extract_right(task, q, MACH_MSG_TYPE_MAKE_SEND_ONCE, &so, &got);
    printf("make send-once kr=%d type=%u\n", kr, got);
    refs("send-once", so);
    printf("deallocate send-once kr=%d\n", mach_port_deallocate(task, so));
    kr = receive(q, &m, 100);
    printf("send-once notification kr=%d id=%d\n", kr, kr ? 0 : m.h.msgh_id);

    // 6. port sets
    mach_port_t a = receive_right(), b = receive_right(), s1 = MACH_PORT_NULL, s2 = MACH_PORT_NULL;
    mach_port_allocate(task, MACH_PORT_RIGHT_PORT_SET, &s1);
    mach_port_allocate(task, MACH_PORT_RIGHT_PORT_SET, &s2);
    type("set", s1);
    printf("insert a->s1 kr=%d\n", mach_port_insert_member(task, a, s1));
    printf("insert b->s1 kr=%d\n", mach_port_insert_member(task, b, s1));
    printf("insert a->s2 kr=%d\n", mach_port_insert_member(task, a, s2));
    printf("insert a->s1 again kr=%d\n", mach_port_insert_member(task, a, s1));
    mach_port_name_array_t members;
    mach_msg_type_number_t n = 0;
    kr = mach_port_get_set_status(task, s1, &members, &n);
    printf("s1 members kr=%d count=%u\n", kr, n);
    if (!kr) vm_deallocate(task, (vm_address_t)members, n * sizeof(members[0]));
    mach_port_insert_right(task, b, b, MACH_MSG_TYPE_MAKE_SEND);
    send_simple(b, 200, MACH_MSG_TYPE_COPY_SEND, 0, 0, 0, 0);
    kr = receive(s1, &m, 100);
    printf("receive on s1 kr=%d id=%d from_b=%d\n", kr, m.h.msgh_id, m.h.msgh_local_port == b);
    printf("receive on s2 (a only) kr=%#x\n", receive(s2, &m, 50));
    printf("extract b from s2 kr=%d\n", mach_port_extract_member(task, b, s2));
    printf("extract b from s1 kr=%d\n", mach_port_extract_member(task, b, s1));
    send_simple(b, 201, MACH_MSG_TYPE_COPY_SEND, 0, 0, 0, 0);
    printf("receive on s1 after extract kr=%#x\n", receive(s1, &m, 50));
    kr = receive(b, &m, 0);
    printf("receive on b kr=%d id=%d\n", kr, m.h.msgh_id);
    mach_port_mod_refs(task, a, MACH_PORT_RIGHT_RECEIVE, -1);
    kr = mach_port_get_set_status(task, s1, &members, &n);
    printf("s1 after a destroyed kr=%d count=%u\n", kr, n);
    if (!kr) vm_deallocate(task, (vm_address_t)members, n * sizeof(members[0]));
    printf("destroy set kr=%d\n", mach_port_mod_refs(task, s1, MACH_PORT_RIGHT_PORT_SET, -1));
    type("set destroyed", s1);

    // 7. queue limit
    mach_port_t l = receive_right();
    mach_port_insert_right(task, l, l, MACH_MSG_TYPE_MAKE_SEND);
    mach_port_limits_t lim = {.mpl_qlimit = 1};
    printf("qlimit 1 kr=%d\n", mach_port_set_attributes(task, l, MACH_PORT_LIMITS_INFO,
                                                        (mach_port_info_t)&lim, MACH_PORT_LIMITS_INFO_COUNT));
    printf("send 1 kr=%#x\n", send_simple(l, 300, MACH_MSG_TYPE_COPY_SEND, 0, 0, MACH_SEND_TIMEOUT, 0));
    printf("send 2 kr=%#x\n", send_simple(l, 301, MACH_MSG_TYPE_COPY_SEND, 0, 0, MACH_SEND_TIMEOUT, 0));
    mach_port_status_t st;
    mach_msg_type_number_t c = MACH_PORT_RECEIVE_STATUS_COUNT;
    kr = mach_port_get_attributes(task, l, MACH_PORT_RECEIVE_STATUS, (mach_port_info_t)&st, &c);
    printf("status kr=%d msgcount=%u qlimit=%u srights=%d\n", kr, st.mps_msgcount, st.mps_qlimit, st.mps_srights);
    printf("invalid name kr=%d\n", mach_port_deallocate(task, 0x7fff03));
    return 0;
}
