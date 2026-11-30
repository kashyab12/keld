/* libsystem_kernel: Mach messages, MIG reply ports, vouchers, and the MIG
 * client routines the runtime calls (wire format: mach/message.h and the
 * public .defs interfaces; routine numbers in names.rs). */
#include "sable_libsystem.h"

kern_return_t mach_port_mod_refs(mach_port_t, mach_port_t, mach_port_right_t, mach_port_delta_t);
kern_return_t mach_port_deallocate(mach_port_t, mach_port_t);
kern_return_t mach_port_destruct(mach_port_t, mach_port_t, mach_port_delta_t, uint64_t);
kern_return_t mach_vm_allocate(mach_port_t, mach_vm_address_t *, mach_vm_size_t, int);
kern_return_t mach_vm_deallocate(mach_port_t, mach_vm_address_t, mach_vm_size_t);
extern mach_port_t mach_task_self_;
extern const NDR_record_t NDR_record;

/* ---- mach_msg ---- */

/* mach_msg2_trap with the header passed in registers: bits|send_size,
 * remote|local, voucher|id, descriptor count|receive name, receive
 * size|priority, timeout. XNU on arm64 accepts only this form. */
/* The kind of destination, in the 64-bit options: a message queue (what
 * mach_msg sends to) or a kernel object (the MIG routines below). XNU
 * kills a process whose message does not match its destination. */
#define MACH64_SEND_KOBJECT_CALL 0x200000000ull
#define MACH64_SEND_MQ_CALL 0x400000000ull
/* mach_msg2_trap with the retries a caller expects: interrupted sends and
 * receives go again with the registers of the first attempt (after the
 * send the header in memory no longer names the destination a sync wait is
 * linked to); a retried receive drops MACH_SEND_MSG and the send size, and
 * after a send+receive also MACH_RCV_SYNC_WAIT. The interrupt options are
 * this library's to act on, never the kernel's. libdispatch calls this
 * directly. */
EXPORT mach_msg_return_t mach_msg2_internal(void *data, uint64_t opt, uint64_t bits_size, uint64_t remote_local,
                                            uint64_t voucher_id, uint64_t desc_rcvname, uint64_t rcvsize_prio,
                                            uint64_t timeout) {
  const uint64_t intr = MACH_SEND_INTERRUPT | MACH_RCV_INTERRUPT;
  uint64_t first = opt & ~intr;
  mach_msg_return_t mr = (mach_msg_return_t)trap8(-47, (long)data, (long)first, (long)bits_size, (long)remote_local,
                                                  (long)voucher_id, (long)desc_rcvname, (long)rcvsize_prio,
                                                  (long)timeout);
  if (mr == MACH_MSG_SUCCESS) return mr;
  if (!(opt & MACH_SEND_INTERRUPT))
    while (mr == MACH_SEND_INTERRUPTED)
      mr = (mach_msg_return_t)trap8(-47, (long)data, (long)first, (long)bits_size, (long)remote_local,
                                    (long)voucher_id, (long)desc_rcvname, (long)rcvsize_prio, (long)timeout);
  if (!(opt & MACH_RCV_INTERRUPT) && mr == MACH_RCV_INTERRUPTED) {
    uint64_t drop = MACH_SEND_MSG | intr;
    if ((opt & (MACH_SEND_MSG | MACH_RCV_MSG)) == (MACH_SEND_MSG | MACH_RCV_MSG)) drop |= MACH_RCV_SYNC_WAIT;
    do {
      mr = (mach_msg_return_t)trap8(-47, (long)data, (long)(opt & ~drop), (long)(uint32_t)bits_size,
                                    (long)remote_local, (long)voucher_id, (long)desc_rcvname, (long)rcvsize_prio,
                                    (long)timeout);
    } while (mr == MACH_RCV_INTERRUPTED);
  }
  return mr;
}

static mach_msg_return_t msg2_kind(mach_msg_header_t *m, mach_msg_option_t option, mach_msg_size_t send_size,
                                   mach_msg_size_t rcv_size, mach_port_name_t rcv_name, mach_msg_timeout_t timeout,
                                   uint32_t priority, uint64_t kind) {
  uint32_t desc = 0;
  if ((option & MACH_SEND_MSG) && (m->msgh_bits & MACH_MSGH_BITS_COMPLEX))
    desc = ((mach_msg_body_t *)(m + 1))->msgh_descriptor_count;
  return mach_msg2_internal(m, (uint64_t)(int64_t)option | kind, (uint64_t)m->msgh_bits | (uint64_t)send_size << 32,
                            (uint64_t)m->msgh_remote_port | (uint64_t)m->msgh_local_port << 32,
                            (uint64_t)m->msgh_voucher_port | (uint64_t)(uint32_t)m->msgh_id << 32,
                            (uint64_t)desc | (uint64_t)rcv_name << 32, (uint64_t)rcv_size | (uint64_t)priority << 32,
                            timeout);
}

