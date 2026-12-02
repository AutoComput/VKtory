//! Stores to title memory by computed address, registered with the VRAM-copy policy (vramcopy.rs)
//! before the op that makes them is recorded.
//!
//! Programs that store by address pick a view over the title window (flatviews.rs) by an address
//! they compute; the store reaches no descriptor the policy sees. Which programs do it is
//! victory-gpu's decision at the pipeline's creation (`victory_shader::emit::stores_by_address`:
//! a spilled user-data table, a `global_store_*`/`global_atomic_*`/`flat_store_*`/`flat_atomic_*`,
//! or code that does not decode), sent as flag 2 of `Call::PipelineBuilder`; every builder pipeline
//! (flag 1) counts too. In the title these are the ray-tracing structure builder's stages
//! (`XboxBvhBuilder.dll`); the walkers read by address and store through unordered views, which
//! register themselves (`write_buffer`, `root_view_seen`).
//!
//! What such an op may write: the memory at the addresses it is handed, at offsets the program
//! computes, which may reach below the address (`USER_ROOT_ADDRESS`, victory-shader shader.rs). The
//! builder's stages write their structure, scratch and size targets that way (learnings
//! struct-writer.md, gi-chain.md: the copy stage's destination is root 1, the instance encode's
//! structure is in constants slot 3, the tree writer's and the node stage's structure is root 0).
//! The addresses an op is handed ([`Src`]): root address words (user words 0x104/0x105), root
//! descriptors, view address words (0x101/0x102: a table view's address used as a pointer), and
//! two root-constant dwords the program reads that make a committed title address at or above
//! 4 GiB ([`constant_addresses`]). The length is not handed with any of them, so each target is
//! registered whole ([`Bound`]): every buffer resource that holds it, else every texture the GPU
//! may write that holds it (the memory `VKB_VRAM_COPY=4` lets take copies), else from the block
//! before it to [`REACH`] after it, which is counted in a note.
//!
//! Not seen: a store at an address the program reads out of memory (the builder's stages follow
//! addresses out of instance descriptions and headers to read them; the stores the learnings name
//! land at the addresses the stage is handed), and an address among root constants below 4 GiB
//! (two dwords of a count and a zero cannot be told from one).

use crate::fx::HashSet;
use crate::shader::Translated;
use frame::backend::Stage;
use std::collections::BTreeMap;

const PAGE: u64 = crate::texwatch::PAGE;
/// A target no resource holds: registered from the 64 KiB block before it to this many bytes after it.
pub(crate) const REACH: u64 = 16 << 20;
/// Targets resolved and registered that are kept (a hit skips the policy; cleared when larger).
const DONE_MAX: usize = 1 << 16;

/// Where an address an op is handed comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Src {
    /// A root descriptor of the push block (class, slot).
    Root(char, u32),
    /// A root address word (user word 0x104/0x105) of root slot `.0`.
    RootAddress(u32),
    /// A view address word (user word 0x101/0x102): table of root slot `.0`, its dword `.1`.
    ViewAddress(u32, u32),
    /// Root constants of slot `.0`, dwords `.1` and `.1 + 1`.
    Constant(u32, u32),
}

impl std::fmt::Display for Src {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Src::Root(c, s) => write!(f, "root descriptor {c}{s}"),
            Src::RootAddress(s) => write!(f, "root address word (root {s})"),
            Src::ViewAddress(t, d) => write!(f, "view address word (table {t} dword {d})"),
            Src::Constant(s, d) => write!(f, "root constants {s} dwords {d}-{}", d + 1),
        }
    }
}

/// What bounds the range registered for a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bound {
    /// The buffer resources that hold it (their hull: each holds the target).
    Buffer,
    /// The textures the GPU may write that hold it.
    Texture,
    /// No resource holds it: [`REACH`].
    Reach,
}

impl Bound {
    pub(crate) fn text(self) -> &'static str {
        match self {
            Bound::Buffer => "the buffer resources that hold it",
            Bound::Texture => "the GPU-written textures that hold it",
            Bound::Reach => "no resource holds it: the block before it to 16 MiB after it",
        }
    }
}

