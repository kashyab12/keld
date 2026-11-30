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
      if (o->size) mach_vm_deallocate(mach_task_self_, o->address, o->size);
      d += sizeof(*o);
    } else if (type == MACH_MSG_OOL_PORTS_DESCRIPTOR) {
      mach_msg_ool_ports_descriptor_t *o = (mach_msg_ool_ports_descriptor_t *)d;
      mach_port_t *ports = (mach_port_t *)(uintptr_t)o->address;
      for (mach_msg_size_t k = 0; k < o->count; k++) release_right(ports[k], o->disposition);
      if (o->count) mach_vm_deallocate(mach_task_self_, o->address, o->count * sizeof(mach_port_t));
      d += sizeof(*o);
    } else if (type == MACH_MSG_GUARDED_PORT_DESCRIPTOR) {
      mach_port_t name = *(mach_port_t *)(d + 8);
      mach_port_destruct(mach_task_self_, name, 0, 0);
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
  mach_msg_return_t mr = mach_msg(in, MACH_RCV_MSG | (options & ~MACH_SEND_MSG), 0,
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

/* mach_msg_priority_t: relative priority, QoS and override QoS bytes */
EXPORT uint32_t mach_msg_priority_encode(int override_qos, int qos, int relpri) {
  if (!qos && !override_qos) return 0;
  return ((uint32_t)(uint8_t)relpri) | ((uint32_t)(qos & 0xff) << 8) |
         ((uint32_t)(override_qos & 0xff) << 16);
}
EXPORT int mach_msg_priority_relpri(uint32_t p) { return (int8_t)(p & 0xff); }
EXPORT int mach_msg_priority_qos(uint32_t p) { return (int)((p >> 8) & 0xff); }
EXPORT int mach_msg_priority_overide_qos(uint32_t p) { return (int)((p >> 16) & 0xff); }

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
EXPORT kern_return_t thread_destruct_special_reply_port(mach_port_t port, int which) {
  (void)which;
  return mach_port_destruct(mach_task_self_, port, 0, 0);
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
static void req_port(struct mig_req *r, mach_port_t name, unsigned disposition) {
  if (r->ndesc == 0) r->off = 4; /* msgh_body */
  mach_msg_port_descriptor_t *d = (mach_msg_port_descriptor_t *)(r->m.b + r->off);
  d->name = name;
  d->pad1 = 0;
  d->pad2 = 0;
  d->disposition = disposition;
  d->type = MACH_MSG_PORT_DESCRIPTOR;
  r->off += sizeof(*d);
  r->ndesc++;
}
static void req_ndr(struct mig_req *r) {
  sable_copy(r->m.b + r->off, &NDR_record, 8);
  r->off += 8;
  r->ndr = true;
}
static void req_u32(struct mig_req *r, uint32_t v) {
  if (!r->ndr) req_ndr(r);
  sable_copy(r->m.b + r->off, &v, 4);
  r->off += 4;
}
static void req_u64(struct mig_req *r, uint64_t v) {
  if (!r->ndr) req_ndr(r);
  sable_copy(r->m.b + r->off, &v, 8);
  r->off += 8;
}
static void req_bytes(struct mig_req *r, const void *p, unsigned n) {
  if (!r->ndr) req_ndr(r);
  sable_copy(r->m.b + r->off, p, n);
  r->off += (n + 3) & ~3u;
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
static uint64_t rd64(const unsigned char *p) { uint64_t v; sable_copy(&v, p, 8); return v; }

/* a routine that returns one port */
static kern_return_t call_port(struct mig_req *r, mach_port_t dest, int id, mach_port_t *out) {
  const unsigned char *descs = NULL;
  unsigned n = 0;
  kern_return_t kr = mig_call(r, dest, id, NULL, &descs, &n);
  if (kr) return kr;
  if (n < 1) return MIG_TYPE_ERROR;
  *out = rd32(descs);
  return KERN_SUCCESS;
}

/* a routine with only a return code */
static kern_return_t call_simple(struct mig_req *r, mach_port_t dest, int id) {
  return mig_call(r, dest, id, NULL, NULL, NULL);
}

/* flavor + count in, count + integer array out (host_info, task_info, ...) */
static kern_return_t call_info(mach_port_t dest, int id, int flavor, int *info,
                               mach_msg_type_number_t *count, int extra, bool has_extra) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, (uint32_t)flavor);
  mach_msg_type_number_t max = *count;
  if (max > 256) max = 256;
  req_u32(&r, max);
  if (has_extra) req_u32(&r, (uint32_t)extra);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, dest, id, &b, NULL, NULL);
  if (kr) return kr;
  mach_msg_type_number_t n = rd32(b);
  if (n > max) n = max;
  sable_copy(info, b + 4, n * 4);
  *count = n;
  return KERN_SUCCESS;
}

/* host */
EXPORT kern_return_t host_info(mach_port_t host, int flavor, host_info_t info, mach_msg_type_number_t *count) {
  return call_info(host, 200, flavor, info, count, 0, false);
}
EXPORT kern_return_t host_statistics(mach_port_t host, int flavor, host_info_t info, mach_msg_type_number_t *count) {
  return call_info(host, 216, flavor, info, count, 0, false);
}
EXPORT kern_return_t host_statistics64(mach_port_t host, int flavor, host_info_t info, mach_msg_type_number_t *count) {
  return call_info(host, 219, flavor, info, count, 0, false);
}
EXPORT kern_return_t host_page_size(mach_port_t host, vm_size_t *size) {
  struct mig_req r;
  req_init(&r);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, host, 202, &b, NULL, NULL);
  if (!kr) *size = rd64(b);
  return kr;
}
EXPORT kern_return_t host_get_clock_service(mach_port_t host, int clock_id, mach_port_t *clock) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, (uint32_t)clock_id);
  return call_port(&r, host, 206, clock);
}
EXPORT kern_return_t host_get_special_port(mach_port_t host, int node, int which, mach_port_t *port) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, (uint32_t)node);
  req_u32(&r, (uint32_t)which);
  return call_port(&r, host, 412, port);
}
EXPORT kern_return_t host_get_io_master(mach_port_t host, mach_port_t *port) {
  struct mig_req r;
  req_init(&r);
  return call_port(&r, host, 205, port);
}
EXPORT kern_return_t host_get_io_main(mach_port_t host, mach_port_t *port) { return host_get_io_master(host, port); }
EXPORT kern_return_t host_kernel_version(mach_port_t host, char *version) {
  struct mig_req r;
  req_init(&r);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, host, 201, &b, NULL, NULL);
  if (kr) return kr;
  uint32_t len = rd32(b + 4);
  if (len > 512) len = 512;
  sable_copy(version, b + 8, len);
  if (len == 0 || version[len - 1]) version[len < 512 ? len : 511] = 0;
  return KERN_SUCCESS;
}
EXPORT kern_return_t host_check_multiuser_mode(mach_port_t host, uint32_t *mode) {
  struct mig_req r;
  req_init(&r);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, host, 230, &b, NULL, NULL);
  if (!kr) *mode = rd32(b);
  return kr;
}
EXPORT kern_return_t host_set_atm_diagnostic_flag(mach_port_t host, uint32_t flag) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, flag);
  return call_simple(&r, host, 225);
}
EXPORT kern_return_t host_request_notification(mach_port_t host, int type, mach_port_t port) {
  struct mig_req r;
  req_init(&r);
  req_port(&r, port, MACH_MSG_TYPE_MAKE_SEND_ONCE);
  req_u32(&r, (uint32_t)type);
  return call_simple(&r, host, 217);
}

