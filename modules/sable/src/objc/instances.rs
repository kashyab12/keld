//! Fixed-layout guest instances: size-classed slots with FIFO free lists, scrubbing on
//! free and reuse, a per-class quarantine, generation tags and stable host backing.
use crate::{
    Result,
    macho::Image,
    memory::{Memory, STACK_BASE, STACK_SIZE},
};
pub const BASE: u64 = 0x7200_0000;
pub const MAX_EXTRA: u64 = 64;
/// Slot size classes; the last one is the bounded large-object path.
pub const CLASS_SIZES: [usize; 7] = [32, 64, 128, 256, 512, 1024, 64 * 1024];
const CLASSES: usize = CLASS_SIZES.len();
/// Largest supported instance extent (class size plus extra bytes).
pub const SLOT_SIZE: usize = CLASS_SIZES[CLASSES - 1];

/// Arena length with the default configuration.
pub const LENGTH: usize = Arena::DEFAULT.length();

/// Instance arena and lifecycle limits; fixed for a prepared image so the
/// translator and every run agree on the memory layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arena {
    /// Slots per size class (same order as `CLASS_SIZES`).
    pub counts: [usize; CLASSES],
    /// Per class, how many freed slots must be waiting behind a retired slot
    /// before it is handed out again. While a slot waits, every use of its old
    /// identity (message, retain, release, dispose) is rejected.
    pub quarantine: [usize; CLASSES],
    /// Deepest stack of guest dealloc continuations (nested deallocs).
    pub dealloc_depth: usize,
}
impl Default for Arena {
    fn default() -> Self {
        Self::DEFAULT
    }
}
impl Arena {
    pub const DEFAULT: Self = Self::with_counts([2048, 2048, 1024, 512, 512, 128, 16], 64);
    /// Counts with the default quarantine of a quarter of each class.
    pub const fn with_counts(counts: [usize; CLASSES], dealloc_depth: usize) -> Self {
        let mut quarantine = [0; CLASSES];
        let mut i = 0;
        while i < CLASSES {
            quarantine[i] = counts[i] / 4;
            i += 1;
        }
        Self {
            counts,
            quarantine,
            dealloc_depth,
        }
    }
    pub const fn length(&self) -> usize {
        let mut total = 0;
        let mut i = 0;
        while i < CLASSES {
            total += self.counts[i] * CLASS_SIZES[i];
            i += 1;
        }
        total
    }
    pub fn slots(&self) -> usize {
        self.counts.iter().sum()
    }
    pub fn validate(&self) -> Result<()> {
        if self.slots() == 0
            || self.slots() > 1 << 20
            || self.length() > 48 * 1024 * 1024
            || self
                .counts
                .iter()
                .zip(self.quarantine)
                .any(|(&n, q)| n != 0 && q >= n)
            || !(1..=4096).contains(&self.dealloc_depth)
        {
            return Err("unsupported instance arena configuration".into());
        }
        Ok(())
    }
}
/// Precomputed class bounds of an arena (hot path for every instance check).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Bounds {
    /// First guest address of each class, plus the arena end.
    starts: [u64; CLASSES + 1],
    /// First global slot of each class.
    firsts: [usize; CLASSES],
}
impl Bounds {
    fn new(arena: &Arena) -> Self {
        let mut starts = [BASE; CLASSES + 1];
        let mut firsts = [0; CLASSES];
        for c in 0..CLASSES {
            starts[c + 1] = starts[c] + (arena.counts[c] * CLASS_SIZES[c]) as u64;
            firsts[c] = if c == 0 {
                0
            } else {
                firsts[c - 1] + arena.counts[c - 1]
            };
        }
        Self { starts, firsts }
    }
    /// Global slot and class of an exact slot address, `Ok(None)` outside the
    /// arena, and an error for interior pointers.
    fn slot(&self, address: u64) -> Result<Option<(usize, usize)>> {
        if !(BASE..self.starts[CLASSES]).contains(&address) {
            return Ok(None);
        }
        let c = self.starts[1..].partition_point(|&end| end <= address);
        let offset = (address - self.starts[c]) as usize;
        if !offset.is_multiple_of(CLASS_SIZES[c]) {
            return Err("interior owned instance identity".into());
        }
        Ok(Some((self.firsts[c] + offset / CLASS_SIZES[c], c)))
    }
    fn address(&self, c: usize, slot: usize) -> u64 {
        self.starts[c] + ((slot - self.firsts[c]) * CLASS_SIZES[c]) as u64
    }
}
pub(crate) const CREATE: u32 = 0xd4000001 | (0x5ab8 << 5);
pub(crate) const DISPOSE: u32 = 0xd4000001 | (0x5ab9 << 5);
#[derive(Clone, Copy, Debug)]
pub(crate) struct Runtime {
    pub create: u64,
    pub dispose: u64,
}
pub(crate) fn is_service(word: u32) -> bool {
    matches!(word, CREATE | DISPOSE)
}
pub(crate) fn registered_trap(runtime: Option<Runtime>, pc: u64, word: u32) -> bool {
    runtime
        .is_some_and(|r| (word == CREATE && pc == r.create) || (word == DISPOSE && pc == r.dispose))
}
pub(crate) fn validate_runtime(image: &Image, runtime: Option<Runtime>) -> Result<()> {
    if let Some(r) = runtime {
        for (a, word) in [(r.create, CREATE), (r.dispose, DISPOSE)] {
            if image.instruction(a)? != word
                || image.instruction(a.checked_add(4).ok_or("instance stub overflow")?)?
                    != 0xd65f03c0
            {
                return Err("invalid instance runtime stub".into());
            }
        }
    }
    Ok(())
}
pub(crate) fn layout(image: &Image, tls_length: usize) -> Result<usize> {
    if !image.objc.as_ref().is_some_and(|p| p.instances_enabled()) {
        return Ok(0);
    }
    let arena = image.objc.as_ref().unwrap().arena();
    arena.validate()?;
    let length = arena.length();
    let overlap = |a: u64, n: usize| -> Result<bool> {
        let end = a
            .checked_add(n as u64)
            .ok_or("instance layout range overflow")?;
        Ok(n != 0 && a < BASE + length as u64 && BASE < end)
    };
    let mut total = length + STACK_SIZE + tls_length;
    for s in &image.segments {
        if overlap(s.address, s.bytes.len())? {
            return Err("instance arena overlaps image".into());
        }
        total = total
            .checked_add(s.bytes.len())
            .ok_or("instance mapped size overflow")?;
    }
    if overlap(STACK_BASE, STACK_SIZE)?
        || overlap(crate::tls::BASE, tls_length)?
        || total > 64 * 1024 * 1024
    {
        return Err("instance arena overlaps reserved storage or exceeds memory cap".into());
    }
    Ok(length)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lifetime {
    /// Never handed out in this run.
    Unused,
    Live(u32),
    Finalizing,
    /// Disposed and scrubbed; waiting in its class's FIFO free list.
    Retired,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Allocation {
    pub class: u64,
    pub extent: usize,
    pub lifetime: Lifetime,
    /// Incremented every time the slot is handed out; names the identity in errors.
    pub generation: u32,
}
/// Allocator counters, for steady-state checks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Live or finalizing instances now.
    pub live: usize,
    /// Most live or finalizing instances at any point.
    pub peak: usize,
    /// Distinct slots ever handed out (the arena's touched high-water mark).
    pub touched: usize,
    /// Slots handed out again from a free list.
    pub reused: u64,
    /// Allocations that fell through to a larger class.
    pub spilled: u64,
    /// Allocations refused (nil) because no class could take them.
    pub exhausted: u64,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Allocations {
    pub arena: Arena,
    bounds: Bounds,
    /// One row per slot (global slot index), reserved up front.
    pub rows: Vec<Allocation>,
    /// Never-used slots handed out so far, per class.
    fresh: [usize; CLASSES],
    /// Retired slots per class in retirement order. Fresh slots go first, then
    /// the oldest retired slot once `quarantine[c]` newer ones wait behind it.
    /// Capacity is reserved up front and never grows.
    free: Vec<std::collections::VecDeque<usize>>,
    stats: Stats,
}
impl Allocations {
    pub(crate) fn new(arena: Arena) -> Self {
        let rows = (0..arena.slots())
            .map(|_| Allocation {
                class: 0,
                extent: 0,
                lifetime: Lifetime::Unused,
                generation: 0,
            })
            .collect();
        Self {
            arena,
            bounds: Bounds::new(&arena),
            rows,
            fresh: [0; CLASSES],
            free: arena
                .counts
                .iter()
                .map(|&n| std::collections::VecDeque::with_capacity(n))
                .collect(),
            stats: Stats::default(),
        }
    }
    pub(crate) fn live(&self) -> usize {
        self.stats.live
    }
    pub(crate) fn stats(&self) -> Stats {
        self.stats
    }
    /// Global slot and class of an exact slot address (see `Bounds::slot`).
    pub(crate) fn slot(&self, address: u64) -> Result<Option<(usize, usize)>> {
        self.bounds.slot(address)
    }
    /// Slot chosen for an extent: (class, slot, fresh), or `None` when full.
    fn choose(&self, extent: usize) -> Option<(usize, usize, bool)> {
        let smallest = CLASS_SIZES.iter().position(|&n| n >= extent)?;
        (smallest..CLASSES).find_map(|c| {
            if self.fresh[c] < self.arena.counts[c] {
                Some((c, self.bounds.firsts[c] + self.fresh[c], true))
            } else if self.free[c].len() > self.arena.quarantine[c] {
                Some((c, *self.free[c].front().unwrap(), false))
            } else {
                None
            }
        })
    }
}
impl Memory {
    /// Global slot of an exact, currently allocated instance address.
    pub(crate) fn instance_slot(&self, address: u64) -> Result<Option<usize>> {
        let Some(objects) = &self.objects else {
            return Ok(None);
        };
        let Some((slot, _)) = objects.slot(address)? else {
            return Ok(None);
        };
        let record = &objects.rows[slot];
        match record.lifetime {
            Lifetime::Unused => return Err("unallocated instance identity".into()),
            Lifetime::Retired => {
                return Err(format!(
                    "disposed instance identity (generation {} is quarantined)",
                    record.generation
                ));
            }
            _ => {}
        }
        if u64::from_le_bytes(self.read(address, 8)?.try_into().unwrap()) != record.class {
            return Err("mutated owned instance isa".into());
        }
        Ok(Some(slot))
    }
    pub(crate) fn instance_class(&self, address: u64) -> Result<Option<u64>> {
        Ok(self
            .instance_slot(address)?
            .map(|slot| self.objects.as_ref().unwrap().rows[slot].class))
    }
    /// Allocator counters (`None` without an instance arena).
    pub fn instance_stats(&self) -> Option<Stats> {
        self.objects.as_ref().map(Allocations::stats)
    }
    pub(crate) fn create_instance(&mut self, class: u64, size: usize, extra: u64) -> Result<u64> {
        if !(8..=SLOT_SIZE).contains(&size) {
            return Err("unsupported instance class size".into());
        }
        if extra > MAX_EXTRA {
            return Err("instance extra bytes exceed supported cap".into());
        }
        let objects = self.objects.as_mut().ok_or("instance arena absent")?;
        let extent = size
            .checked_add(extra as usize)
            .filter(|&span| span <= SLOT_SIZE)
            .ok_or("instance size overflow or slot cap")?;
        // Smallest fitting class first; a full class spills to the next larger one.
        let Some((c, slot, fresh)) = objects.choose(extent) else {
            objects.stats.exhausted += 1;
            return Ok(0);
        };
        let address = objects.bounds.address(c, slot);
        // Freed slots were scrubbed on dispose; scrub again so stray writes through
        // a stale pointer never reach the new identity.
        self.scrub(address, CLASS_SIZES[c])?;
        self.write(address, &class.to_le_bytes())?;
        let objects = self.objects.as_mut().unwrap();
        if fresh {
            objects.fresh[c] += 1;
            objects.stats.touched += 1;
        } else {
            objects.free[c].pop_front();
            objects.stats.reused += 1;
        }
        if CLASS_SIZES[c] > CLASS_SIZES[CLASS_SIZES.iter().position(|&n| n >= extent).unwrap()] {
            objects.stats.spilled += 1;
        }
        objects.stats.live += 1;
        objects.stats.peak = objects.stats.peak.max(objects.stats.live);
        let row = &mut objects.rows[slot];
        row.class = class;
        row.extent = extent;
        row.lifetime = Lifetime::Live(1);
        row.generation = row.generation.wrapping_add(1);
        Ok(address)
    }
    fn scrub(&mut self, address: u64, length: usize) -> Result<()> {
        const ZERO: [u8; 4096] = [0; 4096];
        for at in (0..length).step_by(ZERO.len()) {
            self.write(address + at as u64, &ZERO[..(length - at).min(ZERO.len())])?;
        }
        Ok(())
    }
    pub(crate) fn dispose_instance(&mut self, address: u64) -> Result<u64> {
        let slot = self
            .instance_slot(address)?
            .ok_or("disposal requires an owned instance")?;
        self.check_final_disposal(address)?;
        let (_, c) = self.objects.as_ref().unwrap().slot(address)?.unwrap();
        self.scrub(address, CLASS_SIZES[c])?;
        let objects = self.objects.as_mut().unwrap();
        objects.rows[slot].lifetime = Lifetime::Retired;
        objects.free[c].push_back(slot);
        objects.stats.live -= 1;
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn image() -> Image {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/bin/instances/absolute/chained/0");
        let raw = std::fs::read(root.join("instance-0.macho")).unwrap();
        let libs = ["libsable_objc.dylib", "libsable_system.dylib"]
            .map(|n| std::fs::read(root.join(n)).unwrap());
        Image::link(&raw, &libs.iter().map(Vec::as_slice).collect::<Vec<_>>()).unwrap()
    }
    #[test]
    fn object_signature_subset_retains_exact_counts_offsets_and_unsigned_protocol_profile() {
        for (name, ty) in [
            ("make:", "@24@0:8Q16"),
            ("identity", "@16@0:8"),
            ("matches:", "Q24@0:8@16"),
            ("choose:", "@24@0:8@16"),
            ("setValue:", "v24@0:8Q16"),
        ] {
            assert!(super::super::scalar_signature(name, ty, true).is_ok());
            assert!(super::super::scalar_signature(name, ty, false).is_err());
        }
        assert!(super::super::scalar_signature("value:", "Q24@0:8Q16", false).is_ok());
        // The typed walker accepts Class, SEL and double (FP/SIMD contract).
        for ty in [
            "#24@0:8Q16",
            ":24@0:8Q16",
            "@24@0:8#16",
            "@24@0:8:16",
            "@24@0:8d16",
        ] {
            assert!(
                super::super::scalar_signature("value:", ty, true).is_ok(),
                "{ty}"
            );
            assert!(
                super::super::scalar_signature("value:", ty, false).is_err(),
                "{ty}"
            );
        }
        for ty in [
            "^@24@0:8Q16",
            "r@24@0:8Q16",
            "@024@0:8Q16",
            "@24@0:8Q016",
            "@24@0:8Q8",
            "@24@0:8Q16Q24",
            "@24@0:8@\"Thing\"16",
            "@24@0:8^v16",
            "@24@0:8Q18446744073709551616",
        ] {
            assert!(
                super::super::scalar_signature("value:", ty, true).is_err(),
                "{ty}"
            );
        }
        for name in ["load", "initialize", "a:b:c:d:e:f:g:"] {
            assert!(super::super::scalar_signature(name, "@16@0:8", true).is_err());
        }
    }
    #[test]
    fn size_classes_quarantine_scrubbing_and_backing_addresses_are_private_and_stable() {
        let mut image = image();
        let mut arena = Arena::with_counts([4, 2, 2, 1, 1, 1, 1], 64);
        arena.quarantine = [1, 0, 0, 0, 0, 0, 0];
        image.objc.as_mut().unwrap().set_arena(arena).unwrap();
        let length = arena.length();
        let class = image
            .objc
            .as_ref()
            .unwrap()
            .classes
            .iter()
            .find(|c| c.name == "AllocChild")
            .unwrap()
            .address;
        let mut m = Memory::new(&image).unwrap();
        let initial_layout = m.layout();
        assert!(initial_layout.iter().any(|r| r.0 == BASE && r.1 == length));
        let host = m
            .regions
            .iter()
            .find(|s| s.address == BASE)
            .unwrap()
            .bytes
            .as_ptr();
        let ledger = m.objects.as_ref().unwrap().rows.as_ptr();
        let zero = |m: &Memory, a: u64, n: usize| m.read(a, n).unwrap().iter().all(|&v| v == 0);
        // Class 0 (32 bytes) starts the arena; a dirty slot is scrubbed on allocation.
        m.write(BASE, &[0xa5; 32]).unwrap();
        let a = m.create_instance(class, 8, 0).unwrap();
        assert_eq!(a, BASE);
        assert_eq!(m.instance_class(a).unwrap(), Some(class));
        assert!(zero(&m, a + 8, 24));
        m.write(a + 8, &[0x5a; 24]).unwrap();
        assert!(m.instance_class(a + 8).is_err());
        let forged = BASE + 32;
        m.write(forged, &class.to_le_bytes()).unwrap();
        assert!(m.instance_class(forged).is_err());
        m.write(forged, &[0; 8]).unwrap();
        // An extent of 72 bytes goes to the 128-byte class.
        let class2 = BASE + 4 * 32 + 2 * 64;
        let big = m.create_instance(class, 8, 64).unwrap();
        assert_eq!(big, class2);
        assert!(zero(&m, big + 8, 120));
        // Dispose scrubs the whole slot; use-after-free and double free reject.
        assert_eq!(m.dispose_instance(a).unwrap(), 0);
        assert!(zero(&m, a, 32));
        m.write(a, &class.to_le_bytes()).unwrap();
        assert!(m.instance_class(a).unwrap_err().contains("quarantined"));
        assert!(m.dispose_instance(a).is_err());
        assert!(m.dispose_instance(class).is_err());
        // Fresh slots go first.
        let fresh: Vec<u64> = (0..3)
            .map(|_| m.create_instance(class, 8, 0).unwrap())
            .collect();
        assert_eq!(fresh, [BASE + 32, BASE + 64, BASE + 96]);
        // The class is out of fresh slots and `a` waits alone in quarantine, so the
        // next allocation spills to the 64-byte class instead of reusing `a`.
        let spilled = m.create_instance(class, 8, 0).unwrap();
        assert_eq!(spilled, BASE + 4 * 32);
        assert!(m.instance_class(a).is_err());
        // A second free satisfies the quarantine: the oldest slot (`a`) is reused,
        // scrubbed, with a new generation; the newer stale identity still rejects.
        m.dispose_instance(fresh[0]).unwrap();
        let again = m.create_instance(class, 8, 0).unwrap();
        assert_eq!(again, a);
        assert!(zero(&m, a + 8, 24));
        let slot = m.instance_slot(a).unwrap().unwrap();
        assert_eq!(m.objects.as_ref().unwrap().rows[slot].generation, 2);
        assert!(m.instance_class(fresh[0]).is_err());
        assert!(m.dispose_instance(fresh[0]).is_err());
        let stats = m.instance_stats().unwrap();
        assert_eq!(
            (stats.live, stats.touched, stats.reused, stats.spilled),
            (5, 6, 1, 1)
        );
        // Fill everything left; a full arena returns nil without changing memory.
        while m.create_instance(class, 8, 0).unwrap() != 0 {}
        let before = m.read(BASE, length).unwrap().to_vec();
        assert_eq!(m.create_instance(class, 8, 0).unwrap(), 0);
        assert_eq!(m.create_instance(class, SLOT_SIZE, 0).unwrap(), 0);
        for extra in [65, u64::MAX] {
            assert!(m.create_instance(class, 8, extra).is_err());
        }
        assert!(m.create_instance(class, SLOT_SIZE, 1).is_err());
        assert!(m.create_instance(class, SLOT_SIZE + 1, 0).is_err());
        assert_eq!(m.read(BASE, length).unwrap(), before);
        assert_eq!(m.objects.as_ref().unwrap().rows.len(), arena.slots());
        assert_eq!(m.objects.as_ref().unwrap().rows.as_ptr(), ledger);
        assert_eq!(
            m.regions
                .iter()
                .find(|s| s.address == BASE)
                .unwrap()
                .bytes
                .as_ptr(),
            host
        );
        assert_eq!(m.layout(), initial_layout);
        let last = BASE + (length - SLOT_SIZE) as u64;
        assert!(m.instance_class(last).unwrap().is_some());
        m.write(last, &0u64.to_le_bytes()).unwrap();
        assert!(m.instance_class(last).is_err());
        assert!(m.dispose_instance(last).is_err());
        assert!(m.instance_class(last + 8).is_err());
        assert_eq!(m.instance_class(BASE + length as u64).unwrap(), None);
        let mut fresh = Memory::new(&image).unwrap();
        assert_eq!(fresh.create_instance(class, 8, 64).unwrap(), class2);
        assert!(zero(&fresh, class2 + 8, 64));
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            assert_eq!(Memory::prepared_layout(&image).unwrap(), fresh.layout());
            let before = fresh.pointers().unwrap();
            let b = fresh.create_instance(class, 8, 16).unwrap();
            fresh.dispose_instance(b).unwrap();
            assert_eq!(before, fresh.pointers().unwrap());
        }
    }
    #[test]
    fn arena_configuration_is_validated() {
        let mut image = image();
        let plan = image.objc.as_mut().unwrap();
        assert_eq!(plan.arena(), Arena::DEFAULT);
        assert!(Arena::DEFAULT.slots() >= 4096);
        for bad in [
            Arena::with_counts([0; 7], 64),
            Arena::with_counts([1 << 20, 1, 0, 0, 0, 0, 0], 64),
            Arena::with_counts([0, 0, 0, 0, 0, 0, 1024], 64),
            Arena::with_counts([1; 7], 0),
            Arena::with_counts([1; 7], 4097),
            Arena {
                quarantine: [1; 7],
                ..Arena::with_counts([1; 7], 64)
            },
        ] {
            assert!(plan.set_arena(bad).is_err(), "{bad:?}");
        }
        assert_eq!(plan.arena(), Arena::DEFAULT);
        let big = Arena::with_counts([16384, 16384, 8192, 4096, 2048, 512, 64], 256);
        plan.set_arena(big).unwrap();
        let m = Memory::new(&image).unwrap();
        assert!(
            m.layout()
                .iter()
                .any(|r| r.0 == BASE && r.1 == big.length())
        );
    }
    #[test]
    fn arena_layout_checks_images_reserved_ranges_and_total_cap() {
        let i = image();
        let m = Memory::new(&i).unwrap();
        let mut ranges = m.layout();
        ranges.sort();
        for pair in ranges.windows(2) {
            assert!(pair[0].0 + pair[0].1 as u64 <= pair[1].0);
        }
        assert!(ranges.iter().any(|r| r.0 == crate::tls::BASE));
        assert!(ranges.iter().any(|r| r.0 == BASE && r.1 == LENGTH));
        for address in [BASE - 8, BASE, BASE + LENGTH as u64 - 8] {
            let mut bad = i.clone();
            bad.segments.push(crate::macho::Segment {
                address,
                bytes: vec![0; 16].into(),
                protection: 3,
            });
            assert!(
                Memory::new(&bad)
                    .unwrap_err()
                    .contains("instance arena overlaps")
            );
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            assert!(Memory::prepared_layout(&bad).is_err());
        }
        let mut bad = i;
        bad.tls.clear();
        bad.segments.push(crate::macho::Segment {
            address: 0x90000000,
            bytes: vec![0; 64 * 1024 * 1024].into(),
            protection: 1,
        });
        assert!(Memory::new(&bad).unwrap_err().contains("memory cap"));
        let old = Image::parse(include_bytes!("../../fixtures/bin/hello.macho")).unwrap();
        assert!(
            !Memory::new(&old)
                .unwrap()
                .layout()
                .iter()
                .any(|r| r.0 == BASE)
        );
    }
}