/// An address an op is handed and the title memory registered as written for it: `[start, end)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) src: Src,
    pub(crate) at: u64,
    pub(crate) start: u64,
    pub(crate) end: u64,
    pub(crate) bound: Bound,
}

/// The policy's record of stores by address (`Policy::by_address`).
#[derive(Default)]
pub(crate) struct AddrStores {
    /// Pipelines with a program that may store by address.
    pipes: HashSet<u64>,
    /// Title memory of the textures the GPU may write: start -> bytes (the longest made there). Kept
    /// when a texture goes: a range that outlives its texture registers more, never less.
    textures: BTreeMap<u64, u64>,
    longest: u64,
    /// Targets resolved and registered, by address: (start, end, bound). An entry goes when a
    /// resource is made over its address (another holder may reach further).
    done: BTreeMap<u64, (u64, u64, Bound)>,
    /// Targets registered, by [`Bound`] (buffer, texture, reach).
    pub(crate) counts: [u64; 3],
}

impl AddrStores {
    /// victory-gpu's flags for pipeline `id` (`Call::PipelineBuilder`).
    pub(crate) fn pipeline(&mut self, id: u64, stores: bool) {
        if stores {
            self.pipes.insert(id);
        } else {
            self.pipes.remove(&id);
        }
    }

    pub(crate) fn stores(&self, id: u64) -> bool {
        !self.pipes.is_empty() && self.pipes.contains(&id)
    }

    /// A resource of the title's over `[addr, addr + size)`; `texture`: a texture the GPU may write.
    pub(crate) fn resource(&mut self, addr: u64, size: u64, texture: bool) {
        if texture && size != 0 {
            let e = self.textures.entry(addr).or_insert(0);
            *e = (*e).max(size);
            self.longest = self.longest.max(size);
        }
        let gone: Vec<u64> = self.done.range(addr..addr.saturating_add(size.max(1))).map(|(&a, _)| a).collect();
        for a in gone {
            self.done.remove(&a);
        }
    }

    /// The smallest range registered for a target that holds `a` (`VKB_OP_MEM`'s structure views).
    pub(crate) fn registered(&self, a: u64) -> Option<(u64, u64)> {
        self.done.values().filter(|r| r.0 <= a && a < r.1).map(|r| (r.0, r.1)).min_by_key(|r| r.1 - r.0)
    }

    /// The hull of the GPU-written textures that hold `a`.
    fn texture_hull(&self, a: u64) -> Option<(u64, u64)> {
        hull(self.textures.range(a.saturating_sub(self.longest)..=a).map(|(&s, &n)| (s, n)), a)
    }
}

/// The hull of the ranges `(start, bytes)` that hold `a`: one range, since each holds `a`.
pub(crate) fn hull(ranges: impl Iterator<Item = (u64, u64)>, a: u64) -> Option<(u64, u64)> {
    ranges.filter(|&(s, n)| s <= a && a < s.saturating_add(n)).fold(None, |h, (s, n)| {
        let e = s.saturating_add(n);
        Some(h.map_or((s, e), |(hs, he): (u64, u64)| (hs.min(s), he.max(e))))
    })
}

/// The range registered for target `a`: the buffer hull, else the texture hull, else [`REACH`].
pub(crate) fn bound(a: u64, buffers: Option<(u64, u64)>, textures: Option<(u64, u64)>) -> (u64, u64, Bound) {
    match (buffers, textures) {
        (Some((s, e)), _) => (s, e, Bound::Buffer),
        (None, Some((s, e))) => (s, e, Bound::Texture),
        (None, None) => ((a / PAGE).saturating_sub(1) * PAGE, a.saturating_add(REACH), Bound::Reach),
    }
}

