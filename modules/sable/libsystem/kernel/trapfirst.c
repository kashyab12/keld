/* libsystem_kernel: Mach calls that try their trap first (generated once from
 * mig.spec's parameter lists; edit by hand). */
#include "sable_libsystem.h"

kern_return_t _kernelrpc_host_create_mach_voucher(long, long, long, long);
kern_return_t _kernelrpc_mach_port_allocate(long, long, long);
kern_return_t _kernelrpc_mach_port_allocate_trap(long, long, long);
kern_return_t _kernelrpc_mach_port_construct(long, long, long, long);
kern_return_t _kernelrpc_mach_port_construct_trap(long, long, long, long);
kern_return_t _kernelrpc_mach_port_deallocate(long, long);
kern_return_t _kernelrpc_mach_port_deallocate_trap(long, long);
kern_return_t _kernelrpc_mach_port_destruct(long, long, long, long);
kern_return_t _kernelrpc_mach_port_destruct_trap(long, long, long, long);
kern_return_t _kernelrpc_mach_port_extract_member(long, long, long);
kern_return_t _kernelrpc_mach_port_extract_member_trap(long, long, long);
kern_return_t _kernelrpc_mach_port_get_attributes(long, long, long, long, long);
kern_return_t _kernelrpc_mach_port_get_attributes_trap(long, long, long, long, long);
kern_return_t _kernelrpc_mach_port_guard(long, long, long, long);
kern_return_t _kernelrpc_mach_port_guard_trap(long, long, long, long);
kern_return_t _kernelrpc_mach_port_insert_member(long, long, long);
kern_return_t _kernelrpc_mach_port_insert_member_trap(long, long, long);
kern_return_t _kernelrpc_mach_port_insert_right(long, long, long, long);
kern_return_t _kernelrpc_mach_port_insert_right_trap(long, long, long, long);
kern_return_t _kernelrpc_mach_port_mod_refs(long, long, long, long);
kern_return_t _kernelrpc_mach_port_mod_refs_trap(long, long, long, long);
kern_return_t _kernelrpc_mach_port_move_member(long, long, long);
kern_return_t _kernelrpc_mach_port_move_member_trap(long, long, long);
kern_return_t _kernelrpc_mach_port_request_notification(long, long, long, long, long, long, long);
kern_return_t _kernelrpc_mach_port_request_notification_trap(long, long, long, long, long, long, long);
kern_return_t _kernelrpc_mach_port_type(long, long, long);
kern_return_t _kernelrpc_mach_port_type_trap(long, long, long);
kern_return_t _kernelrpc_mach_port_unguard(long, long, long);
kern_return_t _kernelrpc_mach_port_unguard_trap(long, long, long);
kern_return_t _kernelrpc_mach_vm_allocate(long, long, long, long);
kern_return_t _kernelrpc_mach_vm_allocate_trap(long, long, long, long);
kern_return_t _kernelrpc_mach_vm_deallocate(long, long, long);
kern_return_t _kernelrpc_mach_vm_deallocate_trap(long, long, long);
kern_return_t _kernelrpc_mach_vm_protect(long, long, long, long, long);
kern_return_t _kernelrpc_mach_vm_protect_trap(long, long, long, long, long);
kern_return_t _kernelrpc_mach_vm_purgable_control(long, long, long, long);
kern_return_t _kernelrpc_mach_vm_purgable_control_trap(long, long, long, long);
kern_return_t _kernelrpc_mach_voucher_extract_attr_recipe(long, long, long, long);
kern_return_t _kernelrpc_vm_purgable_control(long, long, long, long);
kern_return_t host_create_mach_voucher_trap(long, long, long, long);
kern_return_t mach_voucher_extract_attr_recipe_trap(long, long, long, long);

