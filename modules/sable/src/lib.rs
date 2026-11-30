mod chained;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub mod confine;
#[cfg(all(
    target_os = "linux",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
pub mod darwin;
pub mod engine;
pub mod fp;
pub mod input;
pub mod isa;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub mod jit;
pub mod linker;
pub mod macho;
pub mod memory;
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub mod native;
pub mod objc;
pub mod tls;
pub mod ui;
pub mod xjit;

pub type Result<T> = std::result::Result<T, String>;
