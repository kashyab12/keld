//! Simulator system services that Sable provides in-process, looked up through
//! its launchd (launchd.rs). Each is a Mach port whose messages Sable answers.
//! Today: backboardd's display services (main screen geometry), so UIKit's
//! BKSDisplayServicesStart succeeds without backboardd.

use super::mach::{self, Kind};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

static PORTS: Mutex<Option<HashMap<String, u32>>> = Mutex::new(None);

const PROVIDED: &[&str] = &["com.apple.backboard.display.services"];

/// Services a UIKit app needs a connection object for, but whose messages
/// can go unanswered (backboardd's HID event delivery, the keyboard manager,
/// diagnosticd: libsystem_trace looks it up again for every log message
/// while the lookup fails, tens of thousands of lookups a second when UIKit
/// logs heavily, as it does after text editing).
const SINKS: &[&str] = &[
    "com.apple.backboard.hid-services.xpc",
    "com.apple.UIKit.KeyboardManagement.hosted",
    "com.apple.diagnosticd",
];

/// Services the guest itself provides (bootstrap_check_in): name -> its
/// receive port. Lookups hand out send rights to it.
static CHECKED_IN: Mutex<Option<HashMap<String, u32>>> = Mutex::new(None);

/// bootstrap_check_in: the receive right for `name`, made on first check-in.
pub fn check_in(name: &str) -> u32 {
    let mut g = CHECKED_IN.lock().unwrap();
    *g.get_or_insert_with(HashMap::new)
        .entry(name.to_string())
        .or_insert_with(|| mach::new_port(Kind::Receive))
}

/// The receive port the guest checked in for `name`, if it has.
pub fn checked_in(name: &str) -> Option<u32> {
    CHECKED_IN
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|m| m.get(name).copied())
}

/// Whether a bootstrap lookup of `name` succeeds under Sable (including
/// services the guest checked in itself, such as an in-process render server).
pub fn provided(name: &str) -> bool {
    super::daemons::served(name)
        || SINKS.contains(&name)
        || PROVIDED.contains(&name)
        || CHECKED_IN
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|m| m.contains_key(name))
}

pub fn lookup(name: &str) -> Option<u32> {
    if let Some(p) = CHECKED_IN
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|m| m.get(name).copied())
    {
        return Some(p);
    }
    if super::daemons::served(name) {
        // a daemon from the runtime, over the bridge (daemons.rs)
        return super::daemons::lookup(name);
    }
    if SINKS.contains(&name) {
        let mut g = PORTS.lock().unwrap();
        let m = g.get_or_insert_with(HashMap::new);
        return Some(
            *m.entry(name.to_string())
                .or_insert_with(|| mach::new_port(Kind::Sink(name.to_string()))),
        );
    }
    if !PROVIDED.contains(&name) {
        return None;
    }
    let mut g = PORTS.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    Some(
        *m.entry(name.to_string())
            .or_insert_with(|| mach::new_port(Kind::Service(name.to_string()))),
    )
}

fn env_f32(k: &str, d: f32) -> f32 {
    std::env::var(k)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(d)
}

/// MIG routine numbers that differ between runtime versions. The default is
/// the iOS 27 number; the agent sets the running runtime's number, read from
/// the app's own client stub (agent.rs, call 4).
static MAIN_SCREEN_INFO: AtomicU32 = AtomicU32::new(6001013);

pub fn set_routine(name: &str, number: u32) -> bool {
    match name {
        "BKSDisplayGetMainScreenInfo" => MAIN_SCREEN_INFO.store(number, Ordering::Relaxed),
        _ => return false,
    }
    true
}

/// MIG request to a Sable service port. Returns the reply body after the
/// header (NDR, RetCode, outs) or None if the routine is unknown.
pub fn mig(service: &str, id: u32, _m: &[u8]) -> Option<Vec<u8>> {
    match (service, id) {
        ("com.apple.backboard.display.services", id)
            if id == MAIN_SCREEN_INFO.load(Ordering::Relaxed) =>
        {
            // _BKSDisplayGetMainScreenInfo -> width, height, scale, scale, bool, bool (pixels)
            let w = env_f32("SABLE_SCREEN_WIDTH", 1206.0);
            let h = env_f32("SABLE_SCREEN_HEIGHT", 2622.0);
            let s = env_f32("SABLE_SCREEN_SCALE", 3.0);
            let mut b = vec![0u8, 0, 0, 0, 1, 0, 0, 0]; // NDR
            b.extend(0u32.to_le_bytes());
            for f in [w, h, s, s] {
                b.extend(f.to_le_bytes());
            }
            b.extend(0u32.to_le_bytes());
            b.extend(0u32.to_le_bytes());
            Some(b)
        }
        ("IOKit", _) => {
            // No IOKit registry: every request fails with kIOReturnUnsupported.
            let mut b = vec![0u8, 0, 0, 0, 1, 0, 0, 0];
            b.extend(0xe00002c7u32.to_le_bytes());
            Some(b)
        }
        _ => None,
    }
}
