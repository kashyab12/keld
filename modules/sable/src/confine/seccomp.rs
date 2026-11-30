//! Seccomp: which Linux syscalls an engine process may make, by number and
//! argument.
//!
//! A real-runtime (`sable sim`) process keeps one instruction-pointer test:
//! a syscall issued from outside the host's executable mappings is a guest
//! Darwin call and traps to Sable (SIGSYS). Everything else, including guest
//! code that branches into glibc's `syscall`, meets the allowlist below. A
//! call the allowlist refuses traps too; `denied` turns it into EPERM with a
//! log line. The profile engines (`sable run`) use the same allowlist minus
//! what only the real runtime needs, and keep their exit-159 handler.
//!
//! The lists come from tracing the real-runtime corpus, the input and zygote
//! tests and the FirstFrame profile (docs/security.md has the method and the
//! reason for every entry).

use super::bpf::{self, Asm, Label};

const AUDIT_ARCH_AARCH64: u32 = 0xc000_00b7;
const AUDIT_ARCH_X86_64: u32 = 0xc000_003e;
/// This host's audit architecture.
const AUDIT_ARCH: u32 = if cfg!(target_arch = "x86_64") {
    AUDIT_ARCH_X86_64
} else {
    AUDIT_ARCH_AARCH64
};

/// One argument test on the low 32 bits: `(arg & mask) == value`, and
/// optionally the high 32 bits zero.
#[derive(Clone, Copy, Debug)]
pub struct Check {
    pub arg: u8,
    pub mask: u32,
    pub value: u32,
    pub hi_zero: bool,
}

pub const fn eq(arg: u8, value: u32) -> Check {
    Check {
        arg,
        mask: u32::MAX,
        value,
        hi_zero: false,
    }
}
pub const fn bits_clear(arg: u8, mask: u32) -> Check {
    Check {
        arg,
        mask,
        value: 0,
        hi_zero: false,
    }
}
pub const fn eq64(arg: u8, value: u32) -> Check {
    Check {
        arg,
        mask: u32::MAX,
        value,
        hi_zero: true,
    }
}

#[derive(Clone, Debug)]
pub enum Rule {
    Allow,
    /// Fail with this errno without running (glibc then falls back).
    Errno(u16),
    /// Allowed when every check of any one alternative holds.
    Any(Vec<Vec<Check>>),
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub nr: u32,
    pub name: &'static str,
    pub rule: Rule,
}

#[derive(Clone, Debug, Default)]
pub struct Policy {
    pub entries: Vec<Entry>,
    /// Real runtime: syscalls from outside these ranges are guest calls.
    pub host_ranges: Option<Vec<(u64, u64)>>,
}

impl Policy {
    pub fn get(&self, nr: u32) -> Option<&Entry> {
        self.entries.iter().find(|e| e.nr == nr)
    }
    pub fn remove(&mut self, nr: u32) {
        self.entries.retain(|e| e.nr != nr);
    }
    pub fn set(&mut self, nr: u32, name: &'static str, rule: Rule) {
        self.remove(nr);
        self.entries.push(Entry { nr, name, rule });
    }
}

/// Split ranges at 4 GiB boundaries so each piece shares its high word.
fn split(ranges: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    for &(a, b) in ranges {
        let mut s = a;
        while s < b {
            let e = b.min(((s >> 32) + 1) << 32);
            out.push((s, e));
            s = e;
        }
    }
    out
}

/// The filter program. Denied host calls get `deny` (RET_TRAP: the SIGSYS
/// handler reports them).
pub fn program(p: &Policy, deny: u32) -> Result<Vec<bpf::Insn>, String> {
    let mut a = Asm::new();
    let arch_ok = a.label();
    a.ld(bpf::ARCH);
    a.jeq(AUDIT_ARCH, Some(arch_ok), None);
    a.ret(bpf::RET_KILL_PROCESS);
    a.bind(arch_ok);
    if cfg!(target_arch = "x86_64") {
        // the x32 ABI shares the architecture value; its numbers have bit 30
        let native = a.label();
        a.ld(bpf::NR);
        a.jge(0x4000_0000, None, Some(native));
        a.ret(bpf::RET_KILL_PROCESS);
        a.bind(native);
    }
    if let Some(ranges) = &p.host_ranges {
        let host = a.label();
        for (s, e) in split(ranges) {
            let next = a.label();
            let hi = (s >> 32) as u32;
            a.ld(bpf::IP_HI);
            a.jeq(hi, None, Some(next));
            a.ld(bpf::IP_LO);
            a.jge(s as u32, None, Some(next));
            if (e >> 32) as u32 == hi {
                a.jge(e as u32, Some(next), None);
            }
            a.ja(host);
            a.bind(next);
        }
        a.ret(bpf::RET_TRAP);
        a.bind(host);
    }
    a.ld(bpf::NR);
    // a binary search on the number (the cost of a host call is log2 of the
    // list, not its length), then each entry's action
    let mut sorted: Vec<&Entry> = p.entries.iter().collect();
    sorted.sort_by_key(|e| e.nr);
    sorted.dedup_by_key(|e| e.nr);
    let mut blocks: Vec<(Label, &Vec<Vec<Check>>)> = Vec::new();
    tree(&mut a, &sorted, deny, &mut blocks);
    for (l, alts) in blocks {
        a.bind(l);
        for alt in alts {
            let next = a.label();
            for c in alt {
                a.ld(bpf::arg_lo(c.arg));
                if c.mask != u32::MAX {
                    a.and(c.mask);
                }
                a.jeq(c.value, None, Some(next));
                if c.hi_zero {
                    a.ld(bpf::arg_hi(c.arg));
                    a.jeq(0, None, Some(next));
                }
            }
            a.ret(bpf::RET_ALLOW);
            a.bind(next);
        }
        a.ret(deny);
    }
    a.finish()
}