/* clock */
EXPORT kern_return_t clock_get_time(mach_port_t clock, mach_timespec_t *t) {
  struct mig_req r;
  req_init(&r);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, clock, 1000, &b, NULL, NULL);
  if (!kr) {
    t->tv_sec = rd32(b);
    t->tv_nsec = (int)rd32(b + 4);
  }
  return kr;
}

/* ports */
EXPORT kern_return_t mach_port_destroy(mach_port_t task, mach_port_t name) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, name);
  return call_simple(&r, task, 3205);
}
EXPORT kern_return_t mach_port_get_refs(mach_port_t task, mach_port_t name, mach_port_right_t right, uint32_t *refs) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, name);
  req_u32(&r, right);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, task, 3207, &b, NULL, NULL);
  if (!kr) *refs = rd32(b);
  return kr;
}
EXPORT kern_return_t mach_port_set_mscount(mach_port_t task, mach_port_t name, uint32_t mscount) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, name);
  req_u32(&r, mscount);
  return call_simple(&r, task, 3210);
}
EXPORT kern_return_t mach_port_extract_right(mach_port_t task, mach_port_t name, mach_msg_type_name_t msgt_name,
                                             mach_port_t *poly, mach_msg_type_name_t *poly_type) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, name);
  req_u32(&r, msgt_name);
  const unsigned char *descs = NULL;
  unsigned n = 0;
  kern_return_t kr = mig_call(&r, task, 3215, NULL, &descs, &n);
  if (kr) return kr;
  if (n < 1) return MIG_TYPE_ERROR;
  *poly = rd32(descs);
  *poly_type = descs[10];
  return KERN_SUCCESS;
}
EXPORT kern_return_t mach_port_set_attributes(mach_port_t task, mach_port_t name, int flavor, int *info,
                                              mach_msg_type_number_t count) {
  struct mig_req r;
  req_init(&r);
  if (count > 32) return MIG_ARRAY_TOO_LARGE;
  req_u32(&r, name);
  req_u32(&r, (uint32_t)flavor);
  req_u32(&r, count);
  req_bytes(&r, info, count * 4);
  return call_simple(&r, task, 3218);
}
EXPORT kern_return_t mach_port_get_context(mach_port_t task, mach_port_t name, mach_vm_address_t *ctx) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, name);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, task, 3228, &b, NULL, NULL);
  if (!kr) *ctx = rd64(b);
  return kr;
}
EXPORT kern_return_t mach_port_set_context(mach_port_t task, mach_port_t name, mach_vm_address_t ctx) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, name);
  req_u64(&r, ctx);
  return call_simple(&r, task, 3229);
}
EXPORT kern_return_t mach_port_kobject(mach_port_t task, mach_port_t name, natural_t *type, mach_vm_address_t *addr) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, name);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, task, 3220, &b, NULL, NULL);
  if (!kr) {
    *type = rd32(b);
    *addr = rd64(b + 4);
  }
  return kr;
}
EXPORT kern_return_t mach_port_kernel_object(mach_port_t task, mach_port_t name, unsigned *type, unsigned *addr) {
  natural_t t;
  mach_vm_address_t a;
  kern_return_t kr = mach_port_kobject(task, name, &t, &a);
  if (!kr) {
    *type = t;
    *addr = (unsigned)a;
  }
  return kr;
}