/// Addresses among the root constants a program reads (`read`: (slot, dword)): dwords `d` and `d + 1`
/// of one slot, both read, low then high, that make an address in `[4 GiB, 1 << TITLE_ADDRESS_BITS)`
/// for which `committed` holds. (slot, dword, address).
pub(crate) fn constant_addresses(read: &[(u32, u32)], value: impl Fn(u32, u32) -> u32, committed: impl Fn(u64) -> bool) -> Vec<(u32, u32, u64)> {
    let mut out = Vec::new();
    for &(slot, d) in read {
        if !read.contains(&(slot, d + 1)) {
            continue;
        }
        let a = u64::from(value(slot, d)) | u64::from(value(slot, d + 1)) << 32;
        if (1 << 32..1 << umem::TITLE_ADDRESS_BITS).contains(&a) && committed(a) && !out.iter().any(|o: &(u32, u32, u64)| o.2 == a) {
            out.push((slot, d, a));
        }
    }
    out
}

impl crate::VulkanBackend {
    /// Live: victory-gpu's flags for pipeline `id` (`Call::PipelineBuilder`): a stage of the
    /// structure builder (`builders`: rtcheck.rs), a program that may store by address. A builder
    /// stage stores by address whatever the flag says.
    pub fn set_builder(&mut self, id: u64, builder: bool, by_address: bool) {
        if builder {
            self.builders.insert(id);
        } else {
            self.builders.remove(&id);
        }
        self.vc.by_address.pipeline(id, builder || by_address);
    }

    /// `push_block`, before the op is recorded: the title memory an op of a pipeline that stores by
    /// address may write is registered (`vc_gpu_writes`, reason "stores by address"), so its
    /// copies go before the submission that carries the op; then `VKB_OP_MEM`'s listing.
    pub(crate) fn op_stores(&mut self, stage: Stage, trs: &[Translated]) {
        let stores = self.vc.by_address.stores(self.rec.cur_pipeline);
        let targets = if stores && self.vc.enabled() { self.addr_targets(stage, trs) } else { Vec::new() };
        if crate::opmem::on() {
            self.op_mem(stage, trs, stores.then_some(&targets[..]));
        }
    }

