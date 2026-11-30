use sable::{
    Result,
    engine::{Engine, Prepared, run},
    macho::Image,
};
use std::{io::Write, time::Instant};

mod extensions;

fn main() {
    // Device, app, daemon and agent commands live in the product layer
    // (modules/sabled); engine commands (inspect, run FILE ENGINE, bench, sim)
    // stay here unchanged.
    let all: Vec<String> = std::env::args().collect();
    sabled::ext::register(extensions::all());
    if sabled::cli::is_product(&all) {
        std::process::exit(sabled::cli::dispatch(&all));
    }
    match execute() {
        Ok(code) => std::process::exit(code as i32),
        Err(e) => {
            eprintln!("sable: {e}");
            std::process::exit(125);
        }
    }
}

fn execute() -> Result<u8> {
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    {
        let all: Vec<String> = std::env::args().collect();
        if all.get(1).map(String::as_str) == Some("sim") {
            std::process::exit(sable::darwin::main(&all[2..]));
        }
    }
    {
        let all: Vec<String> = std::env::args().collect();
        if all.get(1).map(String::as_str) == Some("xjit") {
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            {
                let path = all.get(2).ok_or("usage: sable xjit FILE.elf [ARGS...]")?;
                std::process::exit(sable::xjit::linux::run(path, &all[2..])?);
            }
            #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
            return Err("sable xjit requires an x86-64 Linux host".into());
        }
    }
    let mut args: Vec<String> = Vec::new();
    let mut libraries = Vec::new();
    let mut main_entry = false;
    let (mut plist, mut input, mut frames) = (None, None, None);
    let (mut ring, mut notify, mut slots, mut sha_every) = (None, None, 4u32, 0u32);
    let mut raw = std::env::args();
    while let Some(arg) = raw.next() {
        if matches!(
            arg.as_str(),
            "--frame-ring" | "--frame-notify" | "--frame-slots" | "--frame-sha-every"
        ) {
            let value = raw.next().ok_or(format!("{arg} requires a value"))?;
            let number = || value.parse::<u32>().map_err(|e| format!("{arg}: {e}"));
            match arg.as_str() {
                "--frame-ring" => ring = Some(value.clone()),
                "--frame-notify" => notify = Some(value.clone()),
                "--frame-slots" => slots = number()?,
                _ => sha_every = number()?,
            }
        } else if matches!(arg.as_str(), "--info-plist" | "--input" | "--frames") {
            let value = raw.next().ok_or(format!("{arg} requires a path"))?;
            match arg.as_str() {
                "--info-plist" => plist = Some(value),
                "--input" => input = Some(value),
                _ => frames = Some(value),
            }
        } else if arg == "--main" {
            main_entry = true;
        } else if arg == "--lib" {
            let path = raw.next().ok_or("--lib requires a dylib path")?;
            libraries.push(std::fs::read(path).map_err(|e| e.to_string())?);
        } else {
            args.push(arg);
        }
    }
    if args.len() < 3 {
        return Err("usage: sable inspect FILE | sable run FILE [interp|jit|native] [BUDGET] [--main] [--info-plist P --input FIFO --frames DIR [--frame-ring FILE --frame-notify FIFO [--frame-slots N] [--frame-sha-every K]]] | sable bench FILE [PAIRS]".into());
    }
    let main = std::fs::read(&args[2]).map_err(|e| e.to_string())?;
    let link = if main_entry {
        Image::link_main
    } else {
        Image::link
    };
    let image = link(
        &main,
        &libraries.iter().map(Vec::as_slice).collect::<Vec<_>>(),
    )?;
    match args[1].as_str() {
        "inspect" => {
            println!(
                "ARM64 Mach-O; platform={}; entry={:#x}; text={:#x}+{}; segments={}",
                image.platform,
                image.entry,
                image.text.0,
                image.text.1,
                image.segments.len()
            );
            Ok(0)
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        "run" if args.get(3).map(String::as_str) == Some("xjit") => {
            let budget = args
                .get(4)
                .map(|s| s.parse::<u64>())
                .transpose()
                .map_err(|e| e.to_string())?
                .unwrap_or(100_000_000);
            let (code, out, summary) = sable::xjit::macho::run(&image, budget)?;
            std::io::stdout()
                .write_all(&out)
                .map_err(|e| e.to_string())?;
            eprintln!("{summary}");
            Ok(code)
        }
        "run" => {
            let engine: Engine = args.get(3).map_or("interp", String::as_str).parse()?;
            let budget = args
                .get(4)
                .map(|s| s.parse::<u64>())
                .transpose()
                .map_err(|e| e.to_string())?
                .unwrap_or(100_000_000);
            let prepared = Prepared::with_engine(&image, engine)?;
            let result = match (plist, input, frames) {
                (None, None, None) => {
                    sandbox(engine, None)?;
                    prepared.run(budget)?
                }
                (Some(plist), Some(input), Some(frames)) => {
                    let data = std::fs::read(plist).map_err(|e| e.to_string())?;
                    let input = std::fs::File::open(input).map_err(|e| e.to_string())?;
                    std::fs::create_dir_all(&frames).map_err(|e| e.to_string())?;
                    let ring = match (ring, notify) {
                        (None, None) => None,
                        (Some(path), Some(notify)) => {
                            let notify = std::fs::OpenOptions::new()
                                .write(true)
                                .open(notify)
                                .map_err(|e| e.to_string())?;
                            Some(sable::ui::FrameRing::create(
                                &path, notify, slots, sha_every,
                            )?)
                        }
                        _ => return Err("--frame-ring and --frame-notify go together".into()),
                    };
                    let mut host = sable::ui::FileHost {
                        scene: sable::ui::scene_delegate_from_bplist(&data)?,
                        frames: frames.into(),
                        input: Box::new(std::io::BufReader::new(input)),
                        presented: 0,
                        events: Vec::new(),
                        ring,
                    };
                    sandbox(engine, Some(&host.frames))?;
                    prepared.run_ui(budget, &mut host)?
                }
                _ => return Err("--info-plist, --input and --frames go together".into()),
            };
            std::io::stdout()
                .write_all(&result.stdout)
                .map_err(|e| e.to_string())?;
            std::io::stderr()
                .write_all(&result.stderr)
                .map_err(|e| e.to_string())?;
            eprintln!(
                "instructions={} syscalls={} exit={} x9={}",
                budget - result.cpu.remaining,
                result.syscalls,
                result.exit,
                result.cpu.x[9]
            );
            Ok(result.exit)
        }
        "bench" => {
            let pairs: usize = args
                .get(3)
                .map(|s| s.parse())
                .transpose()
                .map_err(|e: std::num::ParseIntError| e.to_string())?
                .unwrap_or(9);
            if !(3..=101).contains(&pairs) {
                return Err("pairs must be 3..101".into());
            }
            let mut timings = [Vec::new(), Vec::new()];
            // Warm both engines, then alternate order. Translation cost is included
            // on every run; no hidden persistent JIT cache is given to one engine.
            let reference = run(&image, 500_000_000, false)?;
            if run(&image, 500_000_000, true)? != reference {
                return Err("engine state/output mismatch during warmup".into());
            }
            for pair in 0..pairs {
                for i in 0..2 {
                    let engine = (i + pair) % 2;
                    let started = Instant::now();
                    let result = run(&image, 500_000_000, engine == 1)?;
                    let elapsed = started.elapsed().as_secs_f64();
                    if result != reference {
                        return Err("engine state/output mismatch during benchmark".into());
                    }
                    timings[engine].push(elapsed);
                }
            }
            let median = |values: &[f64]| {
                let mut v = values.to_vec();
                v.sort_by(f64::total_cmp);
                v[v.len() / 2]
            };
            println!(
                "{{\"benchmark\":\"arm64_arithmetic_translation\",\"pairs\":{pairs},\"instructions\":{},\"checksum_x9\":{},\"equal_full_state\":true,\"translation_included\":true,\"interp_seconds\":{:?},\"jit_seconds\":{:?},\"median_speedup\":{}}}",
                500_000_000 - reference.cpu.remaining,
                reference.cpu.x[9],
                timings[0],
                timings[1],
                median(&timings[0]) / median(&timings[1])
            );
            Ok(0)
        }
        _ => Err("unknown command".into()),
    }
}

/// Interp and native runs confine the process once every input is open and
/// the image is mapped (one guest per process): see native/sandbox.rs.
/// SABLE_SANDBOX=off (or SABLE_SECCOMP=off) disables it for debugging.
fn sandbox(engine: Engine, frames: Option<&std::path::Path>) -> Result<()> {
    // arm64: interp and native; x86_64: interp and jit (xjit confines itself
    // once its code cache exists, xjit/macho.rs)
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    if (cfg!(target_arch = "x86_64") || engine != Engine::Jit)
        && std::env::var("SABLE_SECCOMP").as_deref() != Ok("off")
    {
        sable::confine::profile::install(frames)?;
        if std::env::var("SABLE_SECCOMP").as_deref() == Ok("selftest") {
            // A syscall outside the allowlist: the filter must kill us (exit 159).
            std::fs::create_dir("/tmp/sable-seccomp-selftest").map_err(|e| e.to_string())?;
            return Err("seccomp allowed mkdirat".into());
        }
    }
    let _ = (engine, frames);
    Ok(())
}