EXPORT mach_msg_return_t mach_msg(mach_msg_header_t *msg, mach_msg_option_t option,
                                  mach_msg_size_t send_size, mach_msg_size_t rcv_size,
                                  mach_port_name_t rcv_name, mach_msg_timeout_t timeout,
                                  mach_port_name_t notify) {
  /* sending, the notify argument carries the priority (MACH_SEND_OVERRIDE);
   * a receive-only MACH_RCV_SYNC_WAIT names in it the port it waits on */
  uint32_t prio = (option & MACH_SEND_MSG) ? notify : 0;
  if ((option & (MACH_RCV_SYNC_WAIT | MACH_RCV_MSG | MACH_SEND_MSG)) == (MACH_RCV_SYNC_WAIT | MACH_RCV_MSG))
    msg->msgh_remote_port = notify;
  return msg2_kind(msg, option, send_size, rcv_size, rcv_name, timeout, prio, MACH64_SEND_MQ_CALL);
}

EXPORT mach_msg_return_t mach_msg_overwrite(mach_msg_header_t *msg, mach_msg_option_t option,
                                            mach_msg_size_t send_size, mach_msg_size_t rcv_limit,
                                            mach_port_name_t rcv_name, mach_msg_timeout_t timeout,
                                            mach_port_name_t notify, mach_msg_header_t *rcv_msg,
                                            mach_msg_size_t rcv_scatter_size) {
  (void)rcv_scatter_size;
  if (rcv_msg && rcv_msg != msg && (option & MACH_RCV_MSG)) {
    mach_msg_return_t mr = MACH_MSG_SUCCESS;
    if (option & MACH_SEND_MSG) {
      mr = mach_msg(msg, option & ~MACH_RCV_MSG, send_size, 0, 0, timeout, notify);
      if (mr != MACH_MSG_SUCCESS) return mr;
    }
    return mach_msg(rcv_msg, option & ~MACH_SEND_MSG, 0, rcv_limit, rcv_name, timeout, notify);
  }
  return mach_msg(msg, option, send_size, rcv_limit, rcv_name, timeout, notify);
}

EXPORT mach_msg_return_t mach_msg_send(mach_msg_header_t *msg) {
  return mach_msg(msg, MACH_SEND_MSG, msg->msgh_size, 0, 0, 0, 0);
}
EXPORT mach_msg_return_t mach_msg_receive(mach_msg_header_t *msg) {
  return mach_msg(msg, MACH_RCV_MSG, 0, msg->msgh_size, msg->msgh_local_port, 0, 0);
}

static void release_right(mach_port_t name, mach_msg_type_name_t disp) {
  if (!MACH_PORT_VALID(name)) return;
  switch (disp) {
  case MACH_MSG_TYPE_MOVE_RECEIVE:
    mach_port_mod_refs(mach_task_self_, name, MACH_PORT_RIGHT_RECEIVE, -1);
    break;
  case MACH_MSG_TYPE_MOVE_SEND:
  case MACH_MSG_TYPE_COPY_SEND:
  case MACH_MSG_TYPE_MAKE_SEND:
    mach_port_deallocate(mach_task_self_, name);
    break;
  case MACH_MSG_TYPE_MOVE_SEND_ONCE:
  case MACH_MSG_TYPE_MAKE_SEND_ONCE:
    mach_port_mod_refs(mach_task_self_, name, MACH_PORT_RIGHT_SEND_ONCE, -1);
    break;
  default:
    break;
  }
}

