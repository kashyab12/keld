//! Native backend for ARM64 Linux hosts: guest ARM64 code runs directly on the
//! host CPU.
//!
//! The linked image, stack, TLS and object arena are mapped at their guest
//! addresses in a reserved part of the host address space, with W^X kept
//! (code RX, data R or RW). At load time every word in the executable ranges
//! is classified (`scan`); each word the host cannot run with the reference
//! semantics is rewritten into a branch to a per-site stub. A stub saves guest
//! x29/x30 and jumps to `sable_native_trap_exit`, which saves the full register
//! state (X, SP, NZCV, V, FPCR, FPSR) into the shared `Cpu` and returns to Rust.
//! Rust runs the original instruction through the interpreter, so syscalls and
//! Sable services follow the very same path as `interp`, then re-enters guest
//! code through a resume stub that restores x30 and branches to the guest PC.
//!
//! The instruction budget is replaced by a thread CPU-time limit enforced with
//! a POSIX CPU-time timer: `NS_PER_INSTRUCTION` of thread CPU time per budgeted
//! instruction (at least `MIN_LIMIT_NS`). Unlike the interpreter's count, this
//! includes time spent in Sable's Rust services (but not blocking waits).
//! Guest faults and returns to Sable's sentinel addresses arrive as signals and
//! are turned into ordinary exits with the precise register state.
mod asm;
pub mod sandbox;
pub mod scan;

use crate::{Result, engine::Cpu, macho::Image, memory::Memory, objc::ownership::RETURN};
use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::c_void,
    ptr::{addr_of, addr_of_mut, read_volatile, write_volatile},
    sync::{Mutex, MutexGuard, Once},
};

/// Native budgets are thread CPU time. 10 ns per budgeted instruction is below
/// the interpreter's own cost (~15 ns per FirstFrame instruction), so a native
/// run never gets more CPU time than the interpreter would need for that budget.
pub const NS_PER_INSTRUCTION: u64 = 10;
/// Floor so that tiny interpreter budgets still cover per-run setup.
pub const MIN_LIMIT_NS: u64 = 50_000_000;

const PAGE: u64 = 4096;
const STUB: u64 = 24;
const MAX_RANGES: usize = 64;
const AREA_EXTRA: u64 = 1 << 20;
/// Branch reach of B (±128 MiB) less a safety margin.
const REACH: u64 = 120 << 20;

const REASON_TRAP: u64 = 0;
const REASON_FAULT: u64 = 1;
const REASON_PREEMPT: u64 = 2;

const TIMER_SIGNAL: i32 = 27; // SIGPROF
const FAULT_SIGNALS: [i32; 5] = [11, 7, 4, 8, 5]; // SEGV, BUS, ILL, FPE, TRAP

#[repr(C, align(16))]
pub(crate) struct Ctx {
    pub(crate) cpu: Cpu,
    /// Host x18-x30, SP, d8-d15 and FPCR while guest code runs.
    host: [u64; 24],
    /// Address of `sable_native_trap_exit`, loaded by every trap stub.
    exit: u64,
    /// Resume stub for the next entry.
    target: u64,
    signal_pc: u64,
    signal_addr: u64,
    signal: u64,
    reason: u64,
    in_guest: u64,
    pending: u64,
    /// CNTVCT_EL0 at the last entry, and counter ticks spent in guest code.
    entered: u64,
    guest_ticks: u64,
    limit_ticks: u64,
    timer: u64,
    tid: u64,
    ranges_len: u64,
    ranges: [[u64; 2]; MAX_RANGES],
}

static LOCK: Mutex<()> = Mutex::new(());
static mut CURRENT: *mut Ctx = std::ptr::null_mut();
static INSTALL: Once = Once::new();
static mut OLD: [[u8; SIGACTION_SIZE]; 32] = [[0; SIGACTION_SIZE]; 32];

