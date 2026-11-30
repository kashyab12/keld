# libsystem conformance: Sable vs Apple (iOS 27.2 (24B8117))

The lab's EC2 Mac host (mac-m4.metal: Apple M4, macOS 26.7.3 25G342, Xcode 27.2), commit
3d64e5b, `python3 scripts/libsystem-conformance.py` on a fresh iPhone device of the iOS 27.2
runtime (151 s). Raw outputs stay on the host in `~/libsystem-conformance/out`.

| library | Apple exports | Sable exports | generic: exercised | generic: identical | skipped | semantic: covered | semantic: identical | identical overall |
|---|---|---|---|---|---|---|---|---|
| libsystem_kernel | 1495 | 1495 | 1464 | 1297 | 31 | 49 | 49 | 1297 |
| libsystem_platform | 163 | 163 | 162 | 145 | 1 | 68 | 68 | 145 |
| libsystem_pthread | 206 | 206 | 198 | 175 | 8 | 75 | 75 | 175 |

Semantic program: 1899 lines from Apple, 1899 from Sable; 0 sections differ.

## libsystem_kernel: differences

- `____kernelVersionNumber`: -: apple data=40c82c949ba5e354 | sable data=3ff0000000000000
- `___darwin_check_fd_set_overflow`: ones: apple ret=0 errno=16 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `___os_nexus_get_llink_info`: buf: apple signal=5 | sable ret=0 errno=0 bufs=eb05052ea5b62325; ones: apple signal=5 | sable signal=11; self: apple signal=5 | sable signal=11
- `___sandbox_me`: ones: apple ret=ffffffffffffffff errno=14 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=45 bufs=eb05052ea5b62325; self: apple ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=14 bufs=eb05052ea5b62325
- `___sandbox_mm`: buf: apple ret=ffffffffffffffff errno=2 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=103 bufs=eb05052ea5b62325
- `__thread_set_tsd_base`: buf: apple ret=300000000 errno=22 bufs=eb05052ea5b62325 | sable ret=300000000 errno=0 bufs=eb05052ea5b62325
- `_audit_session_self`: ones: apple ret=1f03 errno=0 bufs=eb05052ea5b62325 | sable ret=903 errno=0 bufs=eb05052ea5b62325
- `_clock_sleep`: buf: apple ret=12 errno=0 bufs=387a8c75e47d96f6 | sable ret=12 errno=0 bufs=6eb630752cf25dd5
- `_errno`: -: apple data=000000000000003c | sable data=0000000000000000
- `_exc_server_routine`: ones: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_host_self`: self: apple ret=903 errno=0 bufs=eb05052ea5b62325 | sable ret=1f03 errno=0 bufs=eb05052ea5b62325
- `_host_self_trap`: ones: apple ret=1f03 errno=0 bufs=eb05052ea5b62325 | sable ret=903 errno=0 bufs=eb05052ea5b62325
- `_kpersona_find`: buf: apple ret=ffffffffffffffff errno=3 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=14 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=ffffffffffffffff errno=14 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=ffffffffffffffff errno=14 bufs=eb05052ea5b62325
- `_kpersona_find_by_type`: buf: apple ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=14 bufs=eb05052ea5b62325; self: apple ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=14 bufs=eb05052ea5b62325
- `_kpersona_get`: buf: apple ret=ffffffffffffffff errno=3 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=1 bufs=eb05052ea5b62325; ones: apple ret=ffffffffffffffff errno=3 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=1 bufs=eb05052ea5b62325; self: apple ret=ffffffffffffffff errno=3 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=1 bufs=eb05052ea5b62325; zero: apple ret=ffffffffffffffff errno=3 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=1 bufs=eb05052ea5b62325
- `_kpersona_getpath`: buf: apple ret=ffffffffffffffff errno=3 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325; ones: apple ret=ffffffffffffffff errno=3 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325; self: apple ret=ffffffffffffffff errno=1 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325
- `_kpersona_info`: self: apple ret=ffffffffffffffff errno=1 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=3 bufs=eb05052ea5b62325
- `_kpersona_palloc`: buf: apple ret=ffffffffffffffff errno=1 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=3 bufs=eb05052ea5b62325; ones: apple ret=ffffffffffffffff errno=1 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=14 bufs=eb05052ea5b62325; self: apple ret=ffffffffffffffff errno=1 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=3 bufs=eb05052ea5b62325; zero: apple ret=ffffffffffffffff errno=1 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325
- `_kpersona_pidinfo`: buf: apple ret=ffffffffffffffff errno=1 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=14 bufs=eb05052ea5b62325; ones: apple ret=ffffffffffffffff errno=1 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=14 bufs=eb05052ea5b62325; self: apple ret=ffffffffffffffff errno=1 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=14 bufs=eb05052ea5b62325; zero: apple ret=ffffffffffffffff errno=1 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=14 bufs=eb05052ea5b62325
- `_mach_eventlink_associate`: buf: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; ones: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; self: apple ret=1000000a errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; zero: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325
- `_mach_eventlink_create`: buf: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; ones: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; self: apple ret=4 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; zero: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325
- `_mach_eventlink_destroy`: buf: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; ones: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; self: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; zero: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325
- `_mach_eventlink_disassociate`: buf: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; ones: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; self: apple ret=25 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; zero: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325
- `_mach_eventlink_signal`: buf: apple ret=f errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; ones: apple ret=f errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; self: apple ret=14 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; zero: apple ret=f errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325
- `_mach_eventlink_signal_wait_until`: buf: apple ret=4 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=2e errno=0 bufs=eb05052ea5b62325; self: apple ret=4 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=2e errno=0 bufs=eb05052ea5b62325
- `_mach_eventlink_wait_until`: buf: apple ret=4 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=2e errno=0 bufs=eb05052ea5b62325; self: apple ret=4 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=2e errno=0 bufs=eb05052ea5b62325
- `_mach_right_recv_construct`: buf: apple ret=1f03 errno=0 bufs=d1b55aa98586b7bf | sable ret=1f03 errno=0 bufs=ef3b6cbfa8c037bf
- `_mach_sync_ipc_link_monitoring_start`: buf: apple ret=2e errno=0 bufs=147b765fc10210c1 | sable ret=2e errno=0 bufs=59cef5afeeb16479
- `_mach_vm_read_list`: ones: apple signal=11 | sable ret=10000003 errno=0 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=10000003 errno=0 bufs=eb05052ea5b62325
- `_mach_vm_reclaim_update_kernel_accounting`: buf: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=10000003 errno=0 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=10000003 errno=0 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=38 errno=0 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=10000003 errno=0 bufs=eb05052ea5b62325
- `_mach_zone_force_gc`: buf: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; ones: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; self: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; zero: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325
- `_mach_zone_get_btlog_records`: buf: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=2e errno=0 bufs=eb05052ea5b62325; self: apple ret=5 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=2e errno=0 bufs=eb05052ea5b62325
- `_mach_zone_get_zlog_zones`: buf: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; ones: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; self: apple ret=5 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; zero: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325
- `_mach_zone_info_for_largest_zone`: buf: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; ones: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; self: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; zero: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325
- `_mig_get_reply_port`: buf: apple ret=403 errno=0 bufs=eb05052ea5b62325 | sable ret=603 errno=0 bufs=eb05052ea5b62325; ones: apple ret=403 errno=0 bufs=eb05052ea5b62325 | sable ret=603 errno=0 bufs=eb05052ea5b62325; self: apple ret=403 errno=0 bufs=eb05052ea5b62325 | sable ret=603 errno=0 bufs=eb05052ea5b62325; zero: apple ret=403 errno=0 bufs=eb05052ea5b62325 | sable ret=603 errno=0 bufs=eb05052ea5b62325
- `_mig_get_special_reply_port`: buf: apple ret=1f03 errno=0 bufs=eb05052ea5b62325 | sable ret=903 errno=0 bufs=eb05052ea5b62325; ones: apple ret=903 errno=0 bufs=eb05052ea5b62325 | sable ret=1f03 errno=0 bufs=eb05052ea5b62325
- `_mig_reply_setup`: buf: apple ret=300000000 errno=0 bufs=745ee482f651e254 | sable ret=300000000 errno=0 bufs=3ed1dbbf50840111
- `_mk_timer_create`: self: apple ret=1f03 errno=0 bufs=eb05052ea5b62325 | sable ret=903 errno=0 bufs=eb05052ea5b62325
- `_msgget`: ones: apple ret=10001 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=17 bufs=eb05052ea5b62325
- `_nfsclnt`: buf: apple ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325 | sable signal=12; ones: apple ret=ffffffffffffffff errno=14 bufs=eb05052ea5b62325 | sable signal=12; self: apple ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325 | sable signal=12; zero: apple ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325 | sable signal=12
- `_os_buflet_set_data_length`: buf: apple ret=0 errno=0 bufs=852252df15c23fd5 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_buflet_set_data_offset`: buf: apple ret=0 errno=0 bufs=c8ac08513958a375 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_channel_advance_slot`: buf: apple signal=11 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325
- `_os_channel_attr_create`: buf: apple ret=104bb0f10 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325; ones: apple ret=104bb0f10 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325; self: apple ret=104bb0f10 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325; zero: apple ret=104bb0f10 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_channel_attr_destroy`: buf: apple signal=6 | sable ret=300000000 errno=0 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=ffffffffffffffff errno=0 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=103 errno=0 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_channel_attr_get`: buf: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; ones: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; self: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325
- `_os_channel_attr_get_key`: self: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_channel_attr_set`: buf: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; ones: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; self: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; zero: apple ret=2d errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325
- `_os_channel_attr_set_key`: zero: apple signal=11 | sable ret=16 errno=0 bufs=eb05052ea5b62325
- `_os_channel_available_slot_count`: buf: apple signal=11 | sable signal=5
- `_os_channel_buflet_alloc`: buf: apple signal=11 | sable signal=5
- `_os_channel_buflet_free`: buf: apple signal=11 | sable signal=5
- `_os_channel_create_extended`: buf: apple ret=0 errno=22 bufs=eb05052ea5b62325 | sable ret=0 errno=45 bufs=eb05052ea5b62325; ones: apple ret=0 errno=22 bufs=eb05052ea5b62325 | sable ret=0 errno=45 bufs=eb05052ea5b62325; self: apple ret=0 errno=22 bufs=eb05052ea5b62325 | sable ret=0 errno=45 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=0 errno=45 bufs=eb05052ea5b62325
- `_os_channel_destroy`: buf: apple signal=6 | sable signal=5
- `_os_channel_event_free`: buf: apple signal=11 | sable signal=5
- `_os_channel_event_get_event_data`: zero: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_os_channel_flow_admissible`: buf: apple signal=11 | sable signal=5
- `_os_channel_get_fd`: buf: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=0 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=ffffffff errno=0 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=ffffffff errno=0 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=ffffffff errno=0 bufs=eb05052ea5b62325
- `_os_channel_get_next_event_handle`: buf: apple signal=11 | sable signal=5; zero: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_os_channel_get_next_slot`: buf: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_channel_is_defunct`: buf: apple signal=11 | sable signal=5
- `_os_channel_large_packet_alloc`: buf: apple signal=11 | sable signal=5
- `_os_channel_packet_alloc`: buf: apple signal=11 | sable signal=5
- `_os_channel_packet_free`: buf: apple signal=11 | sable signal=5
- `_os_channel_packet_pool_purge`: buf: apple signal=11 | sable signal=5
- `_os_channel_pending`: buf: apple signal=11 | sable signal=5
- `_os_channel_read_attr`: buf: apple ret=ffffffffffffffff errno=19 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325
- `_os_channel_read_nexus_extension_info`: buf: apple signal=11 | sable signal=5
- `_os_channel_ring_id`: buf: apple ret=ffffffff errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_channel_ring_notify_time`: buf: apple signal=11 | sable signal=5
- `_os_channel_ring_sync_time`: buf: apple signal=11 | sable signal=5
- `_os_channel_rx_ring`: buf: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_channel_set_slot_properties`: buf: apple signal=11 | sable ret=300000000 errno=0 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=ffffffffffffffff errno=0 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=103 errno=0 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_channel_slot_attach_packet`: buf: apple signal=11 | sable signal=5
- `_os_channel_slot_detach_packet`: buf: apple signal=11 | sable signal=5
- `_os_channel_slot_get_packet`: buf: apple signal=11 | sable signal=5; zero: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_os_channel_sync`: buf: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; ones: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; self: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325
- `_os_channel_tx_ring`: buf: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_channel_write_attr`: buf: apple signal=11 | sable signal=5
- `_os_copy_and_inet_checksum`: buf: apple signal=11 | sable ret=cfff errno=0 bufs=eb05052ea5b62325
- `_os_cpu_copy_in_cksum`: buf: apple signal=11 | sable ret=3000 errno=0 bufs=eb05052ea5b62325
- `_os_cpu_in_cksum`: buf: apple timeout | sable ret=2000 errno=0 bufs=eb05052ea5b62325
- `_os_cpu_in_cksum_mbuf`: buf: apple timeout | sable ret=300003000 errno=0 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=ffffffffffffffff errno=0 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=300003000 errno=0 bufs=eb05052ea5b62325; zero: apple timeout | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_fault_with_payload`: buf: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=16 bufs=eb05052ea5b62325; ones: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=16 bufs=eb05052ea5b62325; self: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=16 bufs=eb05052ea5b62325; zero: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_inet_checksum`: buf: apple timeout | sable ret=2000 errno=0 bufs=eb05052ea5b62325
- `_os_nexus_attr_destroy`: buf: apple signal=6 | sable signal=11; ones: apple signal=6 | sable ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325; self: apple signal=6 | sable ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325
- `_os_nexus_controller_add_traffic_rule`: self: apple ret=2d errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_os_nexus_controller_create`: buf: apple ret=102fd7b50 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=45 bufs=eb05052ea5b62325; ones: apple ret=102fd7b50 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=14 bufs=eb05052ea5b62325; self: apple ret=102fd7b50 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=14 bufs=eb05052ea5b62325; zero: apple ret=102fd7b50 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=22 bufs=eb05052ea5b62325
- `_os_nexus_controller_destroy`: buf: apple signal=6 | sable signal=11
- `_os_nexus_controller_read_provider_attr`: zero: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_os_nexus_controller_register_provider`: self: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_os_packet_add_buflet`: ones: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11; zero: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_os_packet_decrement_use_count`: buf: apple ret=22 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_finalize`: buf: apple ret=22 errno=0 bufs=dbfab8a0d4269667 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_get_compression_generation_count`: zero: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_os_packet_increment_use_count`: buf: apple ret=0 errno=0 bufs=6e7e9c8cfde66c2c | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_compression_generation_count`: buf: apple ret=0 errno=0 bufs=a53213ae1bba05d5 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_expire_time`: buf: apple ret=0 errno=0 bufs=6732429af450f2a2 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_expiry_action`: buf: apple ret=0 errno=0 bufs=0dd6b51e67aab5c5 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_group_end`: buf: apple ret=300000000 errno=0 bufs=a916fbe83c8cd0c7 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_group_start`: buf: apple ret=300000000 errno=0 bufs=0bfc09d1da4acc54 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_headroom`: buf: apple ret=22 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_inet_checksum`: buf: apple ret=0 errno=0 bufs=f6a91245c978bd35 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_keep_alive`: buf: apple ret=300000000 errno=0 bufs=2ea768e0e67d3941 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_l4s_flag`: buf: apple ret=300000000 errno=0 bufs=764bc4edad886da5 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_link_broadcast`: buf: apple ret=0 errno=0 bufs=9ec308852132ac64 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_link_ethfcs`: buf: apple ret=0 errno=0 bufs=b9fd128893a84821 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_link_header_length`: buf: apple ret=22 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_link_multicast`: buf: apple ret=0 errno=0 bufs=8388fe81aebd10a7 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_packetid`: buf: apple ret=0 errno=0 bufs=fade018bea70487f | sable ret=0 errno=0 bufs=eb05052ea5b62325; zero: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_os_packet_set_protocol_segment_size`: buf: apple ret=0 errno=0 bufs=3d9b23dde4f7f055 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_service_class`: ones: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11; self: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_os_packet_set_token`: ones: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11; self: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_os_packet_set_trace_id`: buf: apple ret=300000000 errno=0 bufs=c23159f5112c5375 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_transport_last_packet`: buf: apple ret=0 errno=0 bufs=71660a542f6dd0f5 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_transport_retransmit`: buf: apple ret=0 errno=0 bufs=cdf1e79c9f7d7245 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_transport_traffic_background`: buf: apple ret=0 errno=0 bufs=6a5488ac5c63f0a5 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_transport_traffic_realtime`: buf: apple ret=0 errno=0 bufs=7249cc9327444f5d | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_tx_timestamp`: buf: apple ret=300000000 errno=0 bufs=d58a912a1677d8ff | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_os_packet_set_vlan_tag`: buf: apple ret=0 errno=0 bufs=09c5c00c639e29c9 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_panic`: buf: apple signal=6 | sable signal=5; zero: apple signal=6 | sable signal=5
- `_port_obj_init`: ones: apple signal=6 | sable signal=5; self: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=103 errno=0 bufs=eb05052ea5b62325
- `_posix_spawn`: ones: apple signal=11 | sable ret=e errno=0 bufs=eb05052ea5b62325
- `_posix_spawnattr_set_csm_np`: ones: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11; self: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_posix_spawnattr_set_importancewatch_port_np`: ones: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11; self: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_posix_spawnattr_set_qos_clamp_np`: ones: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11; self: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_proc_clear_cpulimits`: buf: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=2d errno=45 bufs=eb05052ea5b62325; zero: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=2d errno=45 bufs=eb05052ea5b62325
- `_proc_clear_vmpressure`: buf: apple ret=1 errno=1 bufs=eb05052ea5b62325 | sable ret=16 errno=22 bufs=eb05052ea5b62325; zero: apple ret=1 errno=1 bufs=eb05052ea5b62325 | sable ret=16 errno=22 bufs=eb05052ea5b62325
- `_proc_current_thread_schedinfo`: buf: apple ret=54 errno=84 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325; ones: apple ret=54 errno=84 bufs=eb05052ea5b62325 | sable ret=e errno=14 bufs=eb05052ea5b62325; self: apple ret=54 errno=84 bufs=eb05052ea5b62325 | sable ret=e errno=14 bufs=eb05052ea5b62325
- `_proc_disable_cpumon`: buf: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=13 bufs=eb05052ea5b62325; ones: apple ret=ffffffffffffffff errno=3 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325; zero: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=13 bufs=eb05052ea5b62325
- `_proc_get_cpumon_params`: self: apple ret=ffffffffffffffff errno=3 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_proc_get_dirty`: zero: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_proc_listpidspath`: buf: apple ret=ffffffff errno=2 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; ones: apple ret=ffffffff errno=14 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; self: apple ret=ffffffff errno=2 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325; zero: apple ret=648 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=45 bufs=eb05052ea5b62325
- `_proc_name`: zero: apple ret=0 errno=12 bufs=eb05052ea5b62325 | sable ret=0 errno=1 bufs=eb05052ea5b62325
- `_proc_reset_footprint_interval`: buf: apple ret=ffffffffffffffff errno=13 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=22 bufs=eb05052ea5b62325; ones: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=22 bufs=eb05052ea5b62325; self: apple ret=ffffffffffffffff errno=3 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=22 bufs=eb05052ea5b62325; zero: apple ret=ffffffffffffffff errno=13 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=22 bufs=eb05052ea5b62325
- `_proc_resume_cpumon`: buf: apple ret=ffffffffffffffff errno=4 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=13 bufs=eb05052ea5b62325; ones: apple ret=ffffffffffffffff errno=3 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325; zero: apple ret=ffffffffffffffff errno=4 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=13 bufs=eb05052ea5b62325
- `_proc_set_cpumon_defaults`: buf: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=13 bufs=eb05052ea5b62325; ones: apple ret=ffffffffffffffff errno=3 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325; zero: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=13 bufs=eb05052ea5b62325
- `_proc_set_cpumon_params`: buf: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=13 bufs=eb05052ea5b62325; ones: apple ret=ffffffffffffffff errno=3 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325; zero: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=13 bufs=eb05052ea5b62325
- `_proc_set_cpumon_params_fatal`: zero: apple ret=ffffffff errno=22 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=13 bufs=eb05052ea5b62325
- `_proc_setcpu_percentage`: buf: apple ret=16 errno=22 bufs=eb05052ea5b62325 | sable ret=2d errno=45 bufs=eb05052ea5b62325; zero: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=2d errno=45 bufs=eb05052ea5b62325
- `_proc_setpcontrol`: ones: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=16 errno=22 bufs=eb05052ea5b62325; self: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=16 errno=22 bufs=eb05052ea5b62325
- `_stackshot_capture_with_config`: buf: apple ret=1 errno=1 bufs=6e0cf72bbc050c7d | sable ret=1 errno=1 bufs=eb05052ea5b62325
- `_stackshot_config_dealloc`: buf: apple signal=6 | sable signal=11
- `_stackshot_config_get_stackshot_size`: buf: apple ret=ffffffff errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_stackshot_config_set_pagetable_mask`: buf: apple ret=0 errno=0 bufs=1d091a3495baa575 | sable ret=0 errno=0 bufs=3c154bd9916fcd75
- `_swtch`: buf: apple ret=1 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325; ones: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325; self: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325; zero: apple ret=1 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_swtch_pri`: buf: apple ret=1 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325; ones: apple ret=1 errno=0 bufs=eb05052ea5b62325 | sable ret=1 errno=0 bufs=eb05052ea5b62325; self: apple ret=1 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325; zero: apple ret=1 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=eb05052ea5b62325
- `_task_get_exception_ports`: self: apple ret=0 errno=0 bufs=3cfe1b0531918b74 | sable ret=0 errno=0 bufs=9e959564ec300dfc
- `_task_get_exception_ports_info`: self: apple ret=0 errno=0 bufs=3cfe1b0531918b74 | sable ret=0 errno=0 bufs=673721b01a088cfc
- `_thread_get_exception_ports`: self: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=756f3154b2d846ad
- `_thread_get_exception_ports_info`: self: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=0 errno=0 bufs=8c6efd7f0c3a46ad
- `_thread_get_register_pointer_values`: buf: apple ret=10000003 errno=0 bufs=eb05052ea5b62325 | sable ret=2e errno=0 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=2e errno=0 bufs=eb05052ea5b62325
- `_vm_pressure_monitor`: ones: apple timeout | sable ret=T errno=14 bufs=eb05052ea5b62325; self: apple ret=T errno=0 bufs=eb05052ea5b62325 | sable ret=T errno=0 bufs=2ffa53b9ed8e8658
- `_vm_read_list`: ones: apple signal=11 | sable ret=10000003 errno=0 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=10000003 errno=0 bufs=eb05052ea5b62325
- `_work_interval_copy_port`: ones: apple signal=11 | sable ret=ffffffff errno=22 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=ffffffff errno=22 bufs=eb05052ea5b62325
- `_work_interval_create`: buf: apple ret=ffffffffffffffff errno=1 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=22 bufs=eb05052ea5b62325; self: apple ret=ffffffffffffffff errno=1 bufs=eb05052ea5b62325 | sable ret=ffffffff errno=22 bufs=eb05052ea5b62325
- `_work_interval_destroy`: buf: apple signal=6 | sable ret=ffffffff errno=22 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=ffffffff errno=22 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=ffffffff errno=22 bufs=eb05052ea5b62325
- `_work_interval_instance_finish`: zero: apple ret=ffffffff errno=22 bufs=eb05052ea5b62325 | sable signal=11
- `_work_interval_instance_free`: buf: apple signal=6 | sable signal=11; ones: apple signal=6 | sable signal=11; self: apple signal=6 | sable signal=11; zero: apple ret=* errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_work_interval_instance_get_telemetry_data`: zero: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `_work_interval_instance_set_complexity`: buf: apple ret=* errno=0 bufs=a41a602c536da146 | sable ret=* errno=0 bufs=eb05052ea5b62325
- `_work_interval_instance_set_deadline`: buf: apple ret=* errno=0 bufs=976a837e1fa1ef66 | sable ret=* errno=0 bufs=2c1e0512c0d54186
- `_work_interval_instance_set_finish`: buf: apple ret=* errno=0 bufs=2c1e0512c0d54186 | sable ret=* errno=0 bufs=976a837e1fa1ef66
- `_work_interval_instance_start`: zero: apple ret=ffffffff errno=22 bufs=eb05052ea5b62325 | sable signal=11
- `_work_interval_instance_update`: zero: apple ret=ffffffff errno=22 bufs=eb05052ea5b62325 | sable signal=11
- `_work_interval_join`: ones: apple signal=11 | sable ret=ffffffff errno=22 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=ffffffff errno=22 bufs=eb05052ea5b62325
- `_work_interval_leave`: buf: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325; ones: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325; self: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325; zero: apple ret=0 errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325