/* Release every right and out-of-line region a received message carries. */
EXPORT void mach_msg_destroy(mach_msg_header_t *msg) {
  mach_msg_bits_t bits = msg->msgh_bits;
  release_right(msg->msgh_remote_port, MACH_MSGH_BITS_REMOTE(bits));
  release_right(msg->msgh_voucher_port, MACH_MSGH_BITS_VOUCHER(bits));
  if (!(bits & MACH_MSGH_BITS_COMPLEX)) return;
  mach_msg_body_t *body = (mach_msg_body_t *)(msg + 1);
  unsigned char *d = (unsigned char *)(body + 1);
  for (mach_msg_size_t i = 0; i < body->msgh_descriptor_count; i++) {
    unsigned type = d[11];
    if (type == MACH_MSG_PORT_DESCRIPTOR) {
      mach_msg_port_descriptor_t *p = (mach_msg_port_descriptor_t *)d;
      release_right(p->name, p->disposition);
      d += sizeof(*p);
    } else if (type == MACH_MSG_OOL_DESCRIPTOR || type == MACH_MSG_OOL_VOLATILE_DESCRIPTOR) {
      mach_msg_ool_descriptor_t *o = (mach_msg_ool_descriptor_t *)d;
      /* only memory the descriptor says is to be deallocated (a region whose
       * flag is clear belongs to someone else, as XPC's payloads do) */
      if (o->deallocate && o->size) mach_vm_deallocate(mach_task_self_, o->address, o->size);
      d += sizeof(*o);
    } else if (type == MACH_MSG_OOL_PORTS_DESCRIPTOR) {
      mach_msg_ool_ports_descriptor_t *o = (mach_msg_ool_ports_descriptor_t *)d;
      mach_port_t *ports = (mach_port_t *)(uintptr_t)o->address;
      for (mach_msg_size_t k = 0; k < o->count; k++) release_right(ports[k], o->disposition);
      if (o->deallocate && o->count) mach_vm_deallocate(mach_task_self_, o->address, o->count * sizeof(mach_port_t));
      d += sizeof(*o);
    } else if (type == MACH_MSG_GUARDED_PORT_DESCRIPTOR) {
      /* {context 0, flags 8, disposition 10, type 11, name 12} */
      uint64_t context;
      mach_port_t name;
      sable_copy(&context, d, 8);
      sable_copy(&name, d + 12, 4);
      if (d[10] == MACH_MSG_TYPE_MOVE_RECEIVE) mach_port_destruct(mach_task_self_, name, 0, context);
      else release_right(name, d[10]);
      d += 16;
    } else {
      break;
    }
  }
}

EXPORT mach_msg_return_t mach_msg_server_once(boolean_t (*demux)(mach_msg_header_t *, mach_msg_header_t *),
                                              mach_msg_size_t max_size, mach_port_t rcv_name,
                                              mach_msg_option_t options) {
  mach_vm_size_t size = (max_size + MAX_TRAILER_SIZE + PAGE16K - 1) & ~(PAGE16K - 1);
  mach_vm_address_t req = 0, rep = 0;
  kern_return_t kr = mach_vm_allocate(mach_task_self_, &req, size, 1);
  if (kr) return kr;
  kr = mach_vm_allocate(mach_task_self_, &rep, size, 1);
  if (kr) { mach_vm_deallocate(mach_task_self_, req, size); return kr; }
  mach_msg_header_t *in = (mach_msg_header_t *)(uintptr_t)req;
  mach_msg_header_t *out = (mach_msg_header_t *)(uintptr_t)rep;
  mach_msg_return_t mr = mach_msg(in, MACH_RCV_MSG | (options & 0x0f000000 /* trailer elements */), 0,
                                  (mach_msg_size_t)size, rcv_name, 0, 0);
  if (mr == MACH_MSG_SUCCESS) {
    (void)demux(in, out);
    mig_reply_error_t *e = (mig_reply_error_t *)out;
    bool simple = !(out->msgh_bits & MACH_MSGH_BITS_COMPLEX);
    if (simple && e->RetCode == MIG_NO_REPLY) {
      out->msgh_remote_port = MACH_PORT_NULL;
    } else if (simple && e->RetCode != KERN_SUCCESS && (in->msgh_bits & MACH_MSGH_BITS_COMPLEX)) {
      in->msgh_remote_port = MACH_PORT_NULL;
      mach_msg_destroy(in);
    }
    if (MACH_PORT_VALID(out->msgh_remote_port)) {
      mr = mach_msg(out, MACH_SEND_MSG | (options & MACH_SEND_TIMEOUT), out->msgh_size, 0, 0, 0, 0);
      if (mr == MACH_SEND_INVALID_DEST || mr == MACH_SEND_TIMED_OUT) mach_msg_destroy(out);
    }
  }
  mach_vm_deallocate(mach_task_self_, req, size);
  mach_vm_deallocate(mach_task_self_, rep, size);
  return mr;
}

