/* libsystem_kernel: Skywalk (user-space networking) channels, nexus
 * controllers, packets and buflets. A Simulator app cannot open a channel
 * (os_channel_create fails with EINVAL there), so packets and buflets never
 * reach a client: their accessors read their argument (a bad one faults, as
 * in Apple's library) and answer neutral values. Nexus controllers and
 * attribute objects are real, over the kernel's nexus calls. */
#include "sable_libsystem.h"

void *mmap(void *, size_t, int, int, int, off_t);
int munmap(void *, size_t);
int __nexus_open(void);
int close(int);
#define TOUCH(p) ((void)*(volatile const char *)(p))
static void *obj_alloc(void) {
  void *p = mmap(NULL, PAGE16K, 3, 0x1002, -1, 0);
  return p == (void *)-1 ? NULL : p;
}

/* ---- nexus controllers and attributes ---- */

struct nexus_controller { int fd; };
EXPORT void *os_nexus_controller_create(void) {
  int fd = __nexus_open();
  if (fd < 0) return NULL;
  struct nexus_controller *c = obj_alloc();
  if (!c) {
    close(fd);
    return NULL;
  }
  c->fd = fd;
  return c;
}
EXPORT void os_nexus_controller_destroy(struct nexus_controller *c) {
  close(c->fd);
  munmap(c, PAGE16K);
}
EXPORT int os_nexus_controller_get_fd(const struct nexus_controller *c) { return c->fd; }
EXPORT void *os_nexus_attr_create(void) { return obj_alloc(); }
EXPORT void *os_nexus_attr_clone(const void *a) {
  void *n = obj_alloc();
  if (n && a) sable_copy(n, a, 256);
  return n;
}
EXPORT void os_nexus_attr_destroy(void *a) {
  if (a) munmap(a, PAGE16K);
}
EXPORT int os_nexus_attr_set(void *a, int type, uint64_t v) { (void)a; (void)type; (void)v; return EINVAL; }
EXPORT int os_nexus_attr_get(const void *a, int type, uint64_t *v) { (void)a; (void)type; (void)v; return EINVAL; }

/* ---- channels ---- */

void *os_channel_create_extended(const void *uuid, uint32_t port, int dir, int ring, void *attr);
EXPORT void *os_channel_create(const uint8_t *uuid, uint32_t port) {
  TOUCH(uuid);
  errno = EINVAL;
  return NULL;
}
EXPORT void os_channel_destroy(void *c) { TOUCH(c); __builtin_trap(); }
EXPORT void *os_channel_attr_clone(const void *a) {
  void *n = obj_alloc();
  if (n && a) sable_copy(n, a, 256);
  return n;
}
EXPORT int os_channel_attr_get_key(const void *a, void *key, uint32_t *len) {
  if (!a) return EINVAL;
  TOUCH(len);
  *len = 0;
  (void)key;
  return 0;
}
EXPORT int os_channel_attr_set_key(void *a, const void *key, uint32_t len) {
  (void)a; (void)key; (void)len;
  return EINVAL;
}
EXPORT uint32_t os_channel_flow_adv_get_ce_count(const void *c, const void *flow, uint32_t *ce) {
  (void)c; (void)flow; (void)ce;
  return 0;
}

/* ---- Internet checksums (one's complement sums of 16-bit words) ---- */

static uint32_t sum16(const uint8_t *p, uint32_t len, uint64_t sum) {
  for (; len > 1; p += 2, len -= 2) sum += (uint32_t)p[0] | (uint32_t)p[1] << 8;
  if (len) sum += p[0];
  while (sum >> 16) sum = (sum & 0xffff) + (sum >> 16);
  return (uint32_t)sum;
}
EXPORT uint16_t os_inet_checksum(const void *data, uint32_t len, uint32_t sum0) {
  return (uint16_t)sum16(data, len, sum0);
}
EXPORT uint32_t os_cpu_in_cksum(const void *data, uint32_t len, uint32_t sum0) { return sum16(data, len, sum0); }
EXPORT uint32_t os_cpu_copy_in_cksum(const void *src, void *dst, uint32_t len, uint32_t sum0) {
  sable_copy(dst, src, len);
  return sum16(src, len, sum0);
}
EXPORT uint16_t os_copy_and_inet_checksum(const void *src, void *dst, uint32_t len, uint32_t sum0) {
  sable_copy(dst, src, len);
  return (uint16_t)~sum16(src, len, sum0);
}
EXPORT uint32_t os_cpu_in_cksum_mbuf(const void *m, int len, int off, uint32_t sum0) {
  (void)m; (void)len; (void)off;
  return sum0;
}
EXPORT uint16_t os_packet_get_vlan_id(uint16_t tag) { return tag & 0xfff; }
EXPORT uint8_t os_packet_get_vlan_priority(uint16_t tag) { return (uint8_t)(tag >> 13); }

