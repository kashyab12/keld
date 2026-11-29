//! Host/guest transitions. `x18` holds the context pointer for the whole time
//! guest code runs: Darwin reserves it as the platform register, so compiled
//! guest code never reads or writes it, and any guest instruction that names it
//! is rewritten to a trap at load time (see `scan`).
use super::Ctx;
use crate::engine::Cpu;
use std::mem::offset_of;

const fn cpu(field: usize) -> usize {
    offset_of!(Ctx, cpu) + field
}

core::arch::global_asm!(
    r#"
    .text
    .balign 16
    .globl sable_native_enter
    .type sable_native_enter, %function
// x0 = *mut Ctx, x1 = resume stub (restores guest x30, then branches to guest PC).
sable_native_enter:
    add x9, x0, #{host}
    stp x18, x19, [x9, #0]
    stp x20, x21, [x9, #16]
    stp x22, x23, [x9, #32]
    stp x24, x25, [x9, #48]
    stp x26, x27, [x9, #64]
    stp x28, x29, [x9, #80]
    mov x10, sp
    stp x30, x10, [x9, #96]
    stp d8, d9, [x9, #112]
    stp d10, d11, [x9, #128]
    stp d12, d13, [x9, #144]
    stp d14, d15, [x9, #160]
    mrs x10, fpcr
    str x10, [x9, #176]
    str x1, [x0, #{target}]
    mov x10, #1
    str x10, [x0, #{in_guest}]
    mrs x10, cntvct_el0
    str x10, [x0, #{entered}]
    mov x18, x0
    add x9, x18, #{v}
    ldp q0, q1, [x9, #0]
    ldp q2, q3, [x9, #32]
    ldp q4, q5, [x9, #64]
    ldp q6, q7, [x9, #96]
    ldp q8, q9, [x9, #128]
    ldp q10, q11, [x9, #160]
    ldp q12, q13, [x9, #192]
    ldp q14, q15, [x9, #224]
    ldp q16, q17, [x9, #256]
    ldp q18, q19, [x9, #288]
    ldp q20, q21, [x9, #320]
    ldp q22, q23, [x9, #352]
    ldp q24, q25, [x9, #384]
    ldp q26, q27, [x9, #416]
    ldp q28, q29, [x9, #448]
    ldp q30, q31, [x9, #480]
    ldr x9, [x18, #{fpcr}]
    msr fpcr, x9
    ldr x9, [x18, #{fpsr}]
    msr fpsr, x9
    ldr x9, [x18, #{nzcv}]
    msr nzcv, x9
    ldr x9, [x18, #{sp}]
    mov sp, x9
    ldp x0, x1, [x18, #{x0}]
    ldp x2, x3, [x18, #{x0} + 16]
    ldp x4, x5, [x18, #{x0} + 32]
    ldp x6, x7, [x18, #{x0} + 48]
    ldp x8, x9, [x18, #{x0} + 64]
    ldp x10, x11, [x18, #{x0} + 80]
    ldp x12, x13, [x18, #{x0} + 96]
    ldp x14, x15, [x18, #{x0} + 112]
    ldp x16, x17, [x18, #{x0} + 128]
    ldr x19, [x18, #{x0} + 152]
    ldp x20, x21, [x18, #{x0} + 160]
    ldp x22, x23, [x18, #{x0} + 176]
    ldp x24, x25, [x18, #{x0} + 192]
    ldp x26, x27, [x18, #{x0} + 208]
    ldp x28, x29, [x18, #{x0} + 224]
    ldr x30, [x18, #{target}]
    br x30
    .size sable_native_enter, . - sable_native_enter

    .balign 16
    .globl sable_native_trap_exit
    .type sable_native_trap_exit, %function
// From a per-site trap stub: guest x29/x30 are already saved, x30 = site PC.
sable_native_trap_exit:
    str x30, [x18, #{pc}]
.Lsable_native_save:
    stp x0, x1, [x18, #{x0}]
    stp x2, x3, [x18, #{x0} + 16]
    stp x4, x5, [x18, #{x0} + 32]
    stp x6, x7, [x18, #{x0} + 48]
    stp x8, x9, [x18, #{x0} + 64]
    stp x10, x11, [x18, #{x0} + 80]
    stp x12, x13, [x18, #{x0} + 96]
    stp x14, x15, [x18, #{x0} + 112]
    stp x16, x17, [x18, #{x0} + 128]
    str x19, [x18, #{x0} + 152]
    stp x20, x21, [x18, #{x0} + 160]
    stp x22, x23, [x18, #{x0} + 176]
    stp x24, x25, [x18, #{x0} + 192]
    stp x26, x27, [x18, #{x0} + 208]
    str x28, [x18, #{x0} + 224]
    mov x0, sp
    str x0, [x18, #{sp}]
    mrs x0, nzcv
    str x0, [x18, #{nzcv}]
    mrs x0, fpsr
    str x0, [x18, #{fpsr}]
    mrs x0, fpcr
    str x0, [x18, #{fpcr}]
    mrs x0, cntvct_el0
    ldr x1, [x18, #{entered}]
    sub x0, x0, x1
    ldr x1, [x18, #{guest_ticks}]
    add x1, x1, x0
    str x1, [x18, #{guest_ticks}]
    add x9, x18, #{v}
    stp q0, q1, [x9, #0]
    stp q2, q3, [x9, #32]
    stp q4, q5, [x9, #64]
    stp q6, q7, [x9, #96]
    stp q8, q9, [x9, #128]
    stp q10, q11, [x9, #160]
    stp q12, q13, [x9, #192]
    stp q14, q15, [x9, #224]
    stp q16, q17, [x9, #256]
    stp q18, q19, [x9, #288]
    stp q20, q21, [x9, #320]
    stp q22, q23, [x9, #352]
    stp q24, q25, [x9, #384]
    stp q26, q27, [x9, #416]
    stp q28, q29, [x9, #448]
    stp q30, q31, [x9, #480]
    mov x0, x18
    add x9, x0, #{host}
    ldr x10, [x9, #176]
    msr fpcr, x10
    ldp d8, d9, [x9, #112]
    ldp d10, d11, [x9, #128]
    ldp d12, d13, [x9, #144]
    ldp d14, d15, [x9, #160]
    ldp x30, x10, [x9, #96]
    mov sp, x10
    ldp x28, x29, [x9, #80]
    ldp x26, x27, [x9, #64]
    ldp x24, x25, [x9, #48]
    ldp x22, x23, [x9, #32]
    ldp x20, x21, [x9, #16]
    ldp x18, x19, [x9, #0]
    str xzr, [x0, #{in_guest}]
    ret
    .size sable_native_trap_exit, . - sable_native_trap_exit

    .balign 16
    .globl sable_native_signal_exit
    .type sable_native_signal_exit, %function
// From a signal handler that redirected the interrupted guest PC here. Every
// guest register is live; the handler set x18 to the context.
sable_native_signal_exit:
    stp x29, x30, [x18, #{x0} + 232]
    ldr x30, [x18, #{signal_pc}]
    str x30, [x18, #{pc}]
    b .Lsable_native_save
    .size sable_native_signal_exit, . - sable_native_signal_exit
"#,
    host = const offset_of!(Ctx, host),
    target = const offset_of!(Ctx, target),
    in_guest = const offset_of!(Ctx, in_guest),
    signal_pc = const offset_of!(Ctx, signal_pc),
    entered = const offset_of!(Ctx, entered),
    guest_ticks = const offset_of!(Ctx, guest_ticks),
    x0 = const cpu(offset_of!(Cpu, x)),
    sp = const cpu(offset_of!(Cpu, sp)),
    pc = const cpu(offset_of!(Cpu, pc)),
    nzcv = const cpu(offset_of!(Cpu, nzcv)),
    fpcr = const cpu(offset_of!(Cpu, fpcr)),
    fpsr = const cpu(offset_of!(Cpu, fpsr)),
    v = const cpu(offset_of!(Cpu, v)),
);

unsafe extern "C" {
    pub(super) fn sable_native_enter(ctx: *mut Ctx, resume: u64);
    pub(super) fn sable_native_trap_exit();
    pub(super) fn sable_native_signal_exit();
}

/// Make freshly written code visible to instruction fetch (DC CVAU / IC IVAU).
pub(super) fn sync_icache(start: u64, len: u64) {
    let ctr: u64;
    // SAFETY: CTR_EL0 is readable at EL0 on Linux (trapped and emulated if not).
    unsafe { core::arch::asm!("mrs {}, ctr_el0", out(reg) ctr) };
    let dline = 4u64 << ((ctr >> 16) & 15);
    let iline = 4u64 << (ctr & 15);
    let end = start + len;
    // SAFETY: cache maintenance by VA on mapped pages owned by this module.
    unsafe {
        let mut a = start & !(dline - 1);
        while a < end {
            core::arch::asm!("dc cvau, {}", in(reg) a);
            a += dline;
        }
        core::arch::asm!("dsb ish");
        let mut a = start & !(iline - 1);
        while a < end {
            core::arch::asm!("ic ivau, {}", in(reg) a);
            a += iline;
        }
        core::arch::asm!("dsb ish", "isb");
    }
}