/* mach_msg_priority_t: bits 8-15 relative priority minus one, 16-19 QoS,
 * 20-23 override QoS; a QoS outside 1..6 encodes and decodes as none, and
 * the relative priority only goes with a QoS */
static bool qos_ok(uint32_t q) { return q >= 1 && q <= 6; }
EXPORT uint32_t mach_msg_priority_encode(uint32_t override_qos, uint32_t qos, int relpri) {
  uint32_t p = qos_ok(override_qos) ? override_qos << 20 : 0;
  if (qos_ok(qos)) p |= qos << 16 | (uint32_t)(uint8_t)(relpri - 1) << 8;
  return p;
}
EXPORT uint32_t mach_msg_priority_qos(uint32_t p) { return qos_ok((p >> 16) & 0xf) ? (p >> 16) & 0xf : 0; }
EXPORT int mach_msg_priority_relpri(uint32_t p) {
  return mach_msg_priority_qos(p) ? (int8_t)((p >> 8) & 0xff) + 1 : 0;
}
EXPORT uint32_t mach_msg_priority_overide_qos(uint32_t p) { return qos_ok((p >> 20) & 0xf) ? (p >> 20) & 0xf : 0; }

/* ---- vouchers: libdispatch owns them and installs its functions with
 * __libkernel_voucher_init; without them messages carry no voucher ---- */

struct voucher_hooks {
  uintptr_t version;
  boolean_t (*set)(mach_msg_header_t *);
  void (*clear)(mach_msg_header_t *);
  void *(*adopt)(mach_msg_header_t *);
  void (*revert)(void *);
};
static const struct voucher_hooks no_hooks;
static const struct voucher_hooks *voucher_hooks = &no_hooks;

EXPORT int __libkernel_voucher_init(const struct voucher_hooks *hooks) {
  voucher_hooks = hooks ? hooks : &no_hooks;
  return 0;
}
EXPORT boolean_t voucher_mach_msg_set(mach_msg_header_t *msg) {
  return voucher_hooks->set ? voucher_hooks->set(msg) : 0;
}
EXPORT void voucher_mach_msg_clear(mach_msg_header_t *msg) {
  if (voucher_hooks->clear) voucher_hooks->clear(msg);
}
#define VOUCHER_MACH_MSG_STATE_UNCHANGED ((void *)~0ul)
EXPORT void *voucher_mach_msg_adopt(mach_msg_header_t *msg) {
  return voucher_hooks->adopt ? voucher_hooks->adopt(msg) : VOUCHER_MACH_MSG_STATE_UNCHANGED;
}
EXPORT void voucher_mach_msg_revert(void *state) {
  if (voucher_hooks->revert) voucher_hooks->revert(state);
}
EXPORT kern_return_t mach_voucher_deallocate(mach_port_t voucher) {
  return mach_port_deallocate(mach_task_self_, voucher);
}

/* ---- MIG support ---- */

EXPORT mach_port_t mig_get_reply_port(void) {
  mach_port_t p = (mach_port_t)(uintptr_t)tsd_get(TSD_MIG_REPLY);
  if (!p) {
    p = (mach_port_t)trap(TRAP_reply_port, 0);
    tsd_set(TSD_MIG_REPLY, (void *)(uintptr_t)p);
  }
  return p;
}
EXPORT void mig_dealloc_reply_port(mach_port_t port) {
  tsd_set(TSD_MIG_REPLY, 0);
  mach_port_mod_refs(mach_task_self_, port, MACH_PORT_RIGHT_RECEIVE, -1);
}
EXPORT void mig_put_reply_port(mach_port_t port) { (void)port; }

EXPORT mach_port_t mig_get_special_reply_port(void) {
  mach_port_t p = (mach_port_t)(uintptr_t)tsd_get(TSD_MACH_SPECIAL_REPLY);
  if (!p) {
    p = (mach_port_t)trap(TRAP_thread_get_special_reply_port, 0);
    tsd_set(TSD_MACH_SPECIAL_REPLY, (void *)(uintptr_t)p);
  }
  return p;
}
/* which: 0 both rights, 1 the receive right, 2 the send right */
EXPORT kern_return_t thread_destruct_special_reply_port(mach_port_t port, int which) {
  switch (which) {
  case 0: return mach_port_destruct(mach_task_self_, port, -1, 0);
  case 1: return mach_port_destruct(mach_task_self_, port, 0, 0);
  case 2: return mach_port_deallocate(mach_task_self_, port);
  default: return KERN_INVALID_ARGUMENT;
  }
}
EXPORT void mig_dealloc_special_reply_port(mach_port_t port) {
  tsd_set(TSD_MACH_SPECIAL_REPLY, 0);
  thread_destruct_special_reply_port(port, 0);
}