const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const PROT_EXEC: i32 = 4;
const MAP_PRIVATE: i32 = 2;
const MAP_ANONYMOUS: i32 = 0x20;
const MAP_FIXED_NOREPLACE: i32 = 0x10_0000;
const SIGACTION_SIZE: usize = 152;
const SA_SIGINFO: i32 = 4;
const SA_ONSTACK: i32 = 0x0800_0000;
const SA_RESTART: i32 = 0x1000_0000;
/// Kernel `struct ucontext` (arm64): uc_mcontext at 176; regs, sp, pc follow.
const UC_REGS: usize = 184;
const UC_PC: usize = 440;

unsafe extern "C" {
    fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64)
    -> *mut c_void;
    fn mprotect(addr: *mut c_void, len: usize, prot: i32) -> i32;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
    fn sigaction(sig: i32, act: *const u8, old: *mut u8) -> i32;
    fn sigaltstack(ss: *const AltStack, old: *mut AltStack) -> i32;
    fn syscall(number: i64, ...) -> i64;
}

#[repr(C)]
struct AltStack {
    sp: *mut c_void,
    flags: i32,
    size: usize,
}

fn round_down(a: u64) -> u64 {
    a & !(PAGE - 1)
}
fn round_up(a: u64) -> u64 {
    (a + PAGE - 1) & !(PAGE - 1)
}

fn map_fixed(address: u64, len: u64) -> Result<()> {
    // SAFETY: MAP_FIXED_NOREPLACE never replaces an existing mapping.
    let got = unsafe {
        mmap(
            address as *mut c_void,
            len as usize,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE,
            -1,
            0,
        )
    };
    if got as isize == -1 {
        return Err(format!(
            "native: cannot reserve guest range {address:#x}+{len:#x}: {}",
            std::io::Error::last_os_error()
        ));
    }
    if got as u64 != address {
        // Kernels before 4.17 treat the flag as a hint.
        // SAFETY: we own the mapping the kernel just returned.
        unsafe { munmap(got, len as usize) };
        return Err(format!(
            "native: guest range {address:#x} unavailable (kernel placed it elsewhere)"
        ));
    }
    Ok(())
}

