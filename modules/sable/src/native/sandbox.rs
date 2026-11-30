//! Confinement for native runs: see confine/profile.rs.
//!
//! Native guest code shares the host process, so the process itself is the
//! isolation unit: the CLI runs one guest per process, finishes every setup step
//! (reading inputs, mapping and rewriting the image, opening the UI input) and
//! then confines itself. Rewritten guest `svc`s are serviced in Rust; guest
//! code that branches into glibc's `syscall` meets the same allowlist.
pub use crate::confine::profile::install;