EXPORT void mig_deallocate(vm_address_t addr, vm_size_t size) {
  mach_vm_deallocate(mach_task_self_, addr, size);
}

/* copy at most len bytes, always terminated; returns the bytes written
 * including the terminator */
EXPORT int mig_strncpy(char *dst, const char *src, int len) {
  if (len <= 0) return 0;
  int i = 0;
  for (; i < len - 1 && src[i]; i++) dst[i] = src[i];
  dst[i] = 0;
  return i + 1;
}
EXPORT int mig_strncpy_zerofill(char *dst, const char *src, int len) {
  if (len <= 0) return 0;
  int n = mig_strncpy(dst, src, len);
  for (int i = n; i < len; i++) dst[i] = 0;
  return n;
}

EXPORT void mig_reply_setup(mach_msg_header_t *in, mach_msg_header_t *out) {
  mig_reply_error_t *r = (mig_reply_error_t *)out;
  out->msgh_bits = MACH_MSGH_BITS(MACH_MSGH_BITS_REMOTE(in->msgh_bits), 0);
  out->msgh_size = sizeof(mig_reply_error_t);
  out->msgh_remote_port = in->msgh_remote_port;
  out->msgh_local_port = MACH_PORT_NULL;
  out->msgh_voucher_port = MACH_PORT_NULL;
  out->msgh_id = in->msgh_id + 100;
  r->NDR = NDR_record;
  r->RetCode = MIG_BAD_ID;
}

/* ---- MIG client calls ---- */

/* A request: header, optional descriptors, NDR, then 4-byte-aligned
 * arguments. A reply: the same, with RetCode first when simple. */
struct mig_msg {
  mach_msg_header_t h;
  unsigned char b[1024 + MAX_TRAILER_SIZE];
};

struct mig_req {
  struct mig_msg m;
  unsigned ndesc;
  unsigned off; /* bytes after the header */
  bool ndr;
};

static void req_init(struct mig_req *r) {
  r->ndesc = 0;
  r->off = 0;
  r->ndr = false;
}

/* Send the request to `dest` and receive the reply. On success the reply
 * is in r->m and *body points after its header, descriptors, NDR and
 * RetCode (for simple replies). */
/* MIG puts an NDR record in a request only before inline arguments: a
 * request with none (or with only port descriptors) has none. */
static kern_return_t mig_call(struct mig_req *r, mach_port_t dest, int id, const unsigned char **body,
                              const unsigned char **descs, unsigned *ndesc) {
  if (r->ndesc) sable_copy(r->m.b, &r->ndesc, 4);
  mach_port_t reply = mig_get_reply_port();
  r->m.h.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, MACH_MSG_TYPE_MAKE_SEND_ONCE) |
                     (r->ndesc ? MACH_MSGH_BITS_COMPLEX : 0);
  r->m.h.msgh_size = (mach_msg_size_t)(sizeof(mach_msg_header_t) + r->off);
  r->m.h.msgh_remote_port = dest;
  r->m.h.msgh_local_port = reply;
  r->m.h.msgh_voucher_port = 0;
  r->m.h.msgh_id = id;
  mach_msg_return_t mr = msg2_kind(&r->m.h, MACH_SEND_MSG | MACH_RCV_MSG, r->m.h.msgh_size,
                                   (mach_msg_size_t)sizeof(r->m), reply, 0, 0, MACH64_SEND_KOBJECT_CALL);
  if (mr != MACH_MSG_SUCCESS) {
    if (mr >= 0x10004000 && mr <= 0x1000400f) mig_dealloc_reply_port(reply);
    return mr;
  }
  if (r->m.h.msgh_id == 71) return MIG_SERVER_DIED;
  if (r->m.h.msgh_id != id + 100) {
    mach_msg_destroy(&r->m.h);
    return MIG_REPLY_MISMATCH;
  }
  const unsigned char *p = r->m.b;
  unsigned n = 0;
  if (r->m.h.msgh_bits & MACH_MSGH_BITS_COMPLEX) {
    sable_copy(&n, p, 4);
    p += 4;
    if (descs) *descs = p;
    for (unsigned i = 0; i < n; i++) p += (p[11] == MACH_MSG_PORT_DESCRIPTOR) ? 12 : 16;
    if (ndesc) *ndesc = n;
    /* a complex reply carries NDR only when it has inline data after it */
    if (r->m.h.msgh_size > (unsigned)(p - (const unsigned char *)&r->m.h)) p += 8;
  } else {
    kern_return_t rc;
    sable_copy(&rc, p + 8, 4);
    if (rc != KERN_SUCCESS) return rc;
    p += 12;
    if (ndesc) *ndesc = 0;
  }
  if (body) *body = p;
  return KERN_SUCCESS;
}