fn protect(address: u64, len: u64, prot: i32) -> Result<()> {
    // SAFETY: only pages this module mapped are passed in.
    if unsafe { mprotect(address as *mut c_void, len as usize, prot) } != 0 {
        return Err(format!(
            "native: mprotect {address:#x}: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

fn write_words(address: u64, words: &[u32]) {
    for (i, w) in words.iter().enumerate() {
        // SAFETY: callers pass addresses inside currently writable owned pages.
        unsafe { ((address + 4 * i as u64) as *mut u32).write_unaligned(*w) };
    }
}

/// `stp x29, x30, [x18, #232]; ldr x30, =site; ldr x29, [x18, #exit]; br x29`
fn trap_stub(stub: u64, site: u64) {
    let exit_offset = std::mem::offset_of!(Ctx, exit) as u32;
    write_words(
        stub,
        &[
            0xa900_0000 | (29 << 15) | (30 << 10) | (18 << 5) | 29,
            0x5800_0000 | (3 << 5) | 30,
            0xf940_0000 | ((exit_offset / 8) << 10) | (18 << 5) | 29,
            0xd61f_0000 | (29 << 5),
        ],
    );
    // SAFETY: the 8-byte literal lies inside the 24-byte stub.
    unsafe { ((stub + 16) as *mut u64).write_unaligned(site) };
}

fn branch(from: u64, to: u64) -> Result<u32> {
    let delta = to.wrapping_sub(from) as i64;
    if !(-(128 << 20)..(128 << 20)).contains(&delta) {
        return Err(format!("native: branch {from:#x} -> {to:#x} out of range"));
    }
    Ok(0x1400_0000 | ((delta >> 2) as u32 & 0x03ff_ffff))
}

/// Guest PCs are word-aligned and well distributed; a multiplicative hash is enough.
#[derive(Default, Clone, Copy)]
struct PcHash;
impl std::hash::BuildHasher for PcHash {
    type Hasher = PcHasher;
    fn build_hasher(&self) -> PcHasher {
        PcHasher(0)
    }
}
struct PcHasher(u64);
impl std::hash::Hasher for PcHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
        }
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (v >> 2).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
}

struct Area {
    base: u64,
    size: u64,
    used: u64,
}

struct Mapping {
    address: u64,
    len: u64,
    region: (u64, usize, u32),
}

pub struct Native {
    _lock: MutexGuard<'static, ()>,
    ctx: Box<RefCell<Ctx>>,
    mappings: Vec<Mapping>,
    areas: RefCell<Vec<Area>>,
    resume: RefCell<HashMap<u64, u64, PcHash>>,
    layout: Vec<(u64, usize, u32)>,
    sites: Vec<(u64, scan::Why)>,
}

/// One run: the CPU-time timer and the signal context. Dropping it disarms both.
pub struct Session<'a> {
    native: &'a Native,
    timer: i32,
}

impl Native {
    pub fn new(image: &Image) -> Result<Self> {
        let lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        install_handlers()?;
        let layout = Memory::new(image)?.layout();
        let mut native = Self {
            _lock: lock,
            ctx: Box::new(RefCell::new(Ctx {
                cpu: Cpu::new(0, 0),
                host: [0; 24],
                exit: asm::sable_native_trap_exit as *const () as u64,
                target: 0,
                signal_pc: 0,
                signal_addr: 0,
                signal: 0,
                reason: 0,
                in_guest: 0,
                pending: 0,
                entered: 0,
                guest_ticks: 0,
                limit_ticks: 0,
                timer: 0,
                tid: 0,
                ranges_len: 0,
                ranges: [[0; 2]; MAX_RANGES],
            })),
            mappings: Vec::new(),
            areas: RefCell::new(Vec::new()),
            resume: RefCell::new(HashMap::default()),
            layout: layout.clone(),
            sites: Vec::new(),
        };
        let ranges: Vec<_> = image.code_ranges().collect();
        if ranges.len() > MAX_RANGES {
            return Err("native: too many executable ranges".into());
        }
        {
            let ctx = native.ctx.get_mut();
            ctx.ranges_len = ranges.len() as u64;
            for (slot, &(s, l)) in ctx.ranges.iter_mut().zip(&ranges) {
                *slot = [s, l];
            }
        }
        let mut pages: Vec<(u64, u64)> = Vec::new();
        for &(address, len, prot) in &layout {
            if prot & 6 == 6 {
                return Err(format!("native: W+X guest region at {address:#x} refused"));
            }
            let (start, end) = (round_down(address), round_up(address + len as u64));
            if pages.iter().any(|&(s, e)| start < e && s < end) {
                return Err(format!(
                    "native: guest region {address:#x} shares a {PAGE}-byte host page"
                ));
            }
            pages.push((start, end));
            map_fixed(start, end - start)?;
            native.mappings.push(Mapping {
                address: start,
                len: end - start,
                region: (address, len, prot),
            });
        }
        // Immutable bytes are copied once; writable bytes are copied per run.
        for segment in &image.segments {
            if segment.protection & 2 == 0 {
                // SAFETY: the segment's pages were just mapped RW above.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        segment.bytes.as_ptr(),
                        segment.address as *mut u8,
                        segment.bytes.len(),
                    );
                }
            }
        }
        let found = scan::scan(image)?;
        native.sites = found.sites;
        for &(start, len) in &ranges {
            let count = native
                .sites
                .iter()
                .filter(|(pc, _)| *pc >= start && *pc < start + len)
                .count() as u64;
            let size = round_up(count * (STUB + 8) + AREA_EXTRA);
            native.reserve_area(start, len, size, &pages)?;
        }
        for &(site, _) in &native.sites.clone() {
            let stub = native.allocate(site, STUB)?;
            trap_stub(stub, site);
            write_words(site, &[branch(site, stub)?]);
        }
        // The dealloc continuation returns to `ownership::RETURN`, a canonical
        // address the image may not cover. A trap stub there turns that `ret`
        // into an ordinary exit with PC = RETURN (no fault signal).
        let landing = round_down(RETURN);
        if pages
            .iter()
            .chain(
                native
                    .areas
                    .borrow()
                    .iter()
                    .map(|a| (a.base, a.base + a.size))
                    .collect::<Vec<_>>()
                    .iter(),
            )
            .any(|&(s, e)| landing < e && s < landing + PAGE)
        {
            return Err("native: dealloc return landing overlaps guest memory".into());
        }
        map_fixed(landing, PAGE)?;
        native.areas.borrow_mut().push(Area {
            base: landing,
            size: PAGE,
            used: PAGE,
        });
        trap_stub(RETURN, RETURN);
        for &(site, _) in &native.sites.clone() {
            if image.contains_pc(site + 4) {
                native.resume_stub(site + 4, false)?;
            }
        }
        for &(start, len, prot) in &native
            .mappings
            .iter()
            .map(|m| (m.address, m.len, m.region.2))
            .collect::<Vec<_>>()
        {
            if prot & 4 != 0 {
                asm::sync_icache(start, len);
            }
            protect(start, len, prot as i32 & 7)?;
        }
        for area in native.areas.borrow().iter() {
            asm::sync_icache(area.base, area.size);
            protect(area.base, area.size, PROT_READ | PROT_EXEC)?;
        }
        Ok(native)
    }

    /// Trap sites and why each was rewritten.
    pub fn sites(&self) -> &[(u64, scan::Why)] {
        &self.sites
    }

    fn reserve_area(&self, start: u64, len: u64, size: u64, pages: &[(u64, u64)]) -> Result<()> {
        let end = round_up(start + len);
        let mut candidates = vec![end, round_down(start).saturating_sub(size)];
        for step in 1..48u64 {
            candidates.push(end + step * (2 << 20));
            candidates.push(round_down(start).saturating_sub(size + step * (2 << 20)));
        }
        for base in candidates {
            let span = (base + size).max(start + len) - base.min(start);
            if base < 0x1_0000
                || span > REACH
                || pages.iter().any(|&(s, e)| base < e && s < base + size)
                || self
                    .areas
                    .borrow()
                    .iter()
                    .any(|a| base < a.base + a.size && a.base < base + size)
            {
                continue;
            }
            if map_fixed(base, size).is_ok() {
                self.areas.borrow_mut().push(Area {
                    base,
                    size,
                    used: 0,
                });
                return Ok(());
            }
        }
        Err(format!("native: no stub area within reach of {start:#x}"))
    }

    fn allocate(&self, near: u64, len: u64) -> Result<u64> {
        for area in self.areas.borrow_mut().iter_mut() {
            if area.used + len <= area.size
                && near.abs_diff(area.base) < REACH
                && near.abs_diff(area.base + area.size) < REACH
            {
                let at = area.base + area.used;
                area.used += len.next_multiple_of(8);
                return Ok(at);
            }
        }
        Err(format!("native: stub areas exhausted near {near:#x}"))
    }

    /// `ldr x30, [x18, #x30]; b target`, created once per resume target.
    fn resume_stub(&self, target: u64, live: bool) -> Result<u64> {
        if let Some(&stub) = self.resume.borrow().get(&target) {
            return Ok(stub);
        }
        let stub = self.allocate(target, 8)?;
        let page = round_down(stub);
        if live {
            protect(page, PAGE, PROT_READ | PROT_WRITE)?;
        }
        let x30 = (std::mem::offset_of!(Ctx, cpu) + 240) as u32;
        write_words(
            stub,
            &[
                0xf940_0000 | ((x30 / 8) << 10) | (18 << 5) | 30,
                branch(stub + 4, target)?,
            ],
        );
        if live {
            asm::sync_icache(stub, 8);
            protect(page, PAGE, PROT_READ | PROT_EXEC)?;
        }
        self.resume.borrow_mut().insert(target, stub);
        Ok(stub)
    }

    /// Arm the CPU-time limit and switch `memory` to the identity-mapped view.
    pub fn begin(&self, memory: &mut Memory, budget: u64) -> Result<Session<'_>> {
        if memory.layout() != self.layout {
            return Err("native memory layout mismatch".into());
        }
        for mapping in &self.mappings {
            let (address, len, prot) = mapping.region;
            if prot & 2 == 0 {
                continue;
            }
            let region = memory
                .regions
                .iter()
                .find(|r| r.address == address)
                .ok_or("native: region missing")?;
            // SAFETY: the RW mapping covers [mapping.address, +len) and the region.
            unsafe {
                std::ptr::write_bytes(mapping.address as *mut u8, 0, mapping.len as usize);
                std::ptr::copy_nonoverlapping(region.bytes.as_ptr(), address as *mut u8, len);
            }
        }
        memory.native_view = true;
        ensure_altstack()?;
        let mut ctx = self.ctx.borrow_mut();
        ctx.pending = 0;
        ctx.in_guest = 0;
        // SAFETY: gettid has no preconditions.
        ctx.tid = unsafe { syscall(178) } as u64;
        TID.set(ctx.tid);
        // SAFETY: one Native exists per process (LOCK); handlers read it only
        // on this thread while a session is active.
        unsafe { CURRENT = &mut *ctx };
        drop(ctx);
        let limit = budget.saturating_mul(NS_PER_INSTRUCTION).max(MIN_LIMIT_NS);
        let timer = create_timer(self.ctx.borrow().tid as i32)?;
        {
            let mut ctx = self.ctx.borrow_mut();
            ctx.guest_ticks = 0;
            ctx.limit_ticks = (u128::from(limit) * u128::from(counter_frequency()) / 1_000_000_000)
                .min(u128::from(u64::MAX)) as u64;
            ctx.timer = timer as u64;
        }
        set_timer(timer, limit)?;
        Ok(Session {
            native: self,
            timer,
        })
    }

    pub(crate) fn execute_until(
        &self,
        cpu: &mut Cpu,
        image: &Image,
        memory: &mut Memory,
        return_pc: Option<u64>,
    ) -> Result<bool> {
        if !memory.native_view {
            return Err("native: memory is not attached".into());
        }
        loop {
            if return_pc == Some(cpu.pc) {
                return Ok(false);
            }
            let ctx = self.ctx.as_ptr();
            // SAFETY: the signal handler may set `pending` on this thread.
            if unsafe { read_volatile(addr_of!((*ctx).pending)) } != 0 {
                self.recheck_budget()?;
            }
            if !image.contains_pc(cpu.pc) {
                return Err(format!("PC outside __text: {:#x}", cpu.pc));
            }
            let stub = self.resume_stub(cpu.pc, true)?;
            // SAFETY: ctx is pinned in a Box; the trampolines save and restore all
            // host callee-saved state and FPCR; guest code only touches guest
            // mappings (or faults into the signal path, which returns here).
            let reason = unsafe {
                (*ctx).cpu.clone_from(cpu);
                write_volatile(addr_of_mut!((*ctx).reason), REASON_TRAP);
                asm::sable_native_enter(ctx, stub);
                cpu.clone_from(&(*ctx).cpu);
                read_volatile(addr_of!((*ctx).reason))
            };
            match reason {
                REASON_TRAP => {
                    if return_pc == Some(cpu.pc) {
                        return Ok(false);
                    }
                    if crate::engine::step_memory(cpu, image, memory)? {
                        return Ok(true);
                    }
                }
                REASON_PREEMPT => self.recheck_budget()?,
                _ => {
                    if return_pc == Some(cpu.pc) {
                        return Ok(false);
                    }
                    // SAFETY: written by the handler before redirecting.
                    let (signal, address) = unsafe { ((*ctx).signal, (*ctx).signal_addr) };
                    return Err(format!(
                        "guest memory/SP fault at PC {:#x}: native signal {signal}, address {address:#x}",
                        cpu.pc
                    ));
                }
            }
        }
    }
}

