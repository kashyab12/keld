//! `sabled`: the Sable device daemon. Same as `sable daemon`.
#[path = "../extensions.rs"]
mod extensions;

fn main() {
    sabled::ext::register(extensions::all());
    let mut args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "sabled: the Sable device daemon (same as `sable daemon`)\n\n  sabled [--listen ADDR] [--token T]   serve the API (default {}, SABLE_ADDR)\n  sabled stop | status\n\nBeyond loopback a bearer token is required (SABLE_TOKEN, or one is written to $SABLE_HOME/token).\nSee `sable help` and docs/api.md.",
            sabled::store::default_addr()
        );
        return;
    }
    args.insert(1, "daemon".into());
    std::process::exit(sabled::cli::dispatch(&args));
}