static uint32_t rd32(const unsigned char *p) { uint32_t v; sable_copy(&v, p, 4); return v; }




/* host */
/* Answered in the library, as Apple's does: the page size from the commpage,
 * the ATM diagnostic flag from the commpage, and no multiuser mode (an
 * embedded-only feature: KERN_NOT_SUPPORTED, even for a valid host). */
extern vm_size_t vm_kernel_page_size;
EXPORT kern_return_t host_page_size(mach_port_t host, vm_size_t *size) {
  (void)host;
  *size = vm_kernel_page_size;
  return KERN_SUCCESS;
}
EXPORT kern_return_t host_get_atm_diagnostic_flag(mach_port_t host, uint32_t *flag) {
  (void)host;
  *flag = *(volatile uint32_t *)(COMMPAGE_BASE + 0x104);
  return KERN_SUCCESS;
}
EXPORT kern_return_t host_check_multiuser_mode(mach_port_t host, uint32_t *mode) {
  (void)host; (void)mode;
  return KERN_NOT_SUPPORTED;
}
EXPORT kern_return_t host_get_multiuser_config_flags(mach_port_t host, uint32_t *flags) {
  (void)host; (void)flags;
  return KERN_NOT_SUPPORTED;
}

/* clock */

/* ports */




EXPORT boolean_t mach_task_is_self(mach_port_t task) {
  if (task == mach_task_self_) return 1;
  struct mig_req r;
  req_init(&r);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, task, 3455, &b, NULL, NULL);
  return kr == KERN_SUCCESS && rd32(b) != 0;
}

/* threads */

/* semaphores */
EXPORT kern_return_t semaphore_timedwait(mach_port_t sem, mach_timespec_t t) {
  return trap(TRAP_semaphore_timedwait, sem, t.tv_sec, t.tv_nsec);
}
EXPORT kern_return_t semaphore_timedwait_signal(mach_port_t wait, mach_port_t signal, mach_timespec_t t) {
  return trap(TRAP_semaphore_timedwait_signal, wait, signal, t.tv_sec, t.tv_nsec);
}


/* voucher MIG routines */

/* processor info and kernel-internal queries Sable does not serve */

/* eventlinks: not provided by Sable's kernel */
EXPORT kern_return_t mach_eventlink_create(mach_port_t task, int option, mach_port_t *pair) {
  (void)task; (void)option; (void)pair;
  return KERN_NOT_SUPPORTED;
}
EXPORT kern_return_t mach_eventlink_destroy(mach_port_t e) { (void)e; return KERN_NOT_SUPPORTED; }
EXPORT kern_return_t mach_eventlink_associate(mach_port_t e, mach_port_t t, uint64_t a, uint64_t b, uint64_t c,
                                              uint64_t d, int o) {
  (void)e; (void)t; (void)a; (void)b; (void)c; (void)d; (void)o;
  return KERN_NOT_SUPPORTED;
}
EXPORT kern_return_t mach_eventlink_disassociate(mach_port_t e, int o) { (void)e; (void)o; return KERN_NOT_SUPPORTED; }
EXPORT kern_return_t mach_eventlink_signal(mach_port_t e, uint64_t s) { (void)e; (void)s; return KERN_NOT_SUPPORTED; }
EXPORT kern_return_t mach_eventlink_wait_until(mach_port_t e, uint64_t *c, int o, int k, uint64_t d) {
  (void)e; (void)c; (void)o; (void)k; (void)d;
  return KERN_NOT_SUPPORTED;
}
EXPORT kern_return_t mach_eventlink_signal_wait_until(mach_port_t e, uint64_t *c, uint64_t s, int o, int k, uint64_t d) {
  (void)e; (void)c; (void)s; (void)o; (void)k; (void)d;
  return KERN_NOT_SUPPORTED;
}