impl Native {
    /// The CPU-time timer also counts Sable's own service time. When it fires,
    /// bill only the counter ticks measured inside guest code; if the guest is
    /// still under its limit, re-arm for the remainder and continue.
    fn recheck_budget(&self) -> Result<()> {
        let mut ctx = self.ctx.borrow_mut();
        if ctx.guest_ticks >= ctx.limit_ticks {
            return Err(budget_error());
        }
        let left = u128::from(ctx.limit_ticks - ctx.guest_ticks) * 1_000_000_000
            / u128::from(counter_frequency());
        ctx.pending = 0;
        set_timer(ctx.timer as i32, (left as u64).max(1_000_000))
    }
}

fn counter_frequency() -> u64 {
    let f: u64;
    // SAFETY: CNTFRQ_EL0 is readable at EL0 on Linux.
    unsafe { core::arch::asm!("mrs {}, cntfrq_el0", out(reg) f) };
    f.max(1)
}

fn budget_error() -> String {
    "instruction budget exhausted (native: thread CPU-time limit)".into()
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        // SAFETY: deleting our own timer; clearing the handler context.
        unsafe {
            syscall(111, self.timer as i64);
            CURRENT = std::ptr::null_mut();
        }
        let _ = self.native;
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        // SAFETY: unique owner of these mappings; no session outlives &self.
        unsafe {
            for m in &self.mappings {
                munmap(m.address as *mut c_void, m.len as usize);
            }
            for a in self.areas.borrow().iter() {
                munmap(a.base as *mut c_void, a.size as usize);
            }
        }
    }
}