In the SDK's export list but absent from the runtime's library: _mach_vm_deferred_reclamation_buffer_init _mach_vm_deferred_reclamation_buffer_synchronize _mach_vm_deferred_reclamation_buffer_update_reclaimable_bytes _mach_vm_reclaim_is_available _mach_vm_reclaim_mark_free _mach_vm_reclaim_mark_used _mach_vm_reclaim_ringbuffer_init _mach_vm_reclaim_synchronize _pkt_subtype_assert_fail _pkt_type_assert_fail

## libsystem_platform: differences

- `_OSAtomicDequeue`: ones: apple signal=10 | sable signal=11
- `_OSAtomicFifoDequeue`: ones: apple signal=10 | sable signal=11
- `_OSSpinLockLock`: buf: apple ret=* errno=0 bufs=147b765fc10210c1 | sable ret=* errno=0 bufs=105ebd1cf4b22324; ones: apple signal=10 | sable signal=11
- `_OSSpinLockTry`: buf: apple ret=1 errno=0 bufs=147b765fc10210c1 | sable ret=1 errno=0 bufs=105ebd1cf4b22324
- `__OSSpinLockLockSlow`: buf: apple ret=* errno=0 bufs=147b765fc10210c1 | sable ret=* errno=0 bufs=105ebd1cf4b22324; ones: apple signal=10 | sable signal=11
- `___os_once_reset`: ones: apple signal=10 | sable signal=11
- `__os_log_simple`: self: apple signal=11 | sable ret=* errno=0 bufs=eb05052ea5b62325
- `__os_semaphore_create`: zero: apple ret=1f03 errno=0 bufs=eb05052ea5b62325 | sable ret=903 errno=0 bufs=eb05052ea5b62325
- `__simple_asl_msg_set`: buf: apple signal=11 | sable ret=* errno=0 bufs=eb05052ea5b62325
- `__simple_put`: buf: apple ret=* errno=0 bufs=3c154bd9916fcd75 | sable ret=* errno=0 bufs=eb05052ea5b62325
- `__spin_lock`: buf: apple ret=* errno=0 bufs=147b765fc10210c1 | sable ret=* errno=0 bufs=105ebd1cf4b22324; ones: apple signal=10 | sable signal=11
- `__spin_lock_try`: buf: apple ret=1 errno=0 bufs=147b765fc10210c1 | sable ret=1 errno=0 bufs=105ebd1cf4b22324
- `_os_unfair_recursive_lock_lock_with_options`: ones: apple signal=10 | sable signal=11
- `_os_unfair_recursive_lock_trylock`: ones: apple signal=10 | sable signal=11
- `_siglongjmp`: buf: apple signal=10 | sable signal=10
- `_spin_lock`: buf: apple ret=* errno=0 bufs=147b765fc10210c1 | sable ret=* errno=0 bufs=105ebd1cf4b22324; ones: apple signal=10 | sable signal=11
- `_spin_lock_try`: buf: apple ret=1 errno=0 bufs=147b765fc10210c1 | sable ret=1 errno=0 bufs=105ebd1cf4b22324

