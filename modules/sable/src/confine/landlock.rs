//! Landlock: the filesystem, TCP and IPC scope of an engine process.
//!
//! Each engine process allows itself read access to the runtime, the app and
//! the libraries it loads, read-write access to its own data, cache and
//! per-launch files, and nothing else. Landlock needs no privilege and stacks:
//! a zygote child adds a second layer that narrows the template's to its own
//! launch's files. What a layer cannot cover is listed in docs/security.md.

use std::ffi::CString;
use std::path::{Path, PathBuf};

const CREATE_RULESET: i64 = 444;
const ADD_RULE: i64 = 445;
const RESTRICT_SELF: i64 = 446;
const CREATE_RULESET_VERSION: u64 = 1;
const RULE_PATH_BENEATH: u64 = 1;
/// LANDLOCK_RESTRICT_SELF_TSYNC (ABI 8): apply to every thread of the process.
const RESTRICT_SELF_TSYNC: u64 = 1 << 3;

pub const EXECUTE: u64 = 1 << 0;
pub const WRITE_FILE: u64 = 1 << 1;
pub const READ_FILE: u64 = 1 << 2;
pub const READ_DIR: u64 = 1 << 3;
pub const REMOVE_DIR: u64 = 1 << 4;
pub const REMOVE_FILE: u64 = 1 << 5;
pub const MAKE_CHAR: u64 = 1 << 6;
pub const MAKE_DIR: u64 = 1 << 7;
pub const MAKE_REG: u64 = 1 << 8;
pub const MAKE_SOCK: u64 = 1 << 9;
pub const MAKE_FIFO: u64 = 1 << 10;
pub const MAKE_BLOCK: u64 = 1 << 11;
pub const MAKE_SYM: u64 = 1 << 12;
pub const REFER: u64 = 1 << 13;
pub const TRUNCATE: u64 = 1 << 14;
pub const IOCTL_DEV: u64 = 1 << 15;
const FILE_ONLY: u64 = EXECUTE | WRITE_FILE | READ_FILE | TRUNCATE | IOCTL_DEV;

const NET_BIND_TCP: u64 = 1 << 0;
const NET_CONNECT_TCP: u64 = 1 << 1;
const SCOPE_ABSTRACT_UNIX: u64 = 1 << 0;
const SCOPE_SIGNAL: u64 = 1 << 1;

/// Read-only: list and read, nothing else.
pub const RO: u64 = READ_FILE | READ_DIR;
/// Read-write data: everything except execve, devices and cross-directory links.
pub const RW: u64 = READ_FILE
    | READ_DIR
    | WRITE_FILE
    | REMOVE_DIR
    | REMOVE_FILE
    | MAKE_DIR
    | MAKE_REG
    | MAKE_SOCK
    | MAKE_FIFO
    | MAKE_SYM
    | REFER
    | TRUNCATE;
/// A character device such as /dev/null: read, write, and its ioctls.
pub const DEV: u64 = READ_FILE | WRITE_FILE | IOCTL_DEV;

#[repr(C)]
struct RulesetAttr {
    fs: u64,
    net: u64,
    scoped: u64,
}

#[repr(C, packed)]
struct PathBeneath {
    allowed: u64,
    parent_fd: i32,
}

unsafe extern "C" {
    fn syscall(n: i64, ...) -> i64;
    fn open(path: *const std::ffi::c_char, flags: i32, ...) -> i32;
    fn close(fd: i32) -> i32;
}

fn errno() -> std::io::Error {
    std::io::Error::last_os_error()
}

/// The kernel's Landlock ABI version, or None when Landlock is unavailable.
pub fn abi() -> Option<u32> {
    let v = unsafe {
        syscall(
            CREATE_RULESET,
            std::ptr::null::<u8>(),
            0usize,
            CREATE_RULESET_VERSION,
        )
    };
    (v > 0).then_some(v as u32)
}

#[derive(Default, Clone, Debug)]
pub struct Rules {
    pub paths: Vec<(PathBuf, u64)>,
    /// Allow TCP bind and connect. Without it both are denied.
    pub tcp: bool,
}