/* Out-of-line arrays in a reply: copy the descriptors' addresses out. */
static kern_return_t ool_out(const unsigned char *descs, unsigned n, unsigned i, uint64_t *addr, uint32_t *count) {
  if (i >= n) return MIG_TYPE_ERROR;
  const unsigned char *d = descs;
  for (unsigned k = 0; k < i; k++) d += (d[11] == MACH_MSG_PORT_DESCRIPTOR) ? 12 : 16;
  if (d[11] == MACH_MSG_PORT_DESCRIPTOR) return MIG_TYPE_ERROR;
  *addr = rd64(d);
  *count = rd32(d + 12);
  return KERN_SUCCESS;
}

EXPORT kern_return_t mach_port_names(mach_port_t task, mach_port_t **names, mach_msg_type_number_t *names_count,
                                     mach_port_t **types, mach_msg_type_number_t *types_count) {
  struct mig_req r;
  req_init(&r);
  const unsigned char *descs = NULL, *b;
  unsigned n = 0;
  kern_return_t kr = mig_call(&r, task, 3200, &b, &descs, &n);
  if (kr) return kr;
  uint64_t a;
  uint32_t c;
  if ((kr = ool_out(descs, n, 0, &a, &c))) return kr;
  *names = (mach_port_t *)(uintptr_t)a;
  *names_count = c / 4;
  if ((kr = ool_out(descs, n, 1, &a, &c))) return kr;
  *types = (mach_port_t *)(uintptr_t)a;
  *types_count = c / 4;
  return KERN_SUCCESS;
}

EXPORT kern_return_t mach_ports_register(mach_port_t task, mach_port_t *ports, mach_msg_type_number_t count) {
  (void)task; (void)ports; (void)count;
  __sable_unimplemented("mach_ports_register");
  return KERN_NOT_SUPPORTED;
}
EXPORT kern_return_t mach_ports_lookup(mach_port_t task, mach_port_t **ports, mach_msg_type_number_t *count) {
  (void)task; (void)ports; (void)count;
  __sable_unimplemented("mach_ports_lookup");
  return KERN_NOT_SUPPORTED;
}