/* ---- error strings ---- */

const char *mach_error_string(kern_return_t);
const char *mach_error_type(kern_return_t);
int write(int, const void *, size_t);
/* "STR TEXT\n" on stderr in one write; a NULL STR prints as empty */
EXPORT void mach_error(const char *str, kern_return_t kr) {
  const char *e = mach_error_string(kr);
  char buf[512];
  size_t n = 0;
  for (const char *p = str ? str : ""; *p && n < sizeof(buf) - 2; p++) buf[n++] = *p;
  buf[n++] = ' ';
  if (e) {
    for (const char *p = e; *p && n < sizeof(buf) - 1; p++) buf[n++] = *p;
  } else {
    /* no text: the type, then the code in hex */
    const char *t = mach_error_type(kr);
    for (const char *p = t ? t : "(?/?)"; *p && n < sizeof(buf) - 16; p++) buf[n++] = *p;
    buf[n++] = ' ';
    buf[n++] = ' ';
    buf[n++] = '(';
    unsigned v = (unsigned)kr;
    int s = 28;
    while (s > 0 && !((v >> s) & 15)) s -= 4;
    for (; s >= 0; s -= 4) buf[n++] = "0123456789abcdef"[(v >> s) & 15];
    buf[n++] = ')';
  }
  buf[n++] = '\n';
  write(2, buf, n);
}

/* ---- for the generated MIG stubs (mig_gen.c) ---- */

/* Send the request in m (header filled but for the reply port), receive the
 * reply into the same buffer of max bytes and check it is reply_id. A
 * simple reply with a nonzero RetCode returns it. */
HIDDEN kern_return_t __sable_mig_rpc(mach_msg_header_t *m, mach_msg_size_t max, int reply_id, int mq) {
  mach_port_t reply = mig_get_reply_port();
  m->msgh_local_port = reply;
  mach_msg_return_t mr = msg2_kind(m, MACH_SEND_MSG | MACH_RCV_MSG, m->msgh_size, max, reply, 0, 0,
                                   mq ? MACH64_SEND_MQ_CALL : MACH64_SEND_KOBJECT_CALL);
  if (mr != MACH_MSG_SUCCESS) {
    if (mr >= 0x10004000 && mr <= 0x1000400f) mig_dealloc_reply_port(reply);
    return mr;
  }
  if (m->msgh_id == 71) return MIG_SERVER_DIED;
  if (m->msgh_id != reply_id) {
    mach_msg_destroy(m);
    return MIG_REPLY_MISMATCH;
  }
  if (!(m->msgh_bits & MACH_MSGH_BITS_COMPLEX)) {
    kern_return_t rc;
    sable_copy(&rc, (unsigned char *)m + 32, 4);
    if (rc != KERN_SUCCESS) return rc;
  }
  return KERN_SUCCESS;
}
HIDDEN kern_return_t __sable_mig_send(mach_msg_header_t *m, int mq) {
  return msg2_kind(m, MACH_SEND_MSG, m->msgh_size, 0, 0, 0, 0, mq ? MACH64_SEND_MQ_CALL : MACH64_SEND_KOBJECT_CALL);
}

/* ---- notifications a server forwards (notify.defs): one-way messages to a
 * send-once right ---- */