/// Copy the identity-mapped writable regions back into `memory`'s own buffers.
pub(crate) fn leave(memory: &mut Memory) {
    if !memory.native_view {
        return;
    }
    for region in &mut memory.regions {
        if region.protection & 2 != 0 {
            let bytes = std::sync::Arc::make_mut(&mut region.bytes);
            // SAFETY: the session's mapping is still live (finish runs before
            // the session guard drops) and covers the region.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    region.address as *const u8,
                    bytes.as_mut_ptr(),
                    bytes.len(),
                )
            };
        }
    }
    memory.native_view = false;
}

fn create_timer(tid: i32) -> Result<i32> {
    // Kernel sigevent: value, signo, notify, then the thread id.
    let mut event = [0u8; 64];
    event[8..12].copy_from_slice(&TIMER_SIGNAL.to_le_bytes());
    event[12..16].copy_from_slice(&4i32.to_le_bytes()); // SIGEV_THREAD_ID
    event[16..20].copy_from_slice(&tid.to_le_bytes());
    let mut timer: i32 = 0;
    // SAFETY: CLOCK_THREAD_CPUTIME_ID (3); the kernel writes the id.
    if unsafe { syscall(107, 3i64, event.as_ptr(), &mut timer as *mut i32) } != 0 {
        return Err(format!(
            "native: timer_create: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(timer)
}

/// Fire after `ns` of thread CPU time, then every millisecond until the guest
/// is caught in its own code (a tick that lands in host code only marks
/// `pending`).
fn set_timer(timer: i32, ns: u64) -> Result<()> {
    let spec: [i64; 4] = [
        0,
        1_000_000,
        (ns / 1_000_000_000) as i64,
        (ns % 1_000_000_000) as i64,
    ];
    // SAFETY: valid itimerspec; old value not requested.
    if unsafe { syscall(110, timer as i64, 0i64, spec.as_ptr(), 0usize) } != 0 {
        return Err(format!(
            "native: timer_settime: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

thread_local! {
    static ALTSTACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// This thread's id, cached so the signal handler needs no syscall.
    static TID: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn ensure_altstack() -> Result<()> {
    if ALTSTACK.get() {
        return Ok(());
    }
    let size = 256 * 1024;
    let stack = Box::leak(vec![0u8; size].into_boxed_slice());
    let ss = AltStack {
        sp: stack.as_mut_ptr().cast(),
        flags: 0,
        size,
    };
    // SAFETY: the leaked stack lives for the rest of the thread.
    if unsafe { sigaltstack(&ss, std::ptr::null_mut()) } != 0 {
        return Err("native: sigaltstack failed".into());
    }
    ALTSTACK.set(true);
    Ok(())
}

fn install_handlers() -> Result<()> {
    let mut failed = false;
    INSTALL.call_once(|| {
        for sig in FAULT_SIGNALS.into_iter().chain([TIMER_SIGNAL]) {
            let mut act = [0u8; SIGACTION_SIZE];
            act[..8].copy_from_slice(&(handler as *const () as usize).to_le_bytes());
            // sa_mask (8..136) empty; sa_flags at 136.
            act[136..140].copy_from_slice(&(SA_SIGINFO | SA_ONSTACK | SA_RESTART).to_le_bytes());
            // SAFETY: valid glibc/musl struct sigaction images; OLD written once.
            unsafe {
                let old = addr_of_mut!(OLD[sig as usize]).cast::<u8>();
                if sigaction(sig, act.as_ptr(), old) != 0 {
                    failed = true;
                }
            }
        }
    });
    if failed {
        return Err("native: sigaction failed".into());
    }
    Ok(())
}

fn in_ranges(ctx: *const Ctx, pc: u64) -> bool {
    // SAFETY: ranges are written before CURRENT is published and never change
    // while a session is active.
    let (n, ranges) = unsafe { ((*ctx).ranges_len as usize, &(*ctx).ranges) };
    ranges[..n].iter().any(|&[s, l]| pc >= s && pc < s + l)
}

extern "C" fn handler(sig: i32, info: *mut u8, uc: *mut u8) {
    // SAFETY: called by the kernel with valid siginfo/ucontext pointers;
    // CURRENT is only non-null while a session is active.
    unsafe {
        let ctx = CURRENT;
        // A const-initialized thread-local is a plain TLS load: signal safe.
        let ours = !ctx.is_null() && TID.get() == (*ctx).tid;
        let pc_slot = uc.add(UC_PC).cast::<u64>();
        let pc = pc_slot.read();
        let guest = ours && read_volatile(addr_of!((*ctx).in_guest)) == 1;
        let redirect = |reason: u64| {
            write_volatile(addr_of_mut!((*ctx).signal_pc), pc);
            write_volatile(addr_of_mut!((*ctx).signal), sig as u64);
            write_volatile(
                addr_of_mut!((*ctx).signal_addr),
                info.add(16).cast::<u64>().read(),
            );
            write_volatile(addr_of_mut!((*ctx).reason), reason);
            uc.add(UC_REGS + 18 * 8).cast::<u64>().write(ctx as u64);
            pc_slot.write(asm::sable_native_signal_exit as *const () as u64);
        };
        if sig == TIMER_SIGNAL {
            if !ours {
                return;
            }
            if guest && in_ranges(ctx, pc) {
                redirect(REASON_PREEMPT);
            } else {
                write_volatile(addr_of_mut!((*ctx).pending), 1);
            }
            return;
        }
        // A fault inside guest code, or an instruction fetch from a sentinel or
        // unmapped address the guest branched to.
        if guest {
            redirect(REASON_FAULT);
            return;
        }
        chain(sig, info, uc);
    }
}

unsafe fn chain(sig: i32, info: *mut u8, uc: *mut u8) {
    // SAFETY: OLD holds the action that was installed before ours.
    unsafe {
        let old = addr_of!(OLD[sig as usize]).cast::<u8>();
        let action = old.cast::<usize>().read();
        let flags = old.add(136).cast::<i32>().read();
        if action > 1 {
            if flags & SA_SIGINFO != 0 {
                let f: extern "C" fn(i32, *mut u8, *mut u8) = std::mem::transmute(action);
                f(sig, info, uc);
            } else {
                let f: extern "C" fn(i32) = std::mem::transmute(action);
                f(sig);
            }
            return;
        }
        // SIG_DFL (or SIG_IGN for a synchronous fault): restore the default and
        // return, so the instruction faults again and the process dies normally.
        let act = [0u8; SIGACTION_SIZE];
        sigaction(sig, act.as_ptr(), std::ptr::null_mut());
    }
}
