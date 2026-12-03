//! `sabled`: the Sable device daemon. Same as `sable daemon`.
#[path = "../extensions.rs"]
mod extensions;

fn main() {
    sabled::ext::register(extensions::all());
    let mut args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "sabled: the Sable device daemon (same as `sable daemon`)\n\n  sabled [--listen ADDR] [--token T] [--insecure-plain-http]   serve the API (default {}, SABLE_ADDR)\n  sabled stop | status\n\nsabled speaks plain HTTP. It refuses a non-loopback address unless given --insecure-plain-http:\nput a TLS front before it (the Docker image runs one) or reach it through an SSH tunnel.\nWith a token (SABLE_TOKEN, or --token generate writes one to $SABLE_HOME/token) clients send\nAuthorization: Bearer; beyond loopback one is required.\nSee `sable help` and docs/deploy.md.",
            sabled::store::default_addr()
        );
        return;
    }
    args.insert(1, "daemon".into());
    std::process::exit(sabled::cli::dispatch(&args));
}
