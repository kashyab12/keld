//! Bounded ordinary ownership. No optimized return handoff or host objects.
use super::*;
use crate::objc::instances::Lifetime;
#[cfg(test)]
use crate::objc::instances::{BASE, LENGTH};

pub(crate) const NAMES: [&str; 14] = [
    "_objc_autoreleasePoolPush",
    "_objc_autoreleasePoolPop",
    "_objc_retain",
    "_objc_release",
    "_objc_autorelease",
    "_objc_retainAutorelease",
    "_objc_claimAutoreleasedReturnValue",
    "_objc_retainAutoreleasedReturnValue",
    "_objc_release_x20",
    "_objc_release_x21",
    "_objc_release_x22",
    "_objc_release_x23",
    "_objc_release_x24",
    "_objc_retain_x22",
];
/// Register-specific bridges beyond the base set, for every other x0-x28.
/// They form one optional all-or-nothing table (`Runtime::extended`).
const EXTRA_RELEASE: [u8; 24] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 25, 26, 27, 28,
];
const EXTRA_RETAIN: [u8; 28] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 23, 24, 25, 26,
    27, 28,
];
pub(crate) const BRIDGES: usize = NAMES.len() + EXTRA_RELEASE.len() + EXTRA_RETAIN.len();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Push,
    Pop,
    Retain,
    Release,
    Autorelease,
    RetainAutorelease,
    Claim,
    RetainAutoreleased,
}
/// (kind, register argument) of bridge `i`; the register replaces x0.
fn bridge(i: usize) -> (Kind, Option<usize>) {
    match i {
        0 => (Kind::Push, None),
        1 => (Kind::Pop, None),
        2 => (Kind::Retain, None),
        3 => (Kind::Release, None),
        4 => (Kind::Autorelease, None),
        5 => (Kind::RetainAutorelease, None),
        6 => (Kind::Claim, None),
        7 => (Kind::RetainAutoreleased, None),
        8..=12 => (Kind::Release, Some(i + 12)),
        13 => (Kind::Retain, Some(22)),
        _ if i < NAMES.len() + EXTRA_RELEASE.len() => {
            (Kind::Release, Some(EXTRA_RELEASE[i - NAMES.len()] as usize))
        }
        _ => (
            Kind::Retain,
            Some(EXTRA_RETAIN[i - NAMES.len() - EXTRA_RELEASE.len()] as usize),
        ),
    }
}
pub(crate) fn name(i: usize) -> String {
    if i < NAMES.len() {
        return NAMES[i].into();
    }
    match bridge(i) {
        (Kind::Release, Some(r)) => format!("_objc_release_x{r}"),
        (_, r) => format!("_objc_retain_x{}", r.unwrap()),
    }
}
pub(crate) const fn word(index: usize) -> u32 {
    let imm = if index < NAMES.len() {
        0x5ac0 + index as u32
    } else if index < NAMES.len() + EXTRA_RELEASE.len() {
        0x5b00 + EXTRA_RELEASE[index - NAMES.len()] as u32
    } else {
        0x5b20 + EXTRA_RETAIN[index - NAMES.len() - EXTRA_RELEASE.len()] as u32
    };
    0xd4000001 | (imm << 5)
}
pub(crate) fn is_service(w: u32) -> bool {
    (0..BRIDGES).any(|i| word(i) == w)
}
pub(crate) fn release_register(w: u32) -> Option<usize> {
    (0..BRIDGES)
        .find(|&i| word(i) == w)
        .and_then(|i| bridge(i).1)
}
/// Dealloc continuation return sentinel. Canonical (39-bit-VA safe) and refused
/// as image memory, so the native backend can map a landing stub here instead
/// of taking a fault signal per dealloc; the other engines only compare PCs.
pub(crate) const RETURN: u64 = 0x6f_ffff_ffe0;
const TOKEN_BASE: u64 = 0xffff_0000_0000_0000;
const MAX_POOLS: usize = 32;
const MAX_QUEUE: usize = 1024;
const MAX_STRONG: u32 = 1_000_000;
#[derive(Clone, Copy, Debug)]
pub(crate) struct Runtime {
    /// Export addresses; entries past `NAMES.len()` are 0 unless `extended`.
    pub entries: [u64; BRIDGES],
    pub extended: bool,
}
impl Runtime {
    fn active(self) -> usize {
        if self.extended { BRIDGES } else { NAMES.len() }
    }
    fn index(self, pc: u64, w: u32) -> Result<usize> {
        (0..self.active())
            .find(|&i| self.entries[i] == pc && word(i) == w)
            .ok_or_else(|| "unregistered ownership trap".into())
    }
    pub(crate) fn validate(self, image: &Image) -> Result<()> {
        let mut seen = BTreeSet::new();
        for (i, a) in self.entries.into_iter().take(self.active()).enumerate() {
            if !seen.insert(a)
                || image.instruction(a)? != word(i)
                || image.instruction(a.checked_add(4).ok_or("ownership stub overflow")?)? != RET
            {
                return Err("invalid ownership runtime stub".into());
            }
        }
        for s in &image.segments {
            let end = s
                .address
                .checked_add(s.bytes.len() as u64)
                .ok_or("ownership range overflow")?;
            if (s.address <= RETURN && RETURN < end)
                || (s.address < TOKEN_BASE + (u32::MAX as u64) * 8 + 8 && TOKEN_BASE < end)
            {
                return Err("ownership private sentinel/token range overlaps image".into());
            }
        }
        if image.contains_pc(RETURN) {
            return Err("ownership sentinel is guest code".into());
        }
        Ok(())
    }
}
#[derive(Debug, PartialEq, Eq)]
struct Pool {
    token: u64,
    begin: usize,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct State {
    pools: Vec<Pool>,
    queue: Vec<u64>,
    next_token: u32,
    drain: Option<usize>,
    /// Objects whose guest dealloc is running, innermost last.
    pub(crate) callbacks: Vec<u64>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            pools: Vec::with_capacity(MAX_POOLS),
            queue: Vec::with_capacity(MAX_QUEUE),
            next_token: 0,
            drain: None,
            callbacks: Vec::with_capacity(64),
        }
    }
}
#[derive(Debug)]
pub(crate) enum Action {
    Return(u64),
    Dealloc {
        object: u64,
        selector: u64,
        imp: u64,
        /// Started by a pool drain, which continues after this dealloc returns.
        drained: bool,
    },
}
impl Memory {
    /// This also checks the quarantined allocation ledger and immutable raw isa.
    fn owned_index(&self, a: u64) -> Result<usize> {
        self.instance_slot(a)?
            .ok_or_else(|| "ownership requires an exact owned instance".into())
    }
    fn strong(&self, a: u64) -> Result<(usize, u32)> {
        let i = self.owned_index(a)?;
        match self.objects.as_ref().unwrap().rows[i].lifetime {
            Lifetime::Live(n) if n > 0 => Ok((i, n)),
            _ => Err("ownership of finalizing or retired object".into()),
        }
    }
    pub(crate) fn ownership_complete(&self) -> Result<()> {
        if let Some(s) = &self.ownership
            && (!s.pools.is_empty()
                || !s.queue.is_empty()
                || s.drain.is_some()
                || !s.callbacks.is_empty()
                || self
                    .objects
                    .as_ref()
                    .unwrap()
                    .rows
                    .iter()
                    .any(|r| matches!(r.lifetime, Lifetime::Live(_) | Lifetime::Finalizing)))
        {
            return Err("unfinished ownership: live objects, pools or pending work".into());
        }
        Ok(())
    }
    pub(crate) fn ownership_quiescent(&self) -> Result<()> {
        if self.ownership_busy() {
            return Err("guest exit during dealloc or pool drain".into());
        }
        Ok(())
    }
    pub(crate) fn ownership_busy(&self) -> bool {
        self.ownership
            .as_ref()
            .is_some_and(|s| s.drain.is_some() || !s.callbacks.is_empty())
    }
    pub(crate) fn check_final_disposal(&self, a: u64) -> Result<()> {
        if let Some(s) = &self.ownership {
            let i = self.owned_index(a)?;
            if s.callbacks.last() != Some(&a)
                || self.objects.as_ref().unwrap().rows[i].lifetime != Lifetime::Finalizing
            {
                return Err("ownership disposal requires expected finalizing callback".into());
            }
        }
        Ok(())
    }
    fn finish_dealloc(&mut self, a: u64) -> Result<()> {
        let s = self.ownership.as_mut().ok_or("ownership state absent")?;
        if s.callbacks.last() != Some(&a)
            || !matches!(
                self.objects.as_ref().unwrap().slot(a),
                Ok(Some((slot, _))) if self.objects.as_ref().unwrap().rows[slot].lifetime == Lifetime::Retired
            )
        {
            return Err("guest dealloc returned without exactly one final disposal".into());
        }
        s.callbacks.pop();
        Ok(())
    }
}
impl Plan {
    pub(crate) fn ownership_enabled(&self) -> bool {
        self.runtime.ownership.is_some()
    }
    fn immortal(&self, a: u64) -> bool {
        a == 0 || self.constants.objects.contains(&a)
    }
    pub(crate) fn dealloc_target(&self, class: u64) -> Result<(u64, u64)> {
        let class = self
            .classes
            .iter()
            .find(|c| c.address == class)
            .ok_or("unregistered ownership class")?;
        let selector = self.dealloc_selector.ok_or("missing guest dealloc hook")?;
        let imp = self
            .method(class, false, selector)
            .map_err(|_| "missing guest dealloc hook")?;
        Ok((selector, imp))
    }
    fn preflight_pop(&self, memory: &Memory, token: u64) -> Result<usize> {
        let s = memory.ownership.as_ref().ok_or("ownership state absent")?;
        let pool = s
            .pools
            .last()
            .filter(|p| p.token == token)
            .ok_or("invalid or non-top autorelease pool token")?;
        let mut releases = BTreeMap::<usize, u32>::new();
        for &a in s.queue.get(pool.begin..).ok_or("invalid drain boundary")? {
            let (i, n) = memory.strong(a)?;
            let count = releases.entry(i).or_insert(0);
            *count = count
                .checked_add(1)
                .filter(|&v| v <= n)
                .ok_or("deferred releases exceed strong count")?;
            if *count == n {
                self.dealloc_target(memory.objects.as_ref().unwrap().rows[i].class)?;
            }
        }
        Ok(pool.begin)
    }
    fn release_owned(&self, memory: &mut Memory, a: u64) -> Result<Action> {
        if self.immortal(a) {
            return Ok(Action::Return(0));
        }
        let (i, n) = memory.strong(a)?;
        if n > 1 {
            memory.objects.as_mut().unwrap().rows[i].lifetime = Lifetime::Live(n - 1);
            return Ok(Action::Return(0));
        }
        // Resolve and validate the hook before publishing the zero-count transition.
        let class = memory.objects.as_ref().unwrap().rows[i].class;
        let (selector, imp) = self.dealloc_target(class)?;
        if memory.ownership.as_ref().unwrap().callbacks.len() >= self.arena.dealloc_depth {
            return Err(format!(
                "dealloc nesting exceeds depth {}",
                self.arena.dealloc_depth
            ));
        }
        memory.objects.as_mut().unwrap().rows[i].lifetime = Lifetime::Finalizing;
        memory.ownership.as_mut().unwrap().callbacks.push(a);
        Ok(Action::Dealloc {
            object: a,
            selector,
            imp,
            drained: false,
        })
    }
    pub(crate) fn finish_dealloc(&self, memory: &mut Memory, object: u64) -> Result<()> {
        self.check_memory(memory)?;
        memory.finish_dealloc(object)
    }
    pub(crate) fn drain_next(&self, memory: &mut Memory) -> Result<Action> {
        self.check_memory(memory)?;
        loop {
            let s = memory.ownership.as_ref().ok_or("ownership state absent")?;
            let Some(begin) = s.drain else {
                return Ok(Action::Return(0));
            };
            if !s.callbacks.is_empty() {
                return Err("lifecycle reentrancy unsupported".into());
            }
            if s.queue.len() == begin {
                let s = memory.ownership.as_mut().unwrap();
                s.pools.pop();
                s.drain = None;
                return Ok(Action::Return(0));
            }
            let a = *s.queue.last().ok_or("invalid drain boundary")?;
            // A failing release keeps this entry pending. No count is changed before hook checks.
            let action = self.release_owned(memory, a)?;
            memory.ownership.as_mut().unwrap().queue.pop();
            if let Action::Dealloc {
                object,
                selector,
                imp,
                ..
            } = action
            {
                return Ok(Action::Dealloc {
                    object,
                    selector,
                    imp,
                    drained: true,
                });
            }
        }
    }
    pub(crate) fn ownership_trap(
        &self,
        memory: &mut Memory,
        pc: u64,
        w: u32,
        x0: u64,
        register_argument: u64,
    ) -> Result<Action> {
        let op = self
            .runtime
            .ownership
            .ok_or("unregistered ownership trap")?
            .index(pc, w)?;
        self.check_memory(memory)?;
        let (kind, register) = bridge(op);
        // Releases, retains and autoreleases of other objects may run inside a
        // dealloc (nested deallocs stack up); pool push/pop may not.
        if matches!(kind, Kind::Push | Kind::Pop) && memory.ownership_busy() {
            return Err("lifecycle reentrancy unsupported".into());
        }
        if kind == Kind::Push {
            let s = memory.ownership.as_mut().ok_or("ownership state absent")?;
            if s.pools.len() == MAX_POOLS {
                return Err("autorelease pool cap".into());
            }
            let generation = s
                .next_token
                .checked_add(1)
                .ok_or("autorelease token overflow")?;
            let token = TOKEN_BASE + u64::from(generation) * 8;
            s.pools.push(Pool {
                token,
                begin: s.queue.len(),
            });
            s.next_token = generation;
            return Ok(Action::Return(token));
        }
        if kind == Kind::Pop {
            let begin = self.preflight_pop(memory, x0)?;
            memory.ownership.as_mut().unwrap().drain = Some(begin);
            return self.drain_next(memory);
        }
        let a = if register.is_some() {
            register_argument
        } else {
            x0
        };
        if self.immortal(a) {
            return Ok(Action::Return(if kind == Kind::Release { 0 } else { a }));
        }
        if kind == Kind::Release {
            return self.release_owned(memory, a);
        }
        let (i, n) = memory.strong(a)?;
        let retain = matches!(
            kind,
            Kind::Retain | Kind::RetainAutorelease | Kind::Claim | Kind::RetainAutoreleased
        );
        let enqueue = matches!(kind, Kind::Autorelease | Kind::RetainAutorelease);
        let next = if retain {
            n.checked_add(1)
                .filter(|&v| v <= MAX_STRONG)
                .ok_or("strong count overflow")?
        } else {
            n
        };
        // Validate both halves before retain+enqueue: no partial count increment on failure.
        if enqueue {
            let s = memory.ownership.as_ref().unwrap();
            if s.pools.is_empty() {
                return Err("autorelease requires a pool".into());
            }
            if s.queue.len() == MAX_QUEUE {
                return Err("autorelease queue cap".into());
            }
        }
        memory.objects.as_mut().unwrap().rows[i].lifetime = Lifetime::Live(next);
        if enqueue {
            memory.ownership.as_mut().unwrap().queue.push(a);
        }
        Ok(Action::Return(a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn image() -> Image {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/bin/ownership/absolute/chained");
        let raw = std::fs::read(dir.join("client.macho")).unwrap();
        let libs = [
            "CoreFoundation.dylib",
            "Foundation.dylib",
            "libsable_objc.dylib",
            "libsable_system.dylib",
        ]
        .map(|n| std::fs::read(dir.join(n)).unwrap());
        Image::link_main(&raw, &libs.iter().map(Vec::as_slice).collect::<Vec<_>>()).unwrap()
    }
    fn service(plan: &Plan, m: &mut Memory, op: usize, a: u64) -> Result<Action> {
        plan.ownership_trap(
            m,
            plan.runtime.ownership.unwrap().entries[op],
            word(op),
            a,
            a,
        )
    }
    fn scalar(plan: &Plan, m: &mut Memory, op: usize, a: u64) -> u64 {
        match service(plan, m, op, a).unwrap() {
            Action::Return(n) => n,
            _ => panic!("unexpected callback"),
        }
    }
    pub(super) fn idx(m: &Memory, a: u64) -> usize {
        m.objects.as_ref().unwrap().slot(a).unwrap().unwrap().0
    }
    fn make(plan: &Plan, m: &mut Memory) -> u64 {
        let class = plan.classes.iter().find(|c| c.name == "NSString").unwrap();
        m.create_instance(class.address, 32, 64).unwrap()
    }
    fn snapshot(m: &Memory) -> String {
        format!("{:?}/{:?}", m.ownership, m.objects)
    }
    fn rejected_unchanged(plan: &Plan, m: &mut Memory, op: usize, a: u64) {
        let state = snapshot(m);
        let bytes = m.read(BASE, LENGTH).unwrap().to_vec();
        assert!(service(plan, m, op, a).is_err());
        assert_eq!(snapshot(m), state);
        assert_eq!(m.read(BASE, LENGTH).unwrap(), bytes);
    }
    #[test]
    fn continuation_boundaries_validate_metadata_before_ownership_effects() {
        let image = image();
        let plan = image.objc.as_ref().unwrap();
        let mut m = Memory::new(&image).unwrap();
        let token = scalar(plan, &mut m, 0, 0);
        let a = make(plan, &mut m);
        let b = make(plan, &mut m);
        scalar(plan, &mut m, 2, b);
        // Leave a second object's count decrements and disposal pending behind a.
        for object in [b, b, a] {
            scalar(plan, &mut m, 4, object);
        }
        assert!(
            matches!(service(plan, &mut m, 1, token).unwrap(), Action::Dealloc { object, .. } if object == a)
        );
        m.dispose_instance(a).unwrap();
        let metadata = plan
            .snapshots
            .iter()
            .map(|(address, _)| *address)
            .find(|&address| {
                m.regions.iter().any(|s| {
                    s.protection & 2 != 0
                        && s.address <= address
                        && address < s.address + s.bytes.len() as u64
                })
            })
            .expect("writable metadata snapshot");
        let mutations = [
            (metadata, "mutated ObjC metadata"),
            (plan.runtime.empty_cache, "mutated ObjC cache"),
        ];
        for (address, expected) in mutations {
            let original = m.read(address, 1).unwrap()[0];
            m.write(address, &[original ^ 1]).unwrap();
            let before = snapshot(&m);
            let arena = m.read(BASE, LENGTH).unwrap().to_vec();
            assert!(
                plan.finish_dealloc(&mut m, a)
                    .unwrap_err()
                    .contains(expected)
            );
            assert_eq!(snapshot(&m), before);
            assert_eq!(m.read(BASE, LENGTH).unwrap(), arena);
            m.write(address, &[original]).unwrap();
        }
        plan.finish_dealloc(&mut m, a).unwrap();
        // Check both a nonempty drain and the final pool-removal boundary.
        for pending_object in [Some(b), None] {
            for (address, expected) in mutations {
                let original = m.read(address, 1).unwrap()[0];
                m.write(address, &[original ^ 1]).unwrap();
                let before = snapshot(&m);
                let arena = m.read(BASE, LENGTH).unwrap().to_vec();
                assert!(plan.drain_next(&mut m).unwrap_err().contains(expected));
                assert_eq!(snapshot(&m), before);
                assert_eq!(m.read(BASE, LENGTH).unwrap(), arena);
                m.write(address, &[original]).unwrap();
            }
            if let Some(object) = pending_object {
                assert!(
                    matches!(plan.drain_next(&mut m).unwrap(), Action::Dealloc { object: actual, .. } if actual == object)
                );
                m.dispose_instance(object).unwrap();
                plan.finish_dealloc(&mut m, object).unwrap();
            } else {
                assert!(matches!(
                    plan.drain_next(&mut m).unwrap(),
                    Action::Return(0)
                ));
            }
        }
        m.ownership_complete().unwrap();
    }
    #[test]
    fn atomic_counts_caps_tokens_and_exact_owned_or_immortal_identities() {
        let image = image();
        let plan = image.objc.as_ref().unwrap();
        let mut m = Memory::new(&image).unwrap();
        let a = make(plan, &mut m);
        rejected_unchanged(plan, &mut m, 5, a); // retain+enqueue without pool
        for invalid in [1, a + 8, a + 128, plan.classes[0].address] {
            for op in [2, 3, 4, 5, 6, 7, 8] {
                rejected_unchanged(plan, &mut m, op, invalid);
            }
        }
        let literal = *plan.constants.objects.first().unwrap();
        for op in [2, 3, 4, 5, 6, 7, 8] {
            scalar(plan, &mut m, op, 0);
            scalar(plan, &mut m, op, literal);
        }
        assert_eq!(
            m.objects.as_ref().unwrap().rows[idx(&m, a)].lifetime,
            Lifetime::Live(1)
        );
        let token = scalar(plan, &mut m, 0, 0);
        let pool_storage = m.ownership.as_ref().unwrap().pools.as_ptr();
        let queue_storage = m.ownership.as_ref().unwrap().queue.as_ptr();
        let ledger = m.objects.as_ref().unwrap().rows.as_ptr();
        let arena = m
            .regions
            .iter()
            .find(|r| r.address == BASE)
            .unwrap()
            .bytes
            .as_ptr();
        scalar(plan, &mut m, 5, a);
        assert_eq!(
            m.objects.as_ref().unwrap().rows[idx(&m, a)].lifetime,
            Lifetime::Live(2)
        );
        assert_eq!(m.ownership.as_ref().unwrap().queue, [a]);
        for _ in 1..MAX_QUEUE {
            scalar(plan, &mut m, 5, a);
        }
        rejected_unchanged(plan, &mut m, 5, a);
        m.ownership.as_mut().unwrap().queue.clear();
        let i = idx(&m, a);
        m.objects.as_mut().unwrap().rows[i].lifetime = Lifetime::Live(MAX_STRONG);
        for op in [2, 5, 6, 7, 13] {
            rejected_unchanged(plan, &mut m, op, a);
        }
        for _ in 1..MAX_POOLS {
            scalar(plan, &mut m, 0, 0);
        }
        rejected_unchanged(plan, &mut m, 0, 0);
        rejected_unchanged(plan, &mut m, 1, token); // non-top
        rejected_unchanged(plan, &mut m, 1, token + 1);
        for _ in 0..MAX_POOLS {
            let t = m.ownership.as_ref().unwrap().pools.last().unwrap().token;
            scalar(plan, &mut m, 1, t);
        }
        rejected_unchanged(plan, &mut m, 1, token); // stale
        m.ownership.as_mut().unwrap().next_token = u32::MAX;
        rejected_unchanged(plan, &mut m, 0, 0);
        assert_eq!(m.ownership.as_ref().unwrap().pools.as_ptr(), pool_storage);
        assert_eq!(m.ownership.as_ref().unwrap().queue.as_ptr(), queue_storage);
        assert_eq!(m.objects.as_ref().unwrap().rows.as_ptr(), ledger);
        assert_eq!(
            m.regions
                .iter()
                .find(|r| r.address == BASE)
                .unwrap()
                .bytes
                .as_ptr(),
            arena
        );
    }
    #[test]
    fn zero_count_requires_hook_finalizing_callback_and_single_scrubbed_disposal() {
        let image = image();
        let plan = image.objc.as_ref().unwrap();
        let mut m = Memory::new(&image).unwrap();
        let a = make(plan, &mut m);
        assert!(m.dispose_instance(a).is_err());
        let mut missing = plan.clone();
        missing.dealloc_selector = None;
        rejected_unchanged(&missing, &mut m, 3, a);
        let t = scalar(plan, &mut m, 0, 0);
        scalar(plan, &mut m, 5, a);
        scalar(plan, &mut m, 3, a);
        let Action::Dealloc {
            object,
            selector,
            imp,
            drained: true,
        } = service(plan, &mut m, 1, t).unwrap()
        else {
            panic!("missing callback")
        };
        assert_eq!(object, a);
        assert!(image.contains_pc(imp));
        assert_eq!(selector, plan.dealloc_selector.unwrap());
        assert_eq!(
            m.objects.as_ref().unwrap().rows[idx(&m, a)].lifetime,
            Lifetime::Finalizing
        );
        assert!(plan.finish_dealloc(&mut m, a).is_err());
        for op in 0..NAMES.len() {
            assert!(service(plan, &mut m, op, a).is_err());
        }
        assert!(
            plan.trap(&mut m, plan.runtime.msg_send + 4, LOOKUP, a, selector, 0)
                .is_err()
        );
        // A dealloc may allocate, and releasing another object nests its dealloc.
        let r = plan.runtime.instances.unwrap();
        let class = plan.classes.iter().find(|c| c.name == "NSString").unwrap();
        let other = plan
            .trap(&mut m, r.create, instances::CREATE, class.address, 0, 0)
            .unwrap();
        assert_ne!(other, 0);
        assert!(m.dispose_instance(other).is_err());
        let nested = make(plan, &mut m);
        let Action::Dealloc {
            object,
            drained: false,
            ..
        } = service(plan, &mut m, 3, nested).unwrap()
        else {
            panic!("missing nested callback")
        };
        assert_eq!(object, nested);
        assert_eq!(m.ownership.as_ref().unwrap().callbacks, [a, nested]);
        // Only the innermost finalizing object may be disposed or finished.
        assert!(m.dispose_instance(a).is_err());
        assert!(plan.finish_dealloc(&mut m, nested).is_err());
        m.dispose_instance(nested).unwrap();
        assert!(plan.finish_dealloc(&mut m, a).is_err());
        plan.finish_dealloc(&mut m, nested).unwrap();
        // Pool push and pop stay rejected while a dealloc runs.
        assert!(service(plan, &mut m, 0, 0).is_err());
        m.write(a + 8, &[0xa5; 64]).unwrap();
        m.dispose_instance(a).unwrap();
        assert!(
            m.read(a, instances::SLOT_SIZE)
                .unwrap()
                .iter()
                .all(|&v| v == 0)
        );
        assert!(m.dispose_instance(a).is_err());
        assert!(m.instance_class(a).is_err());
        plan.finish_dealloc(&mut m, a).unwrap();
        assert!(plan.finish_dealloc(&mut m, a).is_err());
        assert!(matches!(
            plan.drain_next(&mut m).unwrap(),
            Action::Return(0)
        ));
        for op in [2, 3, 4, 5] {
            rejected_unchanged(plan, &mut m, op, a);
        }
        assert!(m.ownership_complete().is_err()); // deliberately live `other`
        // Forging an isa back into a quarantined row cannot resurrect it.
        m.write(a, &plan.classes[0].address.to_le_bytes()).unwrap();
        assert!(m.instance_class(a).is_err());
    }
}

#[cfg(test)]
mod fallback_trace_tests {
    use super::tests::idx;
    use super::*;
    #[test]
    fn ordinary_minimal_count_trace_and_invalid_drain_preflight() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/bin/ownership/absolute/chained");
        let raw = std::fs::read(dir.join("client.macho")).unwrap();
        let libs = [
            "CoreFoundation.dylib",
            "Foundation.dylib",
            "libsable_objc.dylib",
            "libsable_system.dylib",
        ]
        .map(|n| std::fs::read(dir.join(n)).unwrap());
        let image =
            Image::link_main(&raw, &libs.iter().map(Vec::as_slice).collect::<Vec<_>>()).unwrap();
        let plan = image.objc.as_ref().unwrap();
        let mut memory = Memory::new(&image).unwrap();
        let service = |m: &mut Memory, op: usize, a: u64| {
            plan.ownership_trap(
                m,
                plan.runtime.ownership.unwrap().entries[op],
                word(op),
                a,
                a,
            )
        };
        let Action::Return(token) = service(&mut memory, 0, 0).unwrap() else {
            panic!("pool token")
        };
        let class = plan
            .classes
            .iter()
            .find(|c| c.name == "NSString")
            .unwrap()
            .address;
        let a = memory.create_instance(class, 32, 17).unwrap();
        let check = |m: &Memory, n, q| {
            assert_eq!(
                m.objects.as_ref().unwrap().rows[idx(m, a)].lifetime,
                Lifetime::Live(n)
            );
            assert_eq!(m.ownership.as_ref().unwrap().queue.len(), q);
        };
        check(&memory, 1, 0);
        service(&mut memory, 4, a).unwrap();
        check(&memory, 1, 1);
        service(&mut memory, 7, a).unwrap();
        check(&memory, 2, 1);
        service(&mut memory, 5, a).unwrap();
        check(&memory, 3, 2);
        service(&mut memory, 8, a).unwrap();
        check(&memory, 2, 2);
        // A third queued release would underflow: pool pop validates all work before changing any state.
        memory.ownership.as_mut().unwrap().queue.push(a);
        let state = format!("{:?}/{:?}", memory.objects, memory.ownership);
        assert!(service(&mut memory, 1, token).is_err());
        assert_eq!(
            format!("{:?}/{:?}", memory.objects, memory.ownership),
            state
        );
        memory.ownership.as_mut().unwrap().queue.pop();
        let Action::Dealloc { object, .. } = service(&mut memory, 1, token).unwrap() else {
            panic!("final callback")
        };
        assert_eq!(object, a);
        memory.dispose_instance(a).unwrap();
        plan.finish_dealloc(&mut memory, a).unwrap();
        plan.drain_next(&mut memory).unwrap();
        memory.ownership_complete().unwrap();
        // A freshly created live row with an invalid count is never treated as an immortal or zero release.
        let b = memory.create_instance(class, 32, 0).unwrap();
        let i = idx(&memory, b);
        memory.objects.as_mut().unwrap().rows[i].lifetime = Lifetime::Live(0);
        for op in [2, 3, 4, 5, 6, 7, 8] {
            assert!(service(&mut memory, op, b).is_err());
        }
    }
}