    /// The addresses the op is handed, each resolved to the range registered for it.
    fn addr_targets(&mut self, stage: Stage, trs: &[Translated]) -> Vec<Target> {
        let pipe = self.rec.cur_pipeline;
        if !self.builders.contains(&pipe) {
            self.note("stores by address outside the structure builder: the addresses the op is handed are registered, addresses it reads from memory are not", || format!("pipeline {pipe:#x}"));
        }
        let mut at: Vec<(Src, u64)> = Vec::new();
        let mut consts: Vec<(u32, u32)> = Vec::new();
        for tr in trs {
            for &(c, slot) in &tr.roots {
                if (c, slot) != ('s', 255)
                    && let Some(a) = self.rec.root_view(stage, slot)
                {
                    at.push((Src::Root(c, slot), a));
                }
            }
            for u in &tr.user_words {
                match u.root {
                    0 if !consts.contains(&(u.slot, u.dword)) => consts.push((u.slot, u.dword)),
                    r if r == 6 + 0x104 || r == 6 + 0x105 => {
                        if let Some(a) = self.rec.root_view(stage, u.slot) {
                            at.push((Src::RootAddress(u.slot), a));
                        }
                    }
                    r if r == 6 + 0x101 || r == 6 + 0x102 => {
                        let t = self.rec.root_table(stage, u.slot);
                        at.push((Src::ViewAddress(u.slot, u.dword), self.view_addr.get(t + u64::from(u.dword) * 4)));
                    }
                    _ => {}
                }
            }
        }
        let tm = self.tm.as_ref();
        let rec = &self.rec;
        for (slot, d, a) in constant_addresses(&consts, |s, d| rec.root_const(stage, s, d), |a| tm.is_some_and(|t| t.is_committed(a, 1))) {
            at.push((Src::Constant(slot, d), a));
        }
        let mut out: Vec<Target> = Vec::with_capacity(at.len());
        for (src, a) in at {
            if a == 0 || out.iter().any(|t| t.at == a) {
                continue;
            }
            let (start, end, b) = match self.vc.by_address.done.get(&a) {
                Some(&r) => r,
                None => {
                    let r = bound(a, hull(self.buffers.values().copied(), a), self.vc.by_address.texture_hull(a));
                    self.vc_gpu_writes(r.0, r.1 - r.0, crate::vramcopy::STORES_BY_ADDRESS);
                    self.vc.priority_target(a, r.0, r.1);
                    let s = &mut self.vc.by_address;
                    if s.done.len() >= DONE_MAX {
                        s.done.clear();
                    }
                    s.done.insert(a, r);
                    s.counts[r.2 as usize] += 1;
                    if r.2 == Bound::Reach {
                        self.note("stores by address: a target no resource holds, registered from the block before it to 16 MiB after it (its length is not known)", || format!("pipeline {pipe:#x} {src} {a:#x}"));
                    }
                    r
                }
            };
            out.push(Target { src, at: a, start, end, bound: b });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_two_dwords_read_low_then_high_at_or_above_4_gib() {
        // Slot 3: structure 0xd_5fdc_aa00, a count, then 0x10_1142_0100 (only its low dword read).
        let words: [(u32, u32, u32); 5] = [(3, 0, 0x5fdc_aa00), (3, 1, 0xd), (3, 2, 3268), (3, 3, 0), (3, 4, 0x1142_0100)];
        let value = |s: u32, d: u32| words.iter().find(|w| (w.0, w.1) == (s, d)).map_or(0, |w| w.2);
        let read: Vec<(u32, u32)> = words.iter().map(|w| (w.0, w.1)).collect();
        assert_eq!(constant_addresses(&read, value, |_| true), vec![(3, 0, 0xd_5fdc_aa00)], "(count, 0) is below 4 GiB; dword 4 has no high half read");
        assert!(constant_addresses(&read, value, |_| false).is_empty(), "not committed: no address");
        // Past the title window.
        let far = |_: u32, d: u32| if d == 0 { 0 } else { 0x40 };
        assert!(constant_addresses(&[(0, 0), (0, 1)], far, |_| true).is_empty());
    }

    #[test]
    fn a_target_is_registered_whole_by_what_holds_it() {
        let a = 0xd_5fdc_aa00;
        // Two buffers hold it, one does not: their hull.
        let bufs = [(0xd_5f00_0000, 0x100_0000), (0xd_5fdc_0000, 0x10_0000), (0xd_7000_0000, 0x1000)];
        assert_eq!(hull(bufs.into_iter(), a), Some((0xd_5f00_0000, 0xd_6000_0000)));
        assert_eq!(bound(a, hull(bufs.into_iter(), a), Some((0, u64::MAX))), (0xd_5f00_0000, 0xd_6000_0000, Bound::Buffer));
        let mut s = AddrStores::default();
        s.resource(0xd_5fd0_0000, 0x20_0000, true);
        s.resource(0xd_4000_0000, 0x1000, true);
        assert_eq!(s.texture_hull(a), Some((0xd_5fd0_0000, 0xd_5ff0_0000)));
        assert_eq!(bound(a, None, s.texture_hull(a)).2, Bound::Texture);
        // Nothing holds it: the block before it to REACH after it.
        assert_eq!(bound(a, None, None), (0xd_5fdb_0000, a + REACH, Bound::Reach));
    }

    #[test]
    fn a_resource_made_over_a_resolved_target_lets_it_be_resolved_again() {
        let mut s = AddrStores::default();
        s.done.insert(0x1_0000_0100, (0x1_0000_0000, 0x1_0100_0000, Bound::Reach));
        s.done.insert(0x2_0000_0000, (0x2_0000_0000, 0x2_0001_0000, Bound::Buffer));
        s.resource(0x1_0000_0000, 0x10_0000, false);
        assert!(!s.done.contains_key(&0x1_0000_0100));
        assert!(s.done.contains_key(&0x2_0000_0000));
    }

    #[test]
    fn a_pipeline_stores_by_address_as_its_last_record_says() {
        let mut s = AddrStores::default();
        assert!(!s.stores(7));
        s.pipeline(7, true);
        assert!(s.stores(7));
        s.pipeline(7, false);
        assert!(!s.stores(7));
    }
}