/* task */
EXPORT kern_return_t task_get_special_port(mach_port_t task, int which, mach_port_t *port) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, (uint32_t)which);
  return call_port(&r, task, 3409, port);
}
EXPORT kern_return_t task_set_special_port(mach_port_t task, int which, mach_port_t port) {
  struct mig_req r;
  req_init(&r);
  req_port(&r, port, MACH_MSG_TYPE_COPY_SEND);
  req_u32(&r, (uint32_t)which);
  return call_simple(&r, task, 3410);
}
EXPORT kern_return_t task_info(mach_port_t task, int flavor, task_info_t info, mach_msg_type_number_t *count) {
  return call_info(task, 3405, flavor, info, count, 0, false);
}
EXPORT kern_return_t task_set_info(mach_port_t task, int flavor, task_info_t info, mach_msg_type_number_t count) {
  struct mig_req r;
  req_init(&r);
  if (count > 64) return MIG_ARRAY_TOO_LARGE;
  req_u32(&r, (uint32_t)flavor);
  req_u32(&r, count);
  req_bytes(&r, info, count * 4);
  return call_simple(&r, task, 3406);
}
EXPORT kern_return_t task_suspend(mach_port_t task) {
  struct mig_req r;
  req_init(&r);
  return call_simple(&r, task, 3407);
}
EXPORT kern_return_t task_resume(mach_port_t task) {
  struct mig_req r;
  req_init(&r);
  return call_simple(&r, task, 3408);
}
EXPORT kern_return_t task_threads(mach_port_t task, mach_port_t **threads, mach_msg_type_number_t *count) {
  struct mig_req r;
  req_init(&r);
  const unsigned char *descs = NULL, *b;
  unsigned n = 0;
  kern_return_t kr = mig_call(&r, task, 3402, &b, &descs, &n);
  if (kr) return kr;
  uint64_t a;
  uint32_t c;
  if ((kr = ool_out(descs, n, 0, &a, &c))) return kr;
  *threads = (mach_port_t *)(uintptr_t)a;
  *count = c;
  return KERN_SUCCESS;
}
/* exception ports: masks[], ports[] (descriptors), behaviors[], flavors[] */
static kern_return_t get_exception_ports(mach_port_t target, int id, uint32_t mask, uint32_t *masks,
                                         mach_msg_type_number_t *count, mach_port_t *ports,
                                         uint32_t *behaviors, uint32_t *flavors) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, mask);
  const unsigned char *descs = NULL, *b;
  unsigned n = 0;
  kern_return_t kr = mig_call(&r, target, id, &b, &descs, &n);
  if (kr) return kr;
  uint32_t c = rd32(b);
  if (c > *count) c = *count;
  if (c > n) c = n;
  for (uint32_t i = 0; i < c; i++) {
    masks[i] = rd32(b + 4 + i * 4);
    ports[i] = rd32(descs + i * 12);
  }
  for (uint32_t i = 0; i < c; i++) {
    if (behaviors) behaviors[i] = 0;
    if (flavors) flavors[i] = 0;
  }
  *count = c;
  return KERN_SUCCESS;
}
EXPORT kern_return_t task_get_exception_ports(mach_port_t task, uint32_t mask, uint32_t *masks,
                                              mach_msg_type_number_t *count, mach_port_t *ports,
                                              uint32_t *behaviors, uint32_t *flavors) {
  return get_exception_ports(task, 3414, mask, masks, count, ports, behaviors, flavors);
}
EXPORT kern_return_t thread_get_exception_ports(mach_port_t thread, uint32_t mask, uint32_t *masks,
                                                mach_msg_type_number_t *count, mach_port_t *ports,
                                                uint32_t *behaviors, uint32_t *flavors) {
  return get_exception_ports(thread, 3614, mask, masks, count, ports, behaviors, flavors);
}
EXPORT kern_return_t host_get_exception_ports(mach_port_t host, uint32_t mask, uint32_t *masks,
                                              mach_msg_type_number_t *count, mach_port_t *ports,
                                              uint32_t *behaviors, uint32_t *flavors) {
  return get_exception_ports(host, 415, mask, masks, count, ports, behaviors, flavors);
}
static kern_return_t set_exception_ports(mach_port_t target, int id, uint32_t mask, mach_port_t port,
                                         int behavior, int flavor) {
  struct mig_req r;
  req_init(&r);
  req_port(&r, port, MACH_MSG_TYPE_COPY_SEND);
  req_u32(&r, mask);
  req_u32(&r, (uint32_t)behavior);
  req_u32(&r, (uint32_t)flavor);
  return call_simple(&r, target, id);
}
EXPORT kern_return_t task_set_exception_ports(mach_port_t task, uint32_t mask, mach_port_t port, int behavior, int flavor) {
  return set_exception_ports(task, 3413, mask, port, behavior, flavor);
}
EXPORT kern_return_t thread_set_exception_ports(mach_port_t thread, uint32_t mask, mach_port_t port, int behavior, int flavor) {
  return set_exception_ports(thread, 3613, mask, port, behavior, flavor);
}
EXPORT kern_return_t host_set_exception_ports(mach_port_t host, uint32_t mask, mach_port_t port, int behavior, int flavor) {
  return set_exception_ports(host, 414, mask, port, behavior, flavor);
}
EXPORT boolean_t mach_task_is_self(mach_port_t task) {
  if (task == mach_task_self_) return 1;
  struct mig_req r;
  req_init(&r);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, task, 3455, &b, NULL, NULL);
  return kr == KERN_SUCCESS && rd32(b) != 0;
}
EXPORT kern_return_t task_generate_corpse(mach_port_t task, mach_port_t *corpse) {
  struct mig_req r;
  req_init(&r);
  return call_port(&r, task, 3442, corpse);
}
EXPORT kern_return_t task_create_identity_token(mach_port_t task, mach_port_t *token) {
  struct mig_req r;
  req_init(&r);
  return call_port(&r, task, 3457, token);
}
EXPORT kern_return_t task_identity_token_get_task_port(mach_port_t token, int flavor, mach_port_t *task) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, (uint32_t)flavor);
  return call_port(&r, token, 3458, task);
}
EXPORT kern_return_t task_dyld_process_info_notify_register(mach_port_t task, mach_port_t notify) {
  struct mig_req r;
  req_init(&r);
  req_port(&r, notify, MACH_MSG_TYPE_MAKE_SEND);
  return call_simple(&r, task, 3456);
}
EXPORT kern_return_t task_dyld_process_info_notify_deregister(mach_port_t task, mach_port_t notify) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, notify);
  return call_simple(&r, task, 3459);
}
EXPORT kern_return_t task_map_corpse_info_64(mach_port_t task, mach_port_t corpse, mach_vm_address_t *addr,
                                             mach_vm_size_t *size) {
  struct mig_req r;
  req_init(&r);
  req_port(&r, corpse, MACH_MSG_TYPE_COPY_SEND);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, task, 3450, &b, NULL, NULL);
  if (!kr) {
    *addr = rd64(b);
    *size = rd64(b + 8);
  }
  return kr;
}
EXPORT kern_return_t task_suspend2(mach_port_t task, mach_port_t *token) {
  struct mig_req r;
  req_init(&r);
  return call_port(&r, task, 3444, token);
}
EXPORT kern_return_t task_resume2(mach_port_t token) {
  struct mig_req r;
  req_init(&r);
  return call_simple(&r, token, 3445);
}

/* threads */
EXPORT kern_return_t thread_info(mach_port_t thread, int flavor, thread_info_t info, mach_msg_type_number_t *count) {
  return call_info(thread, 3612, flavor, info, count, 0, false);
}
EXPORT kern_return_t thread_get_state(mach_port_t thread, int flavor, int *state, mach_msg_type_number_t *count) {
  return call_info(thread, 3603, flavor, state, count, 0, false);
}
EXPORT kern_return_t thread_set_state(mach_port_t thread, int flavor, int *state, mach_msg_type_number_t count) {
  struct mig_req r;
  req_init(&r);
  if (count > 256) return MIG_ARRAY_TOO_LARGE;
  req_u32(&r, (uint32_t)flavor);
  req_u32(&r, count);
  req_bytes(&r, state, count * 4);
  return call_simple(&r, thread, 3604);
}
EXPORT kern_return_t thread_suspend(mach_port_t thread) {
  struct mig_req r;
  req_init(&r);
  return call_simple(&r, thread, 3605);
}
EXPORT kern_return_t thread_resume(mach_port_t thread) {
  struct mig_req r;
  req_init(&r);
  return call_simple(&r, thread, 3606);
}
EXPORT kern_return_t thread_policy_set(mach_port_t thread, int flavor, int *info, mach_msg_type_number_t count) {
  struct mig_req r;
  req_init(&r);
  if (count > 16) return MIG_ARRAY_TOO_LARGE;
  req_u32(&r, (uint32_t)flavor);
  req_u32(&r, count);
  req_bytes(&r, info, count * 4);
  return call_simple(&r, thread, 3617);
}
EXPORT kern_return_t thread_policy_get(mach_port_t thread, int flavor, int *info, mach_msg_type_number_t *count,
                                       boolean_t *get_default) {
  struct mig_req r;
  req_init(&r);
  mach_msg_type_number_t max = *count > 16 ? 16 : *count;
  req_u32(&r, (uint32_t)flavor);
  req_u32(&r, max);
  req_u32(&r, (uint32_t)*get_default);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, thread, 3618, &b, NULL, NULL);
  if (kr) return kr;
  mach_msg_type_number_t n = rd32(b);
  if (n > max) n = max;
  sable_copy(info, b + 4, n * 4);
  *count = n;
  *get_default = (boolean_t)rd32(b + 4 + n * 4);
  return KERN_SUCCESS;
}

