//! Freestanding Darwin Mach-O fixtures (no dyld, TLS or ObjC) through xjit:
//! segments and the stack are mapped at their guest addresses, and the
//! `svc #0x80` calls those fixtures make (exit, write) are served here.
use super::{Exit, Jit, Options, State};
use crate::{
    macho::Image,
    memory::{STACK_BASE, STACK_SIZE},
};

struct Mapping(Vec<(u64, usize)>);
impl Drop for Mapping {
    fn drop(&mut self) {
        for &(a, l) in &self.0 {
            // SAFETY: our own fixed mappings.
            super::unmap(a, l);
        }
    }
}

fn map(m: &mut Mapping, addr: u64, len: usize) -> Result<(), String> {
    let start = addr & !0xfff;
    let end = (addr + len as u64 + 0xfff) & !0xfff;
    let p = super::map_anon(start, (end - start) as usize, 0x22 | 0x10_0000) as *mut u8;
    if p as u64 != start {
        return Err(format!("xjit: cannot map guest {start:#x}"));
    }
    m.0.push((start, (end - start) as usize));
    Ok(())
}

/// Run the image; returns (exit status, stdout).
pub fn run(image: &Image, budget: u64) -> Result<(u8, Vec<u8>, String), String> {
    if image.startup.is_some() || image.objc.is_some() || !image.tls.is_empty() {
        return Err("xjit runs only freestanding Mach-O fixtures (no startup/ObjC/TLS)".into());
    }
    let mut m = Mapping(Vec::new());
    for s in &image.segments {
        map(&mut m, s.address, s.bytes.len())?;
        // SAFETY: just mapped.
        unsafe {
            std::ptr::copy_nonoverlapping(s.bytes.as_ptr(), s.address as *mut u8, s.bytes.len())
        };
    }
    map(&mut m, STACK_BASE, STACK_SIZE)?;
    let jit = Jit::new(Options {
        count: true,
        identity: true,
        ..Options::from_env()
    })?;
    // the code cache exists: confine the process before guest code runs
    // (confine/profile.rs; nothing may become executable from here on)
    if std::env::var("SABLE_SECCOMP").as_deref() != Ok("off") {
        crate::confine::profile::install(None)?;
    }
    let mut st = State {
        pc: image.entry,
        sp: STACK_BASE + STACK_SIZE as u64,
        remaining: budget,
        ..State::default()
    };
    let mut out = Vec::new();
    let mut syscalls = 0u64;
    loop {
        match jit.run(&mut st)? {
            Exit::Svc(_) => {
                syscalls += 1;
                let nr = st.x[16];
                match nr {
                    1 => {
                        let summary = format!(
                            "instructions={} syscalls={} exit={} x9={}",
                            budget - st.remaining,
                            syscalls,
                            st.x[0] as u8,
                            st.x[9]
                        );
                        return Ok((st.x[0] as u8, out, summary));
                    }
                    4 => {
                        let (fd, buf, len) = (st.x[0], st.x[1], st.x[2] as usize);
                        if fd != 1 && fd != 2 || len > 1 << 20 {
                            return Err(format!("unsupported guest write fd {fd}"));
                        }
                        // SAFETY: guest buffer in our mappings (a bad one faults).
                        out.extend_from_slice(unsafe {
                            std::slice::from_raw_parts(buf as *const u8, len)
                        });
                        st.x[0] = len as u64;
                        let n = st.nzcv() & !(1 << 29);
                        st.set_nzcv(n);
                    }
                    n => return Err(format!("unsupported Darwin syscall {n}")),
                }
            }
            Exit::Budget => return Err("instruction budget exhausted".into()),
            other => return Err(format!("xjit stopped: {other:?} at {:#x}", st.pc)),
        }
    }
}