static kern_return_t notify_send(mach_port_t notify, int id, const void *body, unsigned n, mach_port_t rights) {
  struct { mach_msg_header_t h; unsigned char b[32]; } __attribute__((aligned(8))) m;
  sable_bzero(&m, sizeof(m));
  unsigned off = 0;
  if (rights) {
    uint32_t c = 1, w[3] = {rights, 0, (uint32_t)MACH_MSG_TYPE_MOVE_RECEIVE << 16};
    sable_copy(m.b, &c, 4);
    sable_copy(m.b + 4, w, 12);
    off = 16;
  }
  if (n) {
    sable_copy(m.b + off, &NDR_record, 8);
    sable_copy(m.b + off + 8, body, n);
    off += 8 + n;
  }
  m.h.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_MOVE_SEND_ONCE, 0) | (rights ? MACH_MSGH_BITS_COMPLEX : 0);
  m.h.msgh_remote_port = notify;
  m.h.msgh_id = id;
  m.h.msgh_size = (mach_msg_size_t)(sizeof(mach_msg_header_t) + off);
  return mach_msg(&m.h, MACH_SEND_MSG, m.h.msgh_size, 0, 0, 0, 0);
}
EXPORT kern_return_t mach_notify_port_deleted(mach_port_t notify, mach_port_name_t name) {
  return notify_send(notify, 65, &name, 4, 0);
}
EXPORT kern_return_t mach_notify_port_destroyed(mach_port_t notify, mach_port_t rights) {
  return notify_send(notify, 69, NULL, 0, rights);
}
EXPORT kern_return_t mach_notify_no_senders(mach_port_t notify, uint32_t mscount) {
  return notify_send(notify, 70, &mscount, 4, 0);
}
EXPORT kern_return_t mach_notify_send_once(mach_port_t notify) { return notify_send(notify, 71, NULL, 0, 0); }
EXPORT kern_return_t mach_notify_dead_name(mach_port_t notify, mach_port_name_t name) {
  return notify_send(notify, 72, &name, 4, 0);
}

kern_return_t host_get_io_main(mach_port_t host, mach_port_t *port);
EXPORT kern_return_t host_get_io_master(mach_port_t host, mach_port_t *port) { return host_get_io_main(host, port); }

/* The kernel's interface for the registered ports is three inline ports
 * (_kernelrpc_mach_ports_register3 / lookup3, same message ids). */
kern_return_t __sable_mig_rpc(mach_msg_header_t *m, mach_msg_size_t max, int reply_id, int mq);
EXPORT kern_return_t mach_ports_register(mach_port_t task, mach_port_t *ports, mach_msg_type_number_t count) {
  if (count > 3) return KERN_INVALID_ARGUMENT;
  union { mach_msg_header_t h; unsigned char b[64 + 76]; } __attribute__((aligned(8))) m;
  sable_bzero(&m, sizeof(m));
  uint32_t c = 3;
  sable_copy(m.b + 24, &c, 4);
  for (unsigned i = 0; i < 3; i++) {
    uint32_t d[3] = {i < count ? ports[i] : 0, 0, (uint32_t)MACH_MSG_TYPE_COPY_SEND << 16};
    sable_copy(m.b + 28 + 12 * i, d, 12);
  }
  m.h.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, MACH_MSG_TYPE_MAKE_SEND_ONCE) | MACH_MSGH_BITS_COMPLEX;
  m.h.msgh_remote_port = task;
  m.h.msgh_id = 3403;
  m.h.msgh_size = 64;
  return __sable_mig_rpc(&m.h, sizeof(m), 3503, 0);
}
EXPORT kern_return_t mach_ports_lookup(mach_port_t task, mach_port_t **ports, mach_msg_type_number_t *count) {
  union { mach_msg_header_t h; unsigned char b[64 + 76]; } __attribute__((aligned(8))) m;
  sable_bzero(&m, sizeof(m));
  m.h.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, MACH_MSG_TYPE_MAKE_SEND_ONCE);
  m.h.msgh_remote_port = task;
  m.h.msgh_id = 3404;
  m.h.msgh_size = 24;
  kern_return_t kr = __sable_mig_rpc(&m.h, sizeof(m), 3504, 0);
  if (kr) return kr;
  mach_vm_address_t a = 0;
  kr = mach_vm_allocate(mach_task_self_, &a, 3 * sizeof(mach_port_t), 1);
  if (kr) return kr;
  mach_port_t *out = (mach_port_t *)(uintptr_t)a;
  for (unsigned i = 0; i < 3; i++) sable_copy(&out[i], m.b + 28 + 12 * i, 4);
  *ports = out;
  *count = 3;
  return KERN_SUCCESS;
}
kern_return_t mach_port_kobject(mach_port_t, mach_port_t, natural_t *, mach_vm_address_t *);
/* the old name: mach_port_kobject with 32-bit results */
EXPORT kern_return_t mach_port_kernel_object(mach_port_t task, mach_port_t name, unsigned *type, unsigned *addr) {
  natural_t t = 0;
  mach_vm_address_t a = 0;
  kern_return_t kr = mach_port_kobject(task, name, &t, &a);
  if (kr == KERN_SUCCESS) {
    *type = t;
    *addr = (unsigned)a;
  }
  return kr;
}
