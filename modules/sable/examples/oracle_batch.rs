//! Test-only binary protocol. No oracle dependency is linked into Sable.
use sable::{
    engine::{Cpu, step_memory},
    macho::{Image, Segment},
    memory::{Memory, STACK_BASE},
};
use std::io::{self, Read};

fn take<'a>(input: &mut &'a [u8], size: usize) -> &'a [u8] {
    let (head, tail) = input
        .split_at_checked(size)
        .expect("truncated oracle input");
    *input = tail;
    head
}
fn u32in(input: &mut &[u8]) -> u32 {
    u32::from_le_bytes(take(input, 4).try_into().unwrap())
}
fn u64in(input: &mut &[u8]) -> u64 {
    u64::from_le_bytes(take(input, 8).try_into().unwrap())
}
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(s, "{b:02x}").unwrap();
    }
    s
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    let jit = mode == "jit";
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let xjit = match mode.as_str() {
        "xjit" | "xjit-exit" | "xjit-interp" => {
            let mut o = sable::xjit::Options {
                count: true,
                ..Default::default()
            };
            o.chain = mode != "xjit-exit";
            o.interp_all = mode == "xjit-interp";
            Some(sable::xjit::Jit::new(o).unwrap())
        }
        _ => None,
    };
    let mut input = Vec::new();
    io::stdin()
        .take(1024 * 1024 * 1024)
        .read_to_end(&mut input)
        .unwrap();
    let mut input = input.as_slice();
    assert_eq!(take(&mut input, 8), b"SABLE002");
    let cases = u32in(&mut input);
    assert!(cases <= 100_000);
    for id in 0..cases {
        let count = u32in(&mut input) as usize;
        assert!((1..=4096).contains(&count));
        let mut cpu = Cpu::new(0x1000, 10000);
        for x in &mut cpu.x {
            *x = u64in(&mut input);
        }
        cpu.sp = u64in(&mut input);
        cpu.nzcv = u64in(&mut input);
        for v in &mut cpu.v {
            *v = u128::from_le_bytes(take(&mut input, 16).try_into().unwrap());
        }
        cpu.fpcr = u64in(&mut input);
        cpu.fpsr = u64in(&mut input);
        let code = take(&mut input, count * 4).to_vec();
        let data = take(&mut input, 512).to_vec();
        let stack = take(&mut input, 4096);
        let image = Image {
            segments: vec![
                Segment {
                    address: 0x1000,
                    bytes: code.into(),
                    protection: 5,
                },
                Segment {
                    address: 0x20000,
                    bytes: data.into(),
                    protection: 3,
                },
            ],
            entry: 0x1000,
            text: (0x1000, (count * 4) as u64),
            extra_text: Vec::new(),
            platform: 7,
            tls: Vec::new(),
            objc: None,
            startup: None,
        };
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        if let Some(x) = &xjit {
            xjit_case(x, &mut cpu, &image, stack, id);
            continue;
        }
        let mut memory = Memory::new(&image).unwrap();
        memory.write(STACK_BASE, stack).unwrap();
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        let result = if jit {
            sable::jit::Compiled::new(&image)
                .and_then(|c| c.execute_memory(&mut cpu, &image, &mut memory))
        } else {
            until_svc(&mut cpu, &image, &mut memory)
        };
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        let result = if jit {
            Err("JIT requires x86_64 Linux".into())
        } else {
            until_svc(&mut cpu, &image, &mut memory)
        };
        match result {
            Ok(()) => println!(
                "{{\"id\":{id},\"x\":{:?},\"sp\":{},\"nzcv\":{},\"v\":\"{}\",\"fpcr\":{},\"fpsr\":{},\"pc\":{},\"instructions\":{},\"data\":\"{}\",\"stack\":\"{}\"}}",
                cpu.x,
                cpu.sp,
                cpu.nzcv,
                hex(&cpu
                    .v
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect::<Vec<_>>()),
                cpu.fpcr,
                cpu.fpsr,
                cpu.pc,
                10000 - cpu.remaining,
                hex(memory.read(0x20000, 512).unwrap()),
                hex(memory.read(STACK_BASE, 4096).unwrap())
            ),
            Err(e) => println!("{{\"id\":{id},\"error\":{e:?}}}"),
        }
    }
    assert!(input.is_empty());
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn xjit_case(x: &sable::xjit::Jit, cpu: &mut Cpu, image: &Image, stack: &[u8], id: u32) {
    use sable::xjit::{Exit, Flat, State};
    let mut flat = Flat::reserve(1 << 32).unwrap();
    for seg in &image.segments {
        flat.map(seg.address, 0x10000.max(seg.bytes.len())).unwrap();
        flat.write(seg.address, &seg.bytes);
    }
    flat.map(STACK_BASE, 1024 * 1024).unwrap();
    flat.write(STACK_BASE, stack);
    x.reset();
    let mut st = State::from_cpu(cpu);
    st.mem_base = flat.base as u64;
    let result = x.run(&mut st);
    st.to_cpu(cpu);
    match result {
        Ok(Exit::Svc(_)) => println!(
            "{{\"id\":{id},\"x\":{:?},\"sp\":{},\"nzcv\":{},\"v\":\"{}\",\"fpcr\":{},\"fpsr\":{},\"pc\":{},\"instructions\":{},\"data\":\"{}\",\"stack\":\"{}\"}}",
            cpu.x,
            cpu.sp,
            cpu.nzcv,
            hex(&cpu
                .v
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect::<Vec<_>>()),
            cpu.fpcr,
            cpu.fpsr,
            cpu.pc,
            10000 - cpu.remaining,
            hex(flat.read(0x20000, 512)),
            hex(flat.read(STACK_BASE, 4096))
        ),
        other => println!("{{\"id\":{id},\"error\":\"{other:?} at {:#x}\"}}", cpu.pc),
    }
}

fn until_svc(cpu: &mut Cpu, image: &Image, memory: &mut Memory) -> sable::Result<()> {
    while !step_memory(cpu, image, memory)? {}
    Ok(())
}