/* ---- packets, buflets and the rest: unreachable without a channel ---- */

EXPORT long __os_nexus_flow_add(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  errno = 19; return -1;
}
EXPORT long __os_nexus_flow_del(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  errno = 19; return -1;
}
EXPORT long __os_nexus_get_llink_info(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long __os_nexus_ifattach(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  errno = 19; return -1;
}
EXPORT long __os_nexus_ifdetach(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  errno = 19; return -1;
}
EXPORT long os_buflet_get_data_address(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_buflet_get_data_length(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_buflet_get_data_limit(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_buflet_get_data_offset(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_buflet_get_object_address(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_buflet_get_object_limit(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_buflet_set_data_length(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_buflet_set_data_offset(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_channel_available_slot_count(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_buflet_alloc(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_buflet_free(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_configure_interface_advisory(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  errno = 19; return -1;
}
EXPORT long os_channel_event_free(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_event_get_event_data(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 6;
}
EXPORT long os_channel_event_get_next_event(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return EINVAL;
}
EXPORT long os_channel_flow_admissible(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_get_advisory_region(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_channel_get_interface_advisory(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 2;
}
EXPORT long os_channel_get_next_event_handle(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_get_stats_region(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_channel_is_defunct(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_large_packet_alloc(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_packet_alloc(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_packet_free(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_packet_pool_purge(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_pending(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_read_nexus_extension_info(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_ring_notify_time(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_ring_sync_time(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_slot_attach_packet(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_slot_detach_packet(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_slot_get_packet(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_channel_write_attr(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  __builtin_trap();
}
EXPORT long os_nexus_controller_add_traffic_rule(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return ENOTSUP;
}
EXPORT long os_nexus_controller_alloc_provider_instance(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  errno = 22; return -1;
}
EXPORT long os_nexus_controller_bind_provider_instance(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  errno = 19; return -1;
}
EXPORT long os_nexus_controller_deregister_provider(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  errno = 22; return -1;
}
EXPORT long os_nexus_controller_free_provider_instance(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  errno = 22; return -1;
}
EXPORT long os_nexus_controller_iterate_traffic_rules(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  errno = 19; return 19;
}
EXPORT long os_nexus_controller_read_provider_attr(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  errno = 19; return -1;
}
EXPORT long os_nexus_controller_register_provider(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return EINVAL;
}
EXPORT long os_nexus_controller_remove_traffic_rule(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  errno = 19; return 19;
}
EXPORT long os_nexus_controller_unbind_provider_instance(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  errno = 19; return -1;
}
EXPORT long os_nexus_flow_set_wake_from_sleep(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  errno = 22; return -1;
}
EXPORT long os_packet_add_buflet(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return EINVAL;
}
EXPORT long os_packet_add_inet_csum_flags(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_clear_flow_uuid(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_decrement_use_count(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_finalize(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_aggregation_type(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_buflet_count(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 1;
}
EXPORT long os_packet_get_compression_generation_count(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 2;
}
EXPORT long os_packet_get_data_length(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_expire_time(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 2;
}
EXPORT long os_packet_get_expiry_action(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 2;
}
EXPORT long os_packet_get_flow_uuid(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_group_end(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_group_start(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_headroom(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_inet_checksum(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_keep_alive(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_link_broadcast(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_link_ethfcs(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_link_header_length(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_link_multicast(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_next_buflet(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_packetid(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 2;
}
EXPORT long os_packet_get_segment_count(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_service_class(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_token(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 2;
}
EXPORT long os_packet_get_trace_id(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_traffic_class(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_transport_retransmit(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_transport_traffic_background(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_transport_traffic_realtime(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_truncated(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_get_vlan_tag(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 2;
}
EXPORT long os_packet_get_wake_flag(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_increment_use_count(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_app_metadata(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return EINVAL;
}
EXPORT long os_packet_set_compression_generation_count(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_expire_time(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_expiry_action(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_flow_uuid(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_group_end(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_group_start(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_headroom(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_inet_checksum(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_keep_alive(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_l4s_flag(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_link_broadcast(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_link_ethfcs(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_link_header_length(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_link_multicast(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_packetid(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_protocol_segment_size(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_service_class(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return EINVAL;
}
EXPORT long os_packet_set_token(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return EINVAL;
}
EXPORT long os_packet_set_trace_id(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_traffic_class(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_transport_last_packet(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_transport_retransmit(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_transport_traffic_background(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_transport_traffic_realtime(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_tso_flags(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_tx_timestamp(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_set_vlan_tag(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
EXPORT long os_packet_trace_event(void *a, long b, long c, long d) {
  TOUCH(a);
  (void)b; (void)c; (void)d;
  return 0;
}