## libsystem_pthread: differences

- `__pthread_atfork_child`: buf: apple ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325 | sable ret=203 errno=0 bufs=eb05052ea5b62325; ones: apple ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325 | sable ret=203 errno=0 bufs=eb05052ea5b62325; self: apple ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325 | sable ret=203 errno=0 bufs=eb05052ea5b62325; zero: apple ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325 | sable ret=203 errno=0 bufs=eb05052ea5b62325
- `__pthread_atfork_parent_handlers`: buf: apple signal=9 | sable ret=* errno=0 bufs=eb05052ea5b62325; ones: apple signal=9 | sable ret=* errno=0 bufs=eb05052ea5b62325; self: apple signal=9 | sable ret=* errno=0 bufs=eb05052ea5b62325; zero: apple signal=9 | sable ret=* errno=0 bufs=eb05052ea5b62325
- `__pthread_qos_class_and_override_decode`: self: apple ret=0 errno=0 bufs=5688eefb08510b1f | sable ret=9 errno=0 bufs=dd69f49a87c26324
- `__pthread_qos_class_decode`: self: apple ret=0 errno=0 bufs=5688eefb08510b1f | sable ret=9 errno=0 bufs=bc2415e7f3da072d
- `__pthread_set_self`: buf: apple ret=* errno=22 bufs=c76eb35aed28ddf2 | sable ret=* errno=0 bufs=eb05052ea5b62325
- `__pthread_workloop_create`: ones: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable signal=11
- `__pthread_yield_to_enqueuer_4dispatch`: buf: apple signal=10 | sable ret=* errno=0 bufs=eb05052ea5b62325; self: apple signal=11 | sable ret=* errno=0 bufs=eb05052ea5b62325
- `_pthread_attr_init`: buf: apple ret=0 errno=0 bufs=138c761dcfcdd4ec | sable ret=0 errno=0 bufs=f9215b02cf34dd0b
- `_pthread_attr_setguardsize`: ones: apple signal=11 | sable ret=16 errno=0 bufs=eb05052ea5b62325
- `_pthread_attr_setstackaddr`: ones: apple signal=11 | sable ret=16 errno=0 bufs=eb05052ea5b62325
- `_pthread_cond_init`: buf: apple ret=0 errno=0 bufs=cdbc6c77e0aa6f00 | sable ret=0 errno=0 bufs=aebad9233e805653
- `_pthread_create_suspended_np`: buf: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=2d errno=0 bufs=eb05052ea5b62325; ones: apple signal=11 | sable ret=2d errno=0 bufs=eb05052ea5b62325; self: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=2d errno=0 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=2d errno=0 bufs=eb05052ea5b62325
- `_pthread_dependency_fulfill_np`: buf: apple ret=* errno=0 bufs=f5cbe4b1bf0ba7a2 | sable ret=* errno=0 bufs=aed99861f2fb8df7; self: apple signal=9 | sable ret=* errno=0 bufs=eb05052ea5b62325
- `_pthread_dependency_init_np`: buf: apple ret=* errno=0 bufs=eb05052ea5b62325 | sable ret=* errno=0 bufs=fa1527d234f4f830
- `_pthread_getschedparam`: self: apple ret=0 errno=0 bufs=420905c83298b6d1 | sable ret=0 errno=0 bufs=199a87da7232e33b
- `_pthread_install_workgroup_functions_np`: ones: apple signal=9 | sable signal=11; zero: apple signal=9 | sable signal=11
- `_pthread_kill`: buf: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=3 errno=0 bufs=eb05052ea5b62325; ones: apple ret=16 errno=0 bufs=eb05052ea5b62325 | sable ret=3 errno=0 bufs=eb05052ea5b62325
- `_pthread_mutex_init`: buf: apple ret=16 errno=0 bufs=fd8633382fb6a5c5 | sable ret=16 errno=0 bufs=eb05052ea5b62325
- `_pthread_mutexattr_init`: buf: apple ret=0 errno=0 bufs=16e0aed9f830039f | sable ret=0 errno=0 bufs=9034f9723c2aedc0
- `_pthread_mutexattr_setpolicy_np`: ones: apple signal=11 | sable ret=16 errno=0 bufs=eb05052ea5b62325; zero: apple signal=11 | sable ret=16 errno=0 bufs=eb05052ea5b62325
- `_pthread_override_qos_class_end_np`: ones: apple signal=10 | sable signal=11
- `_pthread_qos_max_parallelism`: zero: apple ret=a errno=0 bufs=eb05052ea5b62325 | sable ret=ffffffffffffffff errno=22 bufs=eb05052ea5b62325
- `_pthread_stack_frame_decode_np`: self: apple ret=da91a076224d35 errno=0 bufs=eb05052ea5b62325 | sable ret=54485244 errno=0 bufs=eb05052ea5b62325

In the SDK's export list but absent from the runtime's library: _pthread_jit_write_with_callback_np