/* semaphores */
EXPORT kern_return_t semaphore_create(mach_port_t task, mach_port_t *sem, int policy, int value) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, (uint32_t)policy);
  req_u32(&r, (uint32_t)value);
  return call_port(&r, task, 3418, sem);
}
EXPORT kern_return_t semaphore_destroy(mach_port_t task, mach_port_t sem) {
  struct mig_req r;
  req_init(&r);
  req_port(&r, sem, MACH_MSG_TYPE_MOVE_SEND);
  return call_simple(&r, task, 3419);
}
EXPORT kern_return_t semaphore_timedwait(mach_port_t sem, mach_timespec_t t) {
  return trap(TRAP_semaphore_timedwait, sem, t.tv_sec, t.tv_nsec);
}
EXPORT kern_return_t semaphore_timedwait_signal(mach_port_t wait, mach_port_t signal, mach_timespec_t t) {
  return trap(TRAP_semaphore_timedwait_signal, wait, signal, t.tv_sec, t.tv_nsec);
}

/* virtual memory */
EXPORT kern_return_t mach_vm_map(mach_port_t task, mach_vm_address_t *addr, mach_vm_size_t size,
                                 mach_vm_offset_t mask, int flags, mach_port_t object, uint64_t offset,
                                 boolean_t copy, vm_prot_t cur, vm_prot_t max, vm_inherit_t inherit) {
  if (object == MACH_PORT_NULL && max == 7 /* VM_PROT_ALL */ && inherit == 1 /* VM_INHERIT_COPY */) {
    kern_return_t kr = trap(TRAP_vm_map, task, addr, size, mask, flags, cur);
    if (kr != MACH_SEND_INVALID_DEST) return kr;
  }
  struct mig_req r;
  req_init(&r);
  req_port(&r, object, MACH_MSG_TYPE_COPY_SEND);
  req_u64(&r, *addr);
  req_u64(&r, size);
  req_u64(&r, mask);
  req_u32(&r, (uint32_t)flags);
  req_u64(&r, offset);
  req_u32(&r, (uint32_t)copy);
  req_u32(&r, (uint32_t)cur);
  req_u32(&r, (uint32_t)max);
  req_u32(&r, inherit);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, task, 4811, &b, NULL, NULL);
  if (!kr) *addr = rd64(b);
  return kr;
}
EXPORT kern_return_t vm_map(mach_port_t task, vm_address_t *addr, vm_size_t size, vm_address_t mask, int flags,
                            mach_port_t object, vm_offset_t offset, boolean_t copy, vm_prot_t cur, vm_prot_t max,
                            vm_inherit_t inherit) {
  mach_vm_address_t a = *addr;
  kern_return_t kr = mach_vm_map(task, &a, size, mask, flags, object, offset, copy, cur, max, inherit);
  *addr = a;
  return kr;
}
EXPORT kern_return_t mach_vm_copy(mach_port_t task, mach_vm_address_t src, mach_vm_size_t size, mach_vm_address_t dst) {
  struct mig_req r;
  req_init(&r);
  req_u64(&r, src);
  req_u64(&r, size);
  req_u64(&r, dst);
  return call_simple(&r, task, 4807);
}
EXPORT kern_return_t vm_copy(mach_port_t task, vm_address_t src, vm_size_t size, vm_address_t dst) {
  return mach_vm_copy(task, src, size, dst);
}
EXPORT kern_return_t mach_vm_read(mach_port_t task, mach_vm_address_t addr, mach_vm_size_t size, vm_offset_t *data,
                                  mach_msg_type_number_t *count) {
  struct mig_req r;
  req_init(&r);
  req_u64(&r, addr);
  req_u64(&r, size);
  const unsigned char *descs = NULL, *b;
  unsigned n = 0;
  kern_return_t kr = mig_call(&r, task, 4804, &b, &descs, &n);
  if (kr) return kr;
  uint64_t a;
  uint32_t c;
  if ((kr = ool_out(descs, n, 0, &a, &c))) return kr;
  *data = a;
  *count = c;
  return KERN_SUCCESS;
}
EXPORT kern_return_t vm_read(mach_port_t task, vm_address_t addr, vm_size_t size, vm_offset_t *data,
                             mach_msg_type_number_t *count) {
  return mach_vm_read(task, addr, size, data, count);
}
EXPORT kern_return_t mach_vm_read_overwrite(mach_port_t task, mach_vm_address_t addr, mach_vm_size_t size,
                                            mach_vm_address_t data, mach_vm_size_t *outsize) {
  struct mig_req r;
  req_init(&r);
  req_u64(&r, addr);
  req_u64(&r, size);
  req_u64(&r, data);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, task, 4808, &b, NULL, NULL);
  if (!kr) *outsize = rd64(b);
  return kr;
}
EXPORT kern_return_t vm_read_overwrite(mach_port_t task, vm_address_t addr, vm_size_t size, vm_address_t data,
                                       vm_size_t *outsize) {
  mach_vm_size_t o = 0;
  kern_return_t kr = mach_vm_read_overwrite(task, addr, size, data, &o);
  *outsize = o;
  return kr;
}
/* mach_vm_region(task, *address, *size, flavor, info, *count, *object_name) */
EXPORT kern_return_t mach_vm_region(mach_port_t task, mach_vm_address_t *addr, mach_vm_size_t *size, int flavor,
                                    int *info, mach_msg_type_number_t *count, mach_port_t *object_name) {
  struct mig_req r;
  req_init(&r);
  mach_msg_type_number_t max = *count > 32 ? 32 : *count;
  req_u64(&r, *addr);
  req_u32(&r, (uint32_t)flavor);
  req_u32(&r, max);
  const unsigned char *descs = NULL, *b;
  unsigned n = 0;
  kern_return_t kr = mig_call(&r, task, 4816, &b, &descs, &n);
  if (kr) return kr;
  if (n >= 1 && object_name) *object_name = rd32(descs);
  *addr = rd64(b);
  *size = rd64(b + 8);
  mach_msg_type_number_t c = rd32(b + 16);
  if (c > max) c = max;
  sable_copy(info, b + 20, c * 4);
  *count = c;
  return KERN_SUCCESS;
}
EXPORT kern_return_t vm_region_64(mach_port_t task, vm_address_t *addr, vm_size_t *size, int flavor, int *info,
                                  mach_msg_type_number_t *count, mach_port_t *object_name) {
  mach_vm_address_t a = *addr;
  mach_vm_size_t s = 0;
  kern_return_t kr = mach_vm_region(task, &a, &s, flavor, info, count, object_name);
  *addr = a;
  *size = s;
  return kr;
}
/* mach_vm_region_recurse(task, *address, *size, *depth, info, *count) */
EXPORT kern_return_t mach_vm_region_recurse(mach_port_t task, mach_vm_address_t *addr, mach_vm_size_t *size,
                                            natural_t *depth, int *info, mach_msg_type_number_t *count) {
  struct mig_req r;
  req_init(&r);
  mach_msg_type_number_t max = *count > 32 ? 32 : *count;
  req_u64(&r, *addr);
  req_u32(&r, *depth);
  req_u32(&r, max);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, task, 4815, &b, NULL, NULL);
  if (kr) return kr;
  *addr = rd64(b);
  *size = rd64(b + 8);
  *depth = rd32(b + 16);
  mach_msg_type_number_t c = rd32(b + 20);
  if (c > max) c = max;
  sable_copy(info, b + 24, c * 4);
  *count = c;
  return KERN_SUCCESS;
}
EXPORT kern_return_t vm_region_recurse_64(mach_port_t task, vm_address_t *addr, vm_size_t *size, natural_t *depth,
                                          int *info, mach_msg_type_number_t *count) {
  mach_vm_address_t a = *addr;
  mach_vm_size_t s = 0;
  kern_return_t kr = mach_vm_region_recurse(task, &a, &s, depth, info, count);
  *addr = a;
  *size = s;
  return kr;
}
static kern_return_t remap(int id, mach_port_t target, mach_vm_address_t *addr, mach_vm_size_t size,
                           mach_vm_offset_t mask, int flags, mach_port_t src_task, mach_vm_address_t src,
                           boolean_t copy, vm_prot_t *cur, vm_prot_t *max, vm_inherit_t inherit) {
  struct mig_req r;
  req_init(&r);
  req_port(&r, src_task, MACH_MSG_TYPE_COPY_SEND);
  req_u64(&r, *addr);
  req_u64(&r, size);
  req_u64(&r, mask);
  req_u32(&r, (uint32_t)flags);
  req_u64(&r, src);
  req_u32(&r, (uint32_t)copy);
  if (id == 4821) {
    req_u32(&r, (uint32_t)*cur);
    req_u32(&r, (uint32_t)*max);
  }
  req_u32(&r, inherit);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, target, id, &b, NULL, NULL);
  if (kr) return kr;
  *addr = rd64(b);
  *cur = (vm_prot_t)rd32(b + 8);
  *max = (vm_prot_t)rd32(b + 12);
  return KERN_SUCCESS;
}
EXPORT kern_return_t mach_vm_remap(mach_port_t target, mach_vm_address_t *addr, mach_vm_size_t size,
                                   mach_vm_offset_t mask, int flags, mach_port_t src_task, mach_vm_address_t src,
                                   boolean_t copy, vm_prot_t *cur, vm_prot_t *max, vm_inherit_t inherit) {
  return remap(4813, target, addr, size, mask, flags, src_task, src, copy, cur, max, inherit);
}
EXPORT kern_return_t mach_vm_remap_new(mach_port_t target, mach_vm_address_t *addr, mach_vm_size_t size,
                                       mach_vm_offset_t mask, int flags, mach_port_t src_task, mach_vm_address_t src,
                                       boolean_t copy, vm_prot_t *cur, vm_prot_t *max, vm_inherit_t inherit) {
  return remap(4821, target, addr, size, mask, flags, src_task, src, copy, cur, max, inherit);
}
EXPORT kern_return_t vm_remap(mach_port_t target, vm_address_t *addr, vm_size_t size, vm_address_t mask, int flags,
                              mach_port_t src_task, vm_address_t src, boolean_t copy, vm_prot_t *cur, vm_prot_t *max,
                              vm_inherit_t inherit) {
  mach_vm_address_t a = *addr;
  kern_return_t kr = mach_vm_remap(target, &a, size, mask, flags, src_task, src, copy, cur, max, inherit);
  *addr = a;
  return kr;
}
EXPORT kern_return_t mach_vm_behavior_set(mach_port_t task, mach_vm_address_t addr, mach_vm_size_t size, int behavior) {
  struct mig_req r;
  req_init(&r);
  req_u64(&r, addr);
  req_u64(&r, size);
  req_u32(&r, (uint32_t)behavior);
  return call_simple(&r, task, 4812);
}
EXPORT kern_return_t vm_behavior_set(mach_port_t task, vm_address_t addr, vm_size_t size, int behavior) {
  return mach_vm_behavior_set(task, addr, size, behavior);
}
EXPORT kern_return_t mach_vm_page_query(mach_port_t task, mach_vm_offset_t offset, int *disposition, int *ref_count) {
  struct mig_req r;
  req_init(&r);
  req_u64(&r, offset);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, task, 4818, &b, NULL, NULL);
  if (!kr) {
    *disposition = (int)rd32(b);
    *ref_count = (int)rd32(b + 4);
  }
  return kr;
}
EXPORT kern_return_t vm_map_page_query(mach_port_t task, vm_offset_t offset, int *disposition, int *ref_count) {
  return mach_vm_page_query(task, offset, disposition, ref_count);
}
EXPORT kern_return_t mach_vm_page_range_query(mach_port_t task, mach_vm_offset_t addr, mach_vm_size_t size,
                                              mach_vm_address_t dispositions, mach_vm_size_t *count) {
  struct mig_req r;
  req_init(&r);
  req_u64(&r, addr);
  req_u64(&r, size);
  req_u64(&r, dispositions);
  req_u64(&r, *count);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, task, 4820, &b, NULL, NULL);
  if (!kr) *count = rd64(b);
  return kr;
}
EXPORT kern_return_t mach_make_memory_entry_64(mach_port_t task, mach_vm_size_t *size, mach_vm_offset_t offset,
                                               vm_prot_t permission, mach_port_t *handle, mach_port_t parent) {
  struct mig_req r;
  req_init(&r);
  req_port(&r, parent, MACH_MSG_TYPE_COPY_SEND);
  req_u64(&r, *size);
  req_u64(&r, offset);
  req_u32(&r, (uint32_t)permission);
  const unsigned char *descs = NULL, *b;
  unsigned n = 0;
  kern_return_t kr = mig_call(&r, task, 3825, &b, &descs, &n);
  if (kr) return kr;
  if (n < 1) return MIG_TYPE_ERROR;
  *handle = rd32(descs);
  *size = rd64(b);
  return KERN_SUCCESS;
}
EXPORT kern_return_t mach_memory_entry_ownership(mach_port_t entry, mach_port_t owner, int tag, int flags) {
  struct mig_req r;
  req_init(&r);
  req_port(&r, owner, MACH_MSG_TYPE_COPY_SEND);
  req_u32(&r, (uint32_t)tag);
  req_u32(&r, (uint32_t)flags);
  return call_simple(&r, entry, 4902);
}