/* As in Apple's library: the trap handles the caller's own task; a target
kern_return_t _kernelrpc_host_create_mach_voucher(long, long, long, long);
kern_return_t _kernelrpc_mach_port_allocate(long, long, long);
kern_return_t _kernelrpc_mach_port_allocate_trap(long, long, long);
kern_return_t _kernelrpc_mach_port_construct(long, long, long, long);
kern_return_t _kernelrpc_mach_port_construct_trap(long, long, long, long);
kern_return_t _kernelrpc_mach_port_deallocate(long, long);
kern_return_t _kernelrpc_mach_port_deallocate_trap(long, long);
kern_return_t _kernelrpc_mach_port_destruct(long, long, long, long);
kern_return_t _kernelrpc_mach_port_destruct_trap(long, long, long, long);
kern_return_t _kernelrpc_mach_port_extract_member(long, long, long);
kern_return_t _kernelrpc_mach_port_extract_member_trap(long, long, long);
kern_return_t _kernelrpc_mach_port_get_attributes(long, long, long, long, long);
kern_return_t _kernelrpc_mach_port_get_attributes_trap(long, long, long, long, long);
kern_return_t _kernelrpc_mach_port_guard(long, long, long, long);
kern_return_t _kernelrpc_mach_port_guard_trap(long, long, long, long);
kern_return_t _kernelrpc_mach_port_insert_member(long, long, long);
kern_return_t _kernelrpc_mach_port_insert_member_trap(long, long, long);
kern_return_t _kernelrpc_mach_port_insert_right(long, long, long, long);
kern_return_t _kernelrpc_mach_port_insert_right_trap(long, long, long, long);
kern_return_t _kernelrpc_mach_port_mod_refs(long, long, long, long);
kern_return_t _kernelrpc_mach_port_mod_refs_trap(long, long, long, long);
kern_return_t _kernelrpc_mach_port_move_member(long, long, long);
kern_return_t _kernelrpc_mach_port_move_member_trap(long, long, long);
kern_return_t _kernelrpc_mach_port_request_notification(long, long, long, long, long, long, long);
kern_return_t _kernelrpc_mach_port_request_notification_trap(long, long, long, long, long, long, long);
kern_return_t _kernelrpc_mach_port_type(long, long, long);
kern_return_t _kernelrpc_mach_port_type_trap(long, long, long);
kern_return_t _kernelrpc_mach_port_unguard(long, long, long);
kern_return_t _kernelrpc_mach_port_unguard_trap(long, long, long);
kern_return_t _kernelrpc_mach_vm_allocate(long, long, long, long);
kern_return_t _kernelrpc_mach_vm_allocate_trap(long, long, long, long);
kern_return_t _kernelrpc_mach_vm_deallocate(long, long, long);
kern_return_t _kernelrpc_mach_vm_deallocate_trap(long, long, long);
kern_return_t _kernelrpc_mach_vm_protect(long, long, long, long, long);
kern_return_t _kernelrpc_mach_vm_protect_trap(long, long, long, long, long);
kern_return_t _kernelrpc_mach_vm_purgable_control(long, long, long, long);
kern_return_t _kernelrpc_mach_vm_purgable_control_trap(long, long, long, long);
kern_return_t _kernelrpc_mach_voucher_extract_attr_recipe(long, long, long, long);
kern_return_t _kernelrpc_vm_purgable_control(long, long, long, long);
kern_return_t host_create_mach_voucher_trap(long, long, long, long);
kern_return_t mach_voucher_extract_attr_recipe_trap(long, long, long, long);
 * the trap cannot resolve (MACH_SEND_INVALID_DEST) goes to the MIG routine. */
