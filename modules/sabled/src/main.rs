//! `sabled`: the Sable device daemon. Same as `sable daemon`.
fn main() {
    let mut args: Vec<String> = std::env::args().collect();
    args.insert(1, "daemon".into());
    std::process::exit(sabled::cli::dispatch(&args));
}