/* voucher MIG routines */
EXPORT kern_return_t mach_voucher_attr_command(mach_port_t voucher, uint32_t key, uint32_t command, void *in,
                                               mach_msg_type_number_t in_count, void *out,
                                               mach_msg_type_number_t *out_count) {
  struct mig_req r;
  req_init(&r);
  if (in_count > 256) return MIG_ARRAY_TOO_LARGE;
  req_u32(&r, key);
  req_u32(&r, command);
  req_u32(&r, in_count);
  req_bytes(&r, in, in_count);
  req_u32(&r, *out_count);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, voucher, 5403, &b, NULL, NULL);
  if (kr) return kr;
  mach_msg_type_number_t n = rd32(b);
  if (n > *out_count) n = *out_count;
  sable_copy(out, b + 4, n);
  *out_count = n;
  return KERN_SUCCESS;
}
EXPORT kern_return_t mach_voucher_debug_info(mach_port_t task, mach_port_t voucher, void *recipes,
                                             mach_msg_type_number_t *size) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, voucher);
  req_u32(&r, *size);
  const unsigned char *b;
  kern_return_t kr = mig_call(&r, task, 5404, &b, NULL, NULL);
  if (kr) return kr;
  mach_msg_type_number_t n = rd32(b);
  if (n > *size) n = *size;
  sable_copy(recipes, b + 4, n);
  *size = n;
  return KERN_SUCCESS;
}

