//! Fixed-layout guest instances with quarantined identities and stable backing.
use crate::{
    Result,
    macho::Image,
    memory::{Memory, STACK_BASE, STACK_SIZE},
};
pub const BASE: u64 = 0x7200_0000;
pub const MAX_EXTRA: u64 = 64;
/// Slot size classes; the last one is the bounded large-object path.
pub const CLASS_SIZES: [usize; 7] = [32, 64, 128, 256, 512, 1024, 64 * 1024];
/// Largest supported instance extent (class size plus extra bytes).
pub const SLOT_SIZE: usize = CLASS_SIZES[CLASS_SIZES.len() - 1];

/// Arena length with the default configuration.
pub const LENGTH: usize = Arena::DEFAULT.length();

/// Instance arena and lifecycle limits; fixed for a prepared image so the
/// translator and every run agree on the memory layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arena {
    /// Slots per size class (same order as `CLASS_SIZES`).
    pub counts: [usize; CLASS_SIZES.len()],
    /// Deepest stack of guest dealloc continuations (nested deallocs).
    pub dealloc_depth: usize,
}
impl Default for Arena {
    fn default() -> Self {
        Self::DEFAULT
    }
}
impl Arena {
    pub const DEFAULT: Self = Self {
        counts: [2048, 2048, 1024, 512, 512, 128, 16],
        dealloc_depth: 64,
    };
    pub const fn length(&self) -> usize {
        let mut total = 0;
        let mut i = 0;
        while i < CLASS_SIZES.len() {
            total += self.counts[i] * CLASS_SIZES[i];
            i += 1;
        }
        total
    }
    pub fn slots(&self) -> usize {
        self.counts.iter().sum()
    }
    pub fn validate(&self) -> crate::Result<()> {
        if self.slots() == 0
            || self.slots() > 1 << 20
            || self.length() > 48 * 1024 * 1024
            || !(1..=4096).contains(&self.dealloc_depth)
        {
            return Err("unsupported instance arena configuration".into());
        }
        Ok(())
    }
    /// (class, first global slot, first address) of every size class.
    fn classes(&self) -> impl Iterator<Item = (usize, usize, u64)> + '_ {
        let mut slot = 0;
        let mut address = BASE;
        (0..CLASS_SIZES.len()).map(move |c| {
            let entry = (c, slot, address);
            slot += self.counts[c];
            address += (self.counts[c] * CLASS_SIZES[c]) as u64;
            entry
        })
    }
    /// Global slot and size class of an exact slot address, `Ok(None)` outside
    /// the arena, and an error for interior pointers.
    pub(crate) fn slot(&self, address: u64) -> crate::Result<Option<(usize, usize)>> {
        if !(BASE..BASE + self.length() as u64).contains(&address) {
            return Ok(None);
        }
        for (c, first, start) in self.classes() {
            let end = start + (self.counts[c] * CLASS_SIZES[c]) as u64;
            if (start..end).contains(&address) {
                let offset = (address - start) as usize;
                if !offset.is_multiple_of(CLASS_SIZES[c]) {
                    return Err("interior owned instance identity".into());
                }
                return Ok(Some((first + offset / CLASS_SIZES[c], c)));
            }
        }
        unreachable!()
    }
    fn address(&self, slot: usize) -> (u64, usize) {
        for (c, first, start) in self.classes() {
            if slot < first + self.counts[c] {
                return (start + ((slot - first) * CLASS_SIZES[c]) as u64, c);
            }
        }
        unreachable!()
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
    /// Incremented every time the slot is handed out again.
    pub generation: u32,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Allocations {
    pub arena: Arena,
    /// One row per slot (global slot index), reserved up front.
    pub rows: Vec<Allocation>,
    /// Never-used slots handed out so far, per class.
    fresh: Vec<usize>,
    /// Retired slots per class in retirement order. A class's fresh slots are
    /// used first and then the oldest retired slot, which keeps every freed
    /// identity quarantined (use-after-free and double free reject) for as long
    /// as the class allows. Capacity is reserved and never grows.
    free: Vec<std::collections::VecDeque<usize>>,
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
            rows,
            fresh: vec![0; CLASS_SIZES.len()],
            free: arena
                .counts
                .iter()
                .map(|&n| std::collections::VecDeque::with_capacity(n))
                .collect(),
        }
    }
    pub(crate) fn live(&self) -> usize {
        self.rows
            .iter()
            .filter(|r| matches!(r.lifetime, Lifetime::Live(_) | Lifetime::Finalizing))
            .count()
    }
}
impl Memory {
    /// Global slot of an exact, currently allocated instance address.
    pub(crate) fn instance_slot(&self, address: u64) -> Result<Option<usize>> {
        let Some(objects) = &self.objects else {
            return Ok(None);
        };
        let Some((slot, _)) = objects.arena.slot(address)? else {
            return Ok(None);
        };
        let record = &objects.rows[slot];
        if matches!(record.lifetime, Lifetime::Unused | Lifetime::Retired) {
            return Err("unallocated or disposed instance identity".into());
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
    pub(crate) fn create_instance(&mut self, class: u64, size: usize, extra: u64) -> Result<u64> {
        if !(8..=SLOT_SIZE).contains(&size) {
            return Err("unsupported instance class size".into());
        }
        if extra > MAX_EXTRA {
            return Err("instance extra bytes exceed supported cap".into());
        }
        let objects = self.objects.as_ref().ok_or("instance arena absent")?;
        let extent = size
            .checked_add(extra as usize)
            .filter(|&span| span <= SLOT_SIZE)
            .ok_or("instance size overflow or slot cap")?;
        // Smallest fitting class first; a full class spills to the next larger one.
        let mut chosen = None;
        for c in CLASS_SIZES.iter().position(|&n| n >= extent).unwrap()..CLASS_SIZES.len() {
            if objects.fresh[c] < objects.arena.counts[c] {
                let first: usize = objects.arena.counts[..c].iter().sum();
                chosen = Some((c, first + objects.fresh[c], true));
                break;
            }
            if let Some(&slot) = objects.free[c].front() {
                chosen = Some((c, slot, false));
                break;
            }
        }
        let Some((c, slot, fresh)) = chosen else {
            return Ok(0);
        };
        let (address, _) = objects.arena.address(slot);
        self.scrub(address, CLASS_SIZES[c])?;
        self.write(address, &class.to_le_bytes())?;
        let objects = self.objects.as_mut().unwrap();
        if fresh {
            objects.fresh[c] += 1;
        } else {
            objects.free[c].pop_front();
        }
        let row = &mut objects.rows[slot];
        row.class = class;
        row.extent = extent;
        row.lifetime = Lifetime::Live(1);
        row.generation = row.generation.wrapping_add(1);
        Ok(address)
    }
    fn scrub(&mut self, address: u64, length: usize) -> Result<()> {
        const ZERO: [u8; 1024] = [0; 1024];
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
        let (_, c) = self.objects.as_ref().unwrap().arena.address(slot);
        self.scrub(address, CLASS_SIZES[c])?;
        let objects = self.objects.as_mut().unwrap();
        objects.rows[slot].lifetime = Lifetime::Retired;
        objects.free[c].push_back(slot);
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
    fn lifetime_capacity_zeroing_and_backing_addresses_are_private_and_stable() {
        let image = image();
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
        let host = m
            .regions
            .iter()
            .find(|s| s.address == BASE)
            .unwrap()
            .bytes
            .as_ptr();
        let ledger = m.objects.as_ref().unwrap().rows.as_ptr();
        m.write(BASE, &[0xa5; SLOT_SIZE]).unwrap();
        let a = m.create_instance(class, 8, 64).unwrap();
        assert_eq!(a, BASE);
        assert_eq!(m.instance_class(a).unwrap(), Some(class));
        assert!(
            m.read(a + 8, SLOT_SIZE - 8)
                .unwrap()
                .iter()
                .all(|&v| v == 0)
        );
        m.write(a + 8, &[0x5a; 64]).unwrap();
        assert!(m.instance_class(a + 8).is_err());
        let forged = BASE + SLOT_SIZE as u64;
        m.write(forged, &class.to_le_bytes()).unwrap();
        assert!(m.instance_class(forged).is_err());
        assert_eq!(m.dispose_instance(a).unwrap(), 0);
        assert!(m.read(a, SLOT_SIZE).unwrap().iter().all(|&v| v == 0));
        m.write(a, &class.to_le_bytes()).unwrap();
        assert!(m.instance_class(a).is_err());
        assert!(m.dispose_instance(a).is_err());
        assert!(m.dispose_instance(class).is_err());
        for n in 1..SLOTS {
            let p = m.create_instance(class, 8, (n % 65) as u64).unwrap();
            assert_eq!(p, BASE + (n * SLOT_SIZE) as u64);
            assert!(p.is_multiple_of(16));
            assert!(
                m.read(p + 8, SLOT_SIZE - 8)
                    .unwrap()
                    .iter()
                    .all(|&v| v == 0)
            );
        }
        // Every slot is used once; the oldest retired slot (a) is reused next.
        assert_eq!(m.create_instance(class, 8, 0).unwrap(), a);
        assert_eq!(m.instance_class(a).unwrap(), Some(class));
        let before = m.read(BASE, LENGTH).unwrap().to_vec();
        assert_eq!(m.create_instance(class, 8, 0).unwrap(), 0);
        for extra in [65, u64::MAX] {
            assert!(m.create_instance(class, 8, extra).is_err());
        }
        assert_eq!(m.read(BASE, LENGTH).unwrap(), before);
        assert_eq!(m.objects.as_ref().unwrap().rows.len(), SLOTS);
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
        let last = BASE + ((SLOTS - 1) * SLOT_SIZE) as u64;
        m.write(last, &0u64.to_le_bytes()).unwrap();
        assert!(m.instance_class(last).is_err());
        assert!(m.dispose_instance(last).is_err());
        let mut fresh = Memory::new(&image).unwrap();
        assert_eq!(fresh.create_instance(class, 8, 64).unwrap(), BASE);
        assert!(fresh.read(BASE + 8, 64).unwrap().iter().all(|&v| v == 0));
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