impl Rules {
    pub fn add(&mut self, p: impl AsRef<Path>, access: u64) {
        self.paths.push((p.as_ref().to_path_buf(), access));
    }
}

/// What was applied, for the launch log.
pub struct Applied {
    pub abi: u32,
    pub skipped: Vec<String>,
}

/// Restrict this process (and, with TSYNC, its other threads).
pub fn apply(rules: &Rules) -> Result<Applied, String> {
    let abi = abi().ok_or("Landlock is not available in this kernel")?;
    let mut fs = EXECUTE
        | WRITE_FILE
        | READ_FILE
        | READ_DIR
        | REMOVE_DIR
        | REMOVE_FILE
        | MAKE_CHAR
        | MAKE_DIR
        | MAKE_REG
        | MAKE_SOCK
        | MAKE_FIFO
        | MAKE_BLOCK
        | MAKE_SYM;
    if abi >= 2 {
        fs |= REFER;
    }
    if abi >= 3 {
        fs |= TRUNCATE;
    }
    if abi >= 5 {
        fs |= IOCTL_DEV;
    }
    let attr = RulesetAttr {
        fs,
        // Rules are per port, so allowing TCP means not handling it; the
        // network namespace and the socket families decide the network.
        net: if abi >= 4 && !rules.tcp {
            NET_BIND_TCP | NET_CONNECT_TCP
        } else {
            0
        },
        scoped: if abi >= 6 {
            SCOPE_ABSTRACT_UNIX | SCOPE_SIGNAL
        } else {
            0
        },
    };
    let size = if abi >= 6 { 24usize } else { 16 };
    let rs = unsafe { syscall(CREATE_RULESET, &attr as *const RulesetAttr, size, 0u64) };
    if rs < 0 {
        return Err(format!("landlock_create_ruleset: {}", errno()));
    }
    let rs = rs as i32;
    let mut skipped = Vec::new();
    for (p, access) in &rules.paths {
        let Ok(c) = CString::new(p.as_os_str().as_encoded_bytes()) else {
            continue;
        };
        // O_PATH | O_CLOEXEC
        let fd = unsafe { open(c.as_ptr(), 0o10000000 | 0o2000000) };
        if fd < 0 {
            skipped.push(format!("{} ({})", p.display(), errno()));
            continue;
        }
        let is_dir = std::fs::metadata(p).is_ok_and(|m| m.is_dir());
        let mut allowed = access & fs;
        if !is_dir {
            allowed &= FILE_ONLY;
        }
        let rule = PathBeneath {
            allowed,
            parent_fd: fd,
        };
        let r = unsafe {
            syscall(
                ADD_RULE,
                rs,
                RULE_PATH_BENEATH,
                &rule as *const PathBeneath,
                0u64,
            )
        };
        let e = errno();
        unsafe { close(fd) };
        if r != 0 {
            unsafe { close(rs) };
            return Err(format!("landlock_add_rule {}: {e}", p.display()));
        }
    }
    let threads = super::threads();
    let flags = if abi >= 8 { RESTRICT_SELF_TSYNC } else { 0 };
    if threads != 1 && abi < 8 {
        unsafe { close(rs) };
        return Err(format!(
            "{threads} threads and Landlock ABI {abi} has no TSYNC; confine before threads start"
        ));
    }
    unsafe extern "C" {
        fn prctl(option: i32, ...) -> i32;
    }
    // Landlock (like seccomp) needs no_new_privs without CAP_SYS_ADMIN
    if unsafe { prctl(38, 1u64, 0u64, 0u64, 0u64) } != 0 {
        unsafe { close(rs) };
        return Err(format!("PR_SET_NO_NEW_PRIVS: {}", errno()));
    }
    let mut r = unsafe { syscall(RESTRICT_SELF, rs, flags) };
    if r != 0 && flags != 0 && threads == 1 {
        r = unsafe { syscall(RESTRICT_SELF, rs, 0u64) };
    }
    let e = errno();
    unsafe { close(rs) };
    if r != 0 {
        return Err(format!("landlock_restrict_self: {e}"));
    }
    Ok(Applied { abi, skipped })
}