/* processor info and kernel-internal queries Sable does not serve */
EXPORT kern_return_t host_processor_info(mach_port_t host, int flavor, natural_t *count, int **info,
                                         mach_msg_type_number_t *info_count) {
  struct mig_req r;
  req_init(&r);
  req_u32(&r, (uint32_t)flavor);
  const unsigned char *descs = NULL, *b;
  unsigned n = 0;
  kern_return_t kr = mig_call(&r, host, 204, &b, &descs, &n);
  if (kr) return kr;
  uint64_t a;
  uint32_t c;
  if ((kr = ool_out(descs, n, 0, &a, &c))) return kr;
  *count = rd32(b);
  *info = (int *)(uintptr_t)a;
  *info_count = rd32(b + 4);
  return KERN_SUCCESS;
}
EXPORT kern_return_t mach_memory_info(mach_port_t host, void **names, mach_msg_type_number_t *names_count,
                                      void **info, mach_msg_type_number_t *info_count, void **mem,
                                      mach_msg_type_number_t *mem_count) {
  (void)names; (void)names_count; (void)info; (void)info_count; (void)mem; (void)mem_count;
  struct mig_req r;
  req_init(&r);
  return call_simple(&r, host, 227);
}
EXPORT kern_return_t kext_request(mach_port_t host, uint32_t flags, vm_offset_t request, mach_msg_type_number_t size,
                                  vm_offset_t *response, mach_msg_type_number_t *response_size,
                                  vm_offset_t *log, mach_msg_type_number_t *log_size, kern_return_t *op_result) {
  (void)flags; (void)request; (void)size; (void)response; (void)response_size; (void)log; (void)log_size; (void)op_result;
  struct mig_req r;
  req_init(&r);
  return call_simple(&r, host, 425);
}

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