EXPORT kern_return_t host_create_mach_voucher(long host, long recipes, long recipesCnt, long voucher) {
  kern_return_t kr = host_create_mach_voucher_trap(host, recipes, recipesCnt, voucher);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_host_create_mach_voucher(host, recipes, recipesCnt, voucher) : kr;
}
EXPORT kern_return_t mach_port_allocate(long task, long right, long name) {
  kern_return_t kr = _kernelrpc_mach_port_allocate_trap(task, right, name);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_port_allocate(task, right, name) : kr;
}
EXPORT kern_return_t mach_port_construct(long task, long options, long context, long name) {
  kern_return_t kr = _kernelrpc_mach_port_construct_trap(task, options, context, name);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_port_construct(task, options, context, name) : kr;
}
EXPORT kern_return_t mach_port_deallocate(long task, long name) {
  kern_return_t kr = _kernelrpc_mach_port_deallocate_trap(task, name);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_port_deallocate(task, name) : kr;
}
EXPORT kern_return_t mach_port_destruct(long task, long name, long srdelta, long guard) {
  kern_return_t kr = _kernelrpc_mach_port_destruct_trap(task, name, srdelta, guard);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_port_destruct(task, name, srdelta, guard) : kr;
}
EXPORT kern_return_t mach_port_extract_member(long task, long name, long pset) {
  kern_return_t kr = _kernelrpc_mach_port_extract_member_trap(task, name, pset);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_port_extract_member(task, name, pset) : kr;
}
EXPORT kern_return_t mach_port_get_attributes(long task, long name, long flavor, long port_info_out, long port_info_outCnt) {
  kern_return_t kr = _kernelrpc_mach_port_get_attributes_trap(task, name, flavor, port_info_out, port_info_outCnt);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_port_get_attributes(task, name, flavor, port_info_out, port_info_outCnt) : kr;
}
EXPORT kern_return_t mach_port_guard(long task, long name, long guard, long strict) {
  kern_return_t kr = _kernelrpc_mach_port_guard_trap(task, name, guard, strict);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_port_guard(task, name, guard, strict) : kr;
}
EXPORT kern_return_t mach_port_insert_member(long task, long name, long pset) {
  kern_return_t kr = _kernelrpc_mach_port_insert_member_trap(task, name, pset);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_port_insert_member(task, name, pset) : kr;
}
EXPORT kern_return_t mach_port_insert_right(long task, long name, long poly, long polyPoly) {
  kern_return_t kr = _kernelrpc_mach_port_insert_right_trap(task, name, poly, polyPoly);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_port_insert_right(task, name, poly, polyPoly) : kr;
}
EXPORT kern_return_t mach_port_mod_refs(long task, long name, long right, long delta) {
  kern_return_t kr = _kernelrpc_mach_port_mod_refs_trap(task, name, right, delta);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_port_mod_refs(task, name, right, delta) : kr;
}
EXPORT kern_return_t mach_port_move_member(long task, long member, long after) {
  kern_return_t kr = _kernelrpc_mach_port_move_member_trap(task, member, after);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_port_move_member(task, member, after) : kr;
}
EXPORT kern_return_t mach_port_request_notification(long task, long name, long msgid, long sync, long notify, long notifyPoly, long previous) {
  kern_return_t kr = _kernelrpc_mach_port_request_notification_trap(task, name, msgid, sync, notify, notifyPoly, previous);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_port_request_notification(task, name, msgid, sync, notify, notifyPoly, previous) : kr;
}
EXPORT kern_return_t mach_port_type(long task, long name, long ptype) {
  kern_return_t kr = _kernelrpc_mach_port_type_trap(task, name, ptype);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_port_type(task, name, ptype) : kr;
}
EXPORT kern_return_t mach_port_unguard(long task, long name, long guard) {
  kern_return_t kr = _kernelrpc_mach_port_unguard_trap(task, name, guard);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_port_unguard(task, name, guard) : kr;
}
EXPORT kern_return_t mach_vm_allocate(long target, long address, long size, long flags) {
  kern_return_t kr = _kernelrpc_mach_vm_allocate_trap(target, address, size, flags);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_vm_allocate(target, address, size, flags) : kr;
}
EXPORT kern_return_t mach_vm_deallocate(long target, long address, long size) {
  kern_return_t kr = _kernelrpc_mach_vm_deallocate_trap(target, address, size);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_vm_deallocate(target, address, size) : kr;
}
EXPORT kern_return_t mach_vm_protect(long target_task, long address, long size, long set_maximum, long new_protection) {
  kern_return_t kr = _kernelrpc_mach_vm_protect_trap(target_task, address, size, set_maximum, new_protection);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_vm_protect(target_task, address, size, set_maximum, new_protection) : kr;
}
EXPORT kern_return_t mach_vm_purgable_control(long target_task, long address, long control, long state) {
  kern_return_t kr = _kernelrpc_mach_vm_purgable_control_trap(target_task, address, control, state);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_vm_purgable_control(target_task, address, control, state) : kr;
}
EXPORT kern_return_t mach_voucher_extract_attr_recipe(long voucher, long key, long recipe, long recipeCnt) {
  kern_return_t kr = mach_voucher_extract_attr_recipe_trap(voucher, key, recipe, recipeCnt);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_mach_voucher_extract_attr_recipe(voucher, key, recipe, recipeCnt) : kr;
}
EXPORT kern_return_t vm_allocate(long target, long address, long size, long flags) { return mach_vm_allocate(target, address, size, flags); }
EXPORT kern_return_t vm_deallocate(long target, long address, long size) { return mach_vm_deallocate(target, address, size); }
EXPORT kern_return_t vm_protect(long target_task, long address, long size, long set_maximum, long new_protection) { return mach_vm_protect(target_task, address, size, set_maximum, new_protection); }
EXPORT kern_return_t vm_purgable_control(long target_task, long address, long control, long state) {
  kern_return_t kr = _kernelrpc_mach_vm_purgable_control_trap(target_task, address, control, state);
  return kr == MACH_SEND_INVALID_DEST ? _kernelrpc_vm_purgable_control(target_task, address, control, state) : kr;
}
