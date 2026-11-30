//! Crates that add `sable` subcommands, MCP tools and HTTP routes through
//! `sabled::ext::Extension` (docs/cli.md). Both binaries include this file, so
//! the daemon serves the same tools whether `sable` or `sabled` started it.
//! An extension crate becomes a dependency of the `sable` package and is listed
//! here, e.g. `vec![&sable_build::EXTENSION]`.
pub fn all() -> Vec<&'static dyn sabled::ext::Extension> {
    vec![&sable_build::EXTENSION]
}
