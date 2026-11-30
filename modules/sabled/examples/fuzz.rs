//! Fuzz sabled's parsers: `cargo run --release -p sabled --example fuzz -- [TARGET|all] [--seconds N] [--seed S] [--out DIR]`.
//! Add `CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS=true CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true`
//! to catch integer overflow too. Exit status 1 if any target found a failure.
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut target = "all".to_string();
    let (mut seconds, mut seed) = (10.0f64, 1u64);
    let mut out = std::env::temp_dir().join("sabled-fuzz");
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--seconds" => {
                seconds = args[i + 1].parse().expect("--seconds N");
                i += 1;
            }
            "--seed" => {
                seed = args[i + 1].parse().expect("--seed S");
                i += 1;
            }
            "--out" => {
                out = args[i + 1].clone().into();
                i += 1;
            }
            t => target = t.to_string(),
        }
        i += 1;
    }
    let targets: Vec<&str> = if target == "all" {
        sabled::fuzz::TARGETS.to_vec()
    } else {
        vec![target.as_str()]
    };
    let mut failed = false;
    for t in targets {
        let r = sabled::fuzz::run(t, seed, u64::MAX, Duration::from_secs_f64(seconds), &out);
        println!(
            "{:<10} {:>9} execs {:>7.1}/s  {:>4} outcomes  corpus {:>4}  slowest {:>6.1} ms  failures {}",
            r.target,
            r.execs,
            r.execs as f64 / r.seconds,
            r.outcomes,
            r.corpus,
            r.slowest.as_secs_f64() * 1e3,
            r.failures.len()
        );
        for (why, path) in &r.failures {
            failed = true;
            println!("  {why}\n    input: {}", path.display());
        }
    }
    std::process::exit(failed as i32);
}