static const char *const kern_errors[] = {
  "(os/kern) successful", "(os/kern) invalid address", "(os/kern) protection failure",
  "(os/kern) no space available", "(os/kern) invalid argument", "(os/kern) failure",
  "(os/kern) resource shortage", "(os/kern) not receiver", "(os/kern) no access",
  "(os/kern) memory failure", "(os/kern) memory error", "(os/kern) already in set",
  "(os/kern) not in set", "(os/kern) name exists", "(os/kern) aborted",
  "(os/kern) invalid name", "(os/kern) invalid task", "(os/kern) invalid right",
  "(os/kern) invalid value", "(os/kern) urefs overflow", "(os/kern) invalid capability",
  "(os/kern) right exists", "(os/kern) invalid host", "(os/kern) memory present",
  "(os/kern) memory data moved", "(os/kern) memory restart copy", "(os/kern) invalid processor set",
  "(os/kern) policy limit", "(os/kern) invalid policy", "(os/kern) invalid object",
  "(os/kern) already waiting", "(os/kern) default set", "(os/kern) exception protected",
  "(os/kern) invalid ledger", "(os/kern) invalid memory control", "(os/kern) invalid security",
  "(os/kern) not depressed", "(os/kern) object terminated", "(os/kern) lock set destroyed",
  "(os/kern) lock unstable", "(os/kern) lock owned by another", "(os/kern) lock owned by self",
  "(os/kern) semaphore destroyed", "(os/kern) RPC terminated", "(os/kern) terminate orphan",
  "(os/kern) let orphan continue", "(os/kern) service not supported", "(os/kern) remote node down",
  "(os/kern) not waiting", "(os/kern) operation timed out", "(os/kern) code signing error",
  "(os/kern) policy is static", "(os/kern) insufficient input buffer size", "(os/kern) denied",
  "(os/kern) missing kc", "(os/kern) invalid kc", "(os/kern) not found",
};

EXPORT const char *mach_error_string(kern_return_t kr) {
  if (kr >= 0 && (unsigned)kr < sizeof(kern_errors) / sizeof(kern_errors[0])) return kern_errors[kr];
  switch (kr) {
  case MIG_TYPE_ERROR: return "(ipc/mig) type check error";
  case MIG_REPLY_MISMATCH: return "(ipc/mig) wrong reply message ID";
  case MIG_REMOTE_ERROR: return "(ipc/mig) server detected error";
  case MIG_BAD_ID: return "(ipc/mig) bad request message ID";
  case MIG_BAD_ARGUMENTS: return "(ipc/mig) server found wrong arguments";
  case MIG_NO_REPLY: return "(ipc/mig) no reply should be sent";
  case MIG_EXCEPTION: return "(ipc/mig) server raised exception";
  case MIG_ARRAY_TOO_LARGE: return "(ipc/mig) user specified array not large enough";
  case MIG_SERVER_DIED: return "(ipc/mig) server died";
  case MACH_SEND_INVALID_DEST: return "(ipc/send) invalid destination port";
  case MACH_SEND_TIMED_OUT: return "(ipc/send) timed out";
  case MACH_SEND_INTERRUPTED: return "(ipc/send) interrupted";
  case MACH_RCV_INVALID_NAME: return "(ipc/rcv) invalid name";
  case MACH_RCV_TIMED_OUT: return "(ipc/rcv) timed out";
  case MACH_RCV_TOO_LARGE: return "(ipc/rcv) message too large";
  case MACH_RCV_INTERRUPTED: return "(ipc/rcv) interrupted";
  case MACH_RCV_PORT_DIED: return "(ipc/rcv) port died";
  default: return "(unknown) unknown error code";
  }
}
EXPORT const char *mach_error_type(kern_return_t kr) {
  (void)kr;
  return "(unknown/unknown)";
}

int write(int, const void *, size_t);
EXPORT void mach_error(const char *str, kern_return_t kr) {
  const char *e = mach_error_string(kr);
  char hex[16];
  int n = 0;
  unsigned v = (unsigned)kr;
  hex[n++] = '(';
  hex[n++] = '0';
  hex[n++] = 'x';
  for (int s = 28; s >= 0; s -= 4) hex[n++] = "0123456789abcdef"[(v >> s) & 15];
  hex[n++] = ')';
  hex[n++] = '\n';
  write(2, str, sable_strlen(str));
  write(2, " ", 1);
  write(2, e, sable_strlen(e));
  write(2, " ", 1);
  write(2, hex, (size_t)n);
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