/// Dispatch on the number in A over `es` (sorted): split while more than
/// four remain, then compare in a short chain.
fn tree<'a>(
    a: &mut Asm,
    es: &[&'a Entry],
    deny: u32,
    blocks: &mut Vec<(Label, &'a Vec<Vec<Check>>)>,
) {
    if es.len() > 4 {
        let mid = es.len() / 2;
        let left = a.label();
        let right = a.label();
        let to_left = a.label();
        a.jge(es[mid].nr, None, Some(to_left));
        a.ja(right);
        a.bind(to_left);
        a.ja(left);
        a.bind(left);
        tree(a, &es[..mid], deny, blocks);
        a.bind(right);
        tree(a, &es[mid..], deny, blocks);
        return;
    }
    for e in es {
        let skip = a.label();
        a.jeq(e.nr, None, Some(skip));
        match &e.rule {
            Rule::Allow => a.ret(bpf::RET_ALLOW),
            Rule::Errno(n) => a.ret(bpf::RET_ERRNO | u32::from(*n)),
            Rule::Any(alts) => {
                let l = a.label();
                a.ja(l);
                blocks.push((l, alts));
            }
        }
        a.bind(skip);
    }
    a.ret(deny);
}

#[repr(C)]
struct Prog {
    len: u16,
    filter: *const bpf::Insn,
}

unsafe extern "C" {
    fn syscall(n: i64, ...) -> i64;
    fn prctl(option: i32, ...) -> i32;
}

/// Install on every thread of the process (TSYNC). Filters only stack: a
/// later one can narrow, never widen.
pub fn install(prog: &[bpf::Insn]) -> Result<(), String> {
    let p = Prog {
        len: prog.len() as u16,
        filter: prog.as_ptr(),
    };
    unsafe {
        if prctl(38, 1u64, 0u64, 0u64, 0u64) != 0 {
            return Err("PR_SET_NO_NEW_PRIVS failed".into());
        }
        // SECCOMP_SET_MODE_FILTER, SECCOMP_FILTER_FLAG_TSYNC
        let nr = super::nr::num("seccomp").unwrap_or(277) as i64;
        let r = syscall(nr, 1u64, 1u64, &p as *const Prog);
        if r != 0 {
            return Err(format!(
                "seccomp: {} (thread {r} could not be synchronised)",
                std::io::Error::last_os_error()
            ));
        }
    }
    Ok(())
}

#[cfg(all(test, target_arch = "aarch64"))]
mod tests {
    use super::super::policy::{self, CLONE_FORK_FLAGS, CLONE_THREAD_FLAGS, Network, Role};
    use super::*;

    fn data(nr: u32, ip: u64, args: [u64; 6]) -> [u8; 64] {
        let mut d = [0u8; 64];
        d[0..4].copy_from_slice(&nr.to_le_bytes());
        d[4..8].copy_from_slice(&AUDIT_ARCH.to_le_bytes());
        d[8..16].copy_from_slice(&ip.to_le_bytes());
        for (i, a) in args.iter().enumerate() {
            d[16 + 8 * i..24 + 8 * i].copy_from_slice(&a.to_le_bytes());
        }
        d
    }

    const HOST: u64 = 0xffff_8000_1000;

    fn prog(role: Role, net: Network) -> Vec<bpf::Insn> {
        let mut p = policy::policy(role, net);
        p.host_ranges = Some(vec![
            (0xaaaa_0000_0000, 0xaaaa_0010_0000),
            (HOST, HOST + 0x10_0000),
        ]);
        program(&p, bpf::RET_TRAP).unwrap()
    }

    #[test]
    fn guest_calls_trap_and_host_calls_meet_the_allowlist() {
        let p = prog(Role::Sim, Network::Off);
        let run = |nr, ip, a| bpf::run(&p, &data(nr, ip, a));
        // any number from guest code traps to Sable
        assert_eq!(run(56, 0x1_0000_4000, [0; 6]), bpf::RET_TRAP);
        assert_eq!(run(221, 0x1_0000_4000, [0; 6]), bpf::RET_TRAP);
        // host code: allowed, refused, argument checks
        assert_eq!(run(98, HOST + 8, [0; 6]), bpf::RET_ALLOW);
        assert_eq!(run(221, HOST + 8, [0; 6]), bpf::RET_TRAP); // execve
        assert_eq!(run(117, HOST + 8, [0; 6]), bpf::RET_TRAP); // ptrace
        assert_eq!(run(222, HOST, [0, 4096, 3, 0x22, 0, 0]), bpf::RET_ALLOW);
        assert_eq!(run(222, HOST, [0, 4096, 5, 2, 3, 0]), bpf::RET_ALLOW);
        assert_eq!(run(222, HOST, [0, 4096, 7, 0x22, 0, 0]), bpf::RET_TRAP); // W+X
        assert_eq!(run(226, HOST, [0, 4096, 6, 0, 0, 0]), bpf::RET_TRAP);
        assert_eq!(run(198, HOST, [1, 1, 0, 0, 0, 0]), bpf::RET_ALLOW); // AF_UNIX
        assert_eq!(run(198, HOST, [2, 1, 0, 0, 0, 0]), bpf::RET_TRAP); // AF_INET, network off
        assert_eq!(run(198, HOST, [16, 3, 0, 0, 0, 0]), bpf::RET_TRAP); // AF_NETLINK
        assert_eq!(
            run(220, HOST, [CLONE_THREAD_FLAGS as u64, 0, 0, 0, 0, 0]),
            bpf::RET_ALLOW
        );
        assert_eq!(
            run(220, HOST, [CLONE_FORK_FLAGS as u64, 0, 0, 0, 0, 0]),
            bpf::RET_TRAP
        );
        // namespace flags on top of thread flags: refused
        assert_eq!(
            run(
                220,
                HOST,
                [(CLONE_THREAD_FLAGS | 0x1000_0000) as u64, 0, 0, 0, 0, 0]
            ),
            bpf::RET_TRAP
        );
        assert_eq!(run(435, HOST, [0; 6]), bpf::RET_ERRNO | 38); // clone3: ENOSYS
        assert_eq!(run(29, HOST, [2, 0x5401, 0, 0, 0, 0]), bpf::RET_ALLOW); // TCGETS
        assert_eq!(run(29, HOST, [2, 0x5412, 0, 0, 0, 0]), bpf::RET_TRAP); // TIOCSTI
        assert_eq!(run(261, HOST, [0, 7, 0, 0, 0, 0]), bpf::RET_ALLOW); // get rlimit
        assert_eq!(run(261, HOST, [0, 7, 0x1000, 0, 0, 0]), bpf::RET_TRAP); // set rlimit
        assert_eq!(run(167, HOST, [15, 0, 0, 0, 0, 0]), bpf::RET_ALLOW); // PR_SET_NAME
        assert_eq!(run(167, HOST, [4, 1, 0, 0, 0, 0]), bpf::RET_TRAP); // PR_SET_DUMPABLE
        assert_eq!(run(277, HOST, [1, 0, 0, 0, 0, 0]), bpf::RET_TRAP); // seccomp
    }

    #[test]
    fn the_template_may_fork_and_narrow_and_ip_follows_the_network_policy() {
        let p = prog(Role::Template, Network::Loopback);
        let run = |nr, a| bpf::run(&p, &data(nr, HOST, a));
        assert_eq!(
            run(220, [CLONE_FORK_FLAGS as u64, 0, 0, 0, 0, 0]),
            bpf::RET_ALLOW
        );
        assert_eq!(run(277, [1, 1, 0, 0, 0, 0]), bpf::RET_ALLOW);
        assert_eq!(run(277, [3, 0, 0, 0, 0, 0]), bpf::RET_TRAP); // not SET_MODE_FILTER
        assert_eq!(run(198, [2, 1, 0, 0, 0, 0]), bpf::RET_ALLOW);
        assert_eq!(run(198, [10, 1, 0, 0, 0, 0]), bpf::RET_ALLOW);
        assert_eq!(run(198, [17, 3, 0, 0, 0, 0]), bpf::RET_TRAP); // AF_PACKET
    }

    #[test]
    fn the_profile_engines_get_less_and_the_wrong_arch_is_killed() {
        let p = program(&policy::profile(), bpf::RET_TRAP).unwrap();
        let run = |nr, a| bpf::run(&p, &data(nr, HOST, a));
        assert_eq!(run(64, [1, 0, 0, 0, 0, 0]), bpf::RET_ALLOW);
        for nr in [198, 34, 221, 117, 220, 129, 173] {
            assert_eq!(run(nr, [0; 6]), bpf::RET_TRAP, "syscall {nr}");
        }
        let mut d = data(64, HOST, [0; 6]);
        d[4..8].copy_from_slice(&AUDIT_ARCH_X86_64.to_le_bytes());
        assert_eq!(bpf::run(&p, &d), bpf::RET_KILL_PROCESS);
    }

    #[test]
    fn ranges_split_at_4_gib() {
        assert_eq!(
            split(&[(0xffff_f000, 0x1_0000_1000)]),
            vec![(0xffff_f000, 0x1_0000_0000), (0x1_0000_0000, 0x1_0000_1000)]
        );
    }
}
