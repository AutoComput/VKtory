//! `VKB_OP_MEM=<hash prefix>[,<hash prefix>...]` (debug, read once): the title memory a draw or
//! dispatch can reach, for ops whose pipeline has a shader whose hash starts with one of the
//! prefixes, and where umem shows each 64 KiB block of it from at that moment: a VRAM copy
//! (umem `shadow`) or the title's host memory, with the VRAM-copy policy's view of the block
//! (vramcopy.rs). Owner vkback; reason: a few compute ops cost 50-240 ms on NVIDIA against 1-2 ms on
//! AMD, and the question is which memory they read and whether it is host memory; remove once
//! that is answered.
//!
//! An op is listed for the first [`FIRST`] matches per prefix, then once per prefix every
//! [`EVERY`] presents. Its lines go to the log at the next present (`at_present`, live/present.rs).
//! The prefix `builder` names every pipeline of the ray-tracing structure builder (rtcheck.rs).
//! `VKB_OP_MEM_EVERY=<presents>[:<ops>]` (debug, read once): every that many presents, up to
//! `<ops>` ops per prefix (default 1) recorded before the next present are listed; a range listed
//! already since that present is named again in one line.
//!
//! Each range's blocks say where they show from (a VRAM copy, card memory, host memory, no window),
//! what the VRAM-copy policy holds for them (a block written lately with why it cooled), why umem
//! gives the host ones no copy now (umem `WHY_NOT`), and the umem mapping its first block lies in.
//! Title addresses (at or above 4 GiB, mapped) in the op's root constants, in the first 4 KiB of
//! its constant views and root constant descriptors, and the record and count an ExecuteIndirect
//! reads are listed as ranges too.
//!
//! What the listing holds, as the op is recorded: the root descriptors the shaders take, the root
//! and view addresses handed in user words, the vertex and index buffers of a draw, and the buffer
//! views in the first [`WINDOW`] slots of each descriptor table the shaders take, and for a pipeline
//! that stores by address the ranges registered for the addresses its op is handed (addrstores.rs;
//! a structure view shows the registered range that holds it, else its first block). vkback does not
//! know a table's length (the translated interface names the table, not its ranges), so a table
//! may end before the window or reach past it. Not seen at all: addresses the shaders compute
//! themselves (from the memory base word, from words read out of memory, from heap indices in root
//! constants), and the title record an ExecuteIndirect clamp reads (the op reads vkback's copy).
//! Slot contents are kept from the slot writes ([`VulkanBackend::opmem_slot`], `forget`); a slot
//! nulled other than through a write keeps its last buffer view here.

use crate::addrstores::Target;
use crate::vramcopy::{Policy, Seen};
use crate::*;
use ash::vk::Handle;
use std::sync::{Mutex, OnceLock};

/// Ops listed per prefix at the start of the run.
const FIRST: u32 = 3;
/// Then one op per prefix every this many presents.
const EVERY: u64 = 300;
/// Slots looked at from each table's start.
const WINDOW: u32 = 64;
/// Bytes of a constant view read for title addresses.
const CONST_READ: usize = 4096;
/// Title addresses listed per constant source.
const PTRS: usize = 16;
/// Blocks looked at per range (a larger range is cut, and says so).
const MAX_BLOCKS: u64 = 1 << 16;
const PAGE: u64 = crate::texwatch::PAGE;

/// A buffer view a slot shows: how it is bound, title address, length, whether the shader reads
/// vkback's copy of it (a view off its alignment, `exact`).
#[derive(Clone, Copy)]
struct SlotView {
    kind: u8,
    addr: u64,
    len: u64,
    copy: bool,
}

const KIND: [&str; 4] = ["read view", "unordered view", "constant view", "structure view"];

#[derive(Default)]
struct State {
    prefixes: Vec<String>,
    /// Ops still to list, per prefix.
    budget: Vec<u32>,
    /// Pipeline -> the prefixes its shaders match (empty: none).
    by_pipe: HashMap<u64, Vec<usize>>,
    slots: HashMap<u32, SlotView>,
    lines: Vec<String>,
    /// `VKB_OP_MEM_EVERY`: (presents, ops per prefix); the ranges listed since its last present.
    every: Option<(u64, u32)>,
    listed: HashSet<(u64, u64)>,
    /// The ExecuteIndirect being recorded: its record (address, bytes) and count address.
    indirect: Option<(u64, u64, Option<u64>)>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = state();
    let st = g.get_or_insert_with(|| {
        let prefixes: Vec<String> = crate::envc!("VKB_OP_MEM").unwrap_or("").split(',').map(|p| p.trim().to_ascii_lowercase()).filter(|p| !p.is_empty()).collect();
        let every = crate::envc!("VKB_OP_MEM_EVERY").ok().and_then(|v| {
            let (p, n) = v.split_once(':').unwrap_or((v, "1"));
            Some((p.trim().parse::<u64>().ok().filter(|&p| p > 0)?, n.trim().parse().unwrap_or(1)))
        });
        State { budget: vec![FIRST; prefixes.len()], prefixes, every, ..Default::default() }
    });
    f(st)
}

/// Whether `VKB_OP_MEM` names any prefix (read once).
#[inline]
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::envc!("VKB_OP_MEM").is_ok_and(|v| v.split(',').any(|p| !p.trim().is_empty())))
}

/// Slot `index` is written again: the buffer view it showed is gone (`slot_reset`).
pub(crate) fn forget(index: u32) {
    with(|st| st.slots.remove(&index));
}

/// At a present: the lines of the ops listed since the last one; every [`EVERY`] presents each
/// prefix may list one more op.
pub(crate) fn at_present(presents: u64) -> Vec<String> {
    if !on() {
        return Vec::new();
    }
    with(|st| {
        match st.every {
            Some((every, ops)) => {
                // The ops recorded before the next present only.
                let burst = presents.is_multiple_of(every);
                for b in &mut st.budget {
                    *b = if burst { ops } else { 0 };
                }
                st.listed.clear();
            }
            None if presents.is_multiple_of(EVERY) => {
                for b in &mut st.budget {
                    *b = (*b).max(1);
                }
            }
            None => {}
        }
        std::mem::take(&mut st.lines)
    })
}

/// An ExecuteIndirect is being recorded: its record at title address `args` (`len` bytes) and its
/// count at `count` (lib.rs `execute_indirect`).
pub(crate) fn indirect(args: u64, len: u64, count: Option<u64>) {
    with(|st| st.indirect = Some((args, len, count)));
}

/// Where the blocks of one range are shown from, and what the policy holds for them.
#[derive(Default)]
struct Look {
    blocks: u64,
    vram: (u64, u64),
    host: (u64, u64),
    /// Blocks no window shows (not committed): (blocks, bytes).
    none: (u64, u64),
    /// Host blocks that are card memory (VRAM, umem `card`): (blocks, bytes).
    card: (u64, u64),
    copied: u64,
    watching: u64,
    hot: [u64; Policy::HOT_WHY.len()],
    /// Host blocks by why umem gives them no copy now (umem `WHY_NOT`).
    why_not: [u64; umem::WHY_NOT.len()],
    /// The umem mapping of the first block shown, and how many mappings show the range.
    place: Option<umem::BlockPlace>,
    maps: u64,
    wet: [u64; Policy::WHY.len()],
    unknown: u64,
    cut: bool,
}

impl Look {
    fn line(&self) -> String {
        let wet: u64 = self.wet.iter().sum();
        let list = |names: &[&str], n: &[u64]| n.iter().enumerate().filter(|e| *e.1 != 0).map(|(i, c)| format!("{} {c}", names[i])).collect::<Vec<_>>().join(", ");
        let why = list(&Policy::WHY, &self.wet);
        let hot: u64 = self.hot.iter().sum();
        let hot_why = list(&Policy::HOT_WHY, &self.hot);
        let place = self.place.map_or("no mapping".into(), |p| {
            format!("first block in umem mapping {:#x}+{:#x} (umem block {}, {}{}, chunk off {:#x}), {} mapping(s)", p.map, p.len, p.block, p.kind.map_or("?".into(), |k| format!("{k:?}")), if p.cpu { "" } else { ", GPU-only" }, p.chunk_off, self.maps)
        });
        format!(
            "blocks {}{}: VRAM copy {} ({:#x} B), card memory {} ({:#x} B), host {} ({:#x} B; umem: {}), not shown {} | policy: copied {}, watching {}, written lately {hot}{}, GPU-written {wet}{}, unknown {} | {place}",
            self.blocks,
            if self.cut { " (cut)" } else { "" },
            self.vram.0, self.vram.1, self.card.0, self.card.1, self.host.0 - self.card.0, self.host.1 - self.card.1,
            list(&umem::WHY_NOT, &self.why_not),
            self.none.0,
            self.copied, self.watching,
            if hot_why.is_empty() { String::new() } else { format!(" ({hot_why})") },
            if why.is_empty() { String::new() } else { format!(" ({why})") },
            self.unknown
        )
    }
}

/// The op's totals, in bytes.
#[derive(Default)]
struct Totals {
    ranges: u64,
    vram: u64,
    host: u64,
    none: u64,
    ours: u64,
}

impl VulkanBackend {
    /// A buffer view is written into slot `index` (`write_buffer`, `write_structure_view`): kind 0
    /// read, 1 unordered, 3 structure; `cbv` a constant view.
    pub(crate) fn opmem_slot(&mut self, index: u32, kind: u32, cbv: bool, addr: u64, len: u64) {
        let copy = kind != 3 && addr != 0 && !addr.is_multiple_of(self.view_align(cbv));
        let kind = if cbv { 2 } else { kind.min(3) as u8 };
        with(|st| st.slots.insert(index, SlotView { kind, addr, len, copy }));
    }

    fn look(&self, addr: u64, len: u64) -> Look {
        let mut l = Look::default();
        let end = addr.saturating_add(len.max(1));
        let (b0, mut b1) = (addr / PAGE, end.div_ceil(PAGE));
        if b1 - b0 > MAX_BLOCKS {
            b1 = b0 + MAX_BLOCKS;
            l.cut = true;
        }
        let shown: Vec<usize> = (b0..b1).map(|b| (b * PAGE) as usize).collect();
        let places = self.tm.as_ref().map_or_else(Vec::new, |t| t.m.shadow_why_not(&shown));
        let mut last_map = None;
        for b in b0..b1 {
            let bytes = end.min((b + 1) * PAGE) - addr.max(b * PAGE);
            l.blocks += 1;
            let (c, n) = self.tm.as_ref().map_or((0, 0), |t| t.m.shadow_count((b * PAGE) as usize, PAGE));
            let e = if n == 0 { &mut l.none } else if c != 0 { &mut l.vram } else { &mut l.host };
            e.0 += 1;
            e.1 += bytes;
            if let Some(&(why, place)) = places.get((b - b0) as usize) {
                if n != 0 && c == 0 {
                    l.why_not[why as usize] += 1;
                    if why == 4 {
                        l.card.0 += 1;
                        l.card.1 += bytes;
                    }
                }
                if let Some(p) = place {
                    l.place.get_or_insert(p);
                    if last_map != Some(p.map) {
                        last_map = Some(p.map);
                        l.maps += 1;
                    }
                }
            }
            match self.vc.seen(b) {
                Seen::Copied => l.copied += 1,
                Seen::Watching => l.watching += 1,
                Seen::Hot(w) => l.hot[w.min(Policy::HOT_WHY.len() - 1)] += 1,
                Seen::Wet(w) => l.wet[w.min(Policy::WHY.len() - 1)] += 1,
                Seen::Unknown => l.unknown += 1,
            }
        }
        l
    }

    /// The length a root address reaches: to the end of the buffer resource that holds it (a
    /// constant view at most 64 KiB); `None` when no buffer resource holds it.
    fn root_len(&self, addr: u64, constant: bool) -> Option<u64> {
        let reach = self.buffers.values().filter(|&&(b, s)| addr >= b && addr < b + s).map(|&(b, s)| b + s - addr).max()?;
        Some(if constant { reach.min(64 << 10) } else { reach })
    }

    fn range_line(&self, out: &mut Vec<String>, t: &mut Totals, how: &str, addr: u64, len: u64) {
        if !with(|st| st.every.is_none() || st.listed.insert((addr, len))) {
            t.ranges += 1;
            out.push(format!("opmem   {how} {addr:#x}+{len:#x}: listed above since the last listing present"));
            return;
        }
        let l = self.look(addr, len);
        t.ranges += 1;
        t.vram += l.vram.1;
        t.host += l.host.1 - l.card.1;
        t.none += l.none.1;
        out.push(format!("opmem   {how} {addr:#x}+{len:#x}: {}", l.line()));
    }

    fn root_line(&self, out: &mut Vec<String>, t: &mut Totals, how: &str, addr: Option<u64>, constant: bool) {
        match addr {
            None => out.push(format!("opmem   {how}: not set (the zero buffer, vkback memory)")),
            Some(a) if self.tm.as_ref().and_then(|m| m.device_address(a)).is_none() => out.push(format!("opmem   {how} {a:#x}: no title memory there (the zero buffer, vkback memory)")),
            Some(a) => match self.root_len(a, constant) {
                Some(len) => self.range_line(out, t, &format!("{how} (to its buffer's end{})", if constant { ", at most 64 KiB" } else { "" }), a, len),
                None => self.range_line(out, t, &format!("{how} (length unknown: no buffer resource holds it; its block only)"), a, 1),
            },
        }
    }

    fn slot_line(&self, out: &mut Vec<String>, t: &mut Totals, how: &str, v: SlotView) {
        let k = KIND[v.kind as usize];
        if v.addr == 0 {
            out.push(format!("opmem   {how} {k}: null"));
        } else if v.kind == 3 {
            // The range a store by address registered that holds it, else its first block (its
            // length is not known here).
            match self.vc.by_address.registered(v.addr) {
                Some((s, e)) => self.range_line(out, t, &format!("{how} {k} at {:#x}, nodes walked by address; the range stores by address registered over it:", v.addr), s, e - s),
                None => self.range_line(out, t, &format!("{how} {k} at {:#x}, nodes walked by address; no store by address registered over it; its first block:", v.addr), v.addr, 1),
            }
        } else if v.copy {
            t.ours += v.len;
            out.push(format!("opmem   {how} {k} {:#x}+{:#x}: off its alignment, the shader reads vkback's copy (copied from title memory before the op)", v.addr, v.len));
        } else {
            self.range_line(out, t, &format!("{how} {k}"), v.addr, v.len);
            if v.kind == 2 {
                self.const_pointers(out, t, &format!("{how} {k} at {:#x}", v.addr), v.addr, v.len.min(CONST_READ as u64));
            }
        }
    }

    /// Title addresses in the first `len` bytes at `addr` (read now from the title's pages).
    fn const_pointers(&self, out: &mut Vec<String>, t: &mut Totals, how: &str, addr: u64, len: u64) {
        let mut b = vec![0u8; (len.min(CONST_READ as u64) as usize) & !3];
        if b.is_empty() {
            return;
        }
        if !crate::selfread::Peeker::new().is_some_and(|p| p.peek(addr, &mut b)) {
            out.push(format!("opmem   {how}: {} bytes not readable for title addresses", b.len()));
            return;
        }
        let w: Vec<u32> = b.chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        self.pointer_lines(out, t, &format!("{how} (first {} bytes)", b.len()), &w);
    }

    /// Two words in a row of `w` that make a mapped title address at or above 4 GiB: each listed with
    /// the range a store by address registered over it, else to its buffer resource's end, else its
    /// block.
    fn pointer_lines(&self, out: &mut Vec<String>, t: &mut Totals, how: &str, w: &[u32]) {
        let Some(tm) = self.tm.as_ref() else { return };
        let mut seen: Vec<u64> = Vec::new();
        for (i, p) in w.windows(2).enumerate() {
            let a = u64::from(p[0]) | u64::from(p[1]) << 32;
            if !(1 << 32..1 << umem::TITLE_ADDRESS_BITS).contains(&a) || seen.contains(&a) || tm.device_address(a).is_none() {
                continue;
            }
            seen.push(a);
            if seen.len() > PTRS {
                out.push(format!("opmem   {how}: more title addresses not listed"));
                break;
            }
            let at = format!("{how} dword {i}: title address {a:#x}");
            match (self.vc.by_address.registered(a), self.root_len(a, false)) {
                (Some((s, e)), _) => self.range_line(out, t, &format!("{at}; the range stores by address registered over it:"), s, e - s),
                (None, Some(len)) => self.range_line(out, t, &format!("{at}; to its buffer's end:"), a, len),
                (None, None) => self.range_line(out, t, &format!("{at}; no buffer resource holds it; its block:"), a, 1),
            }
        }
    }

    /// `push_block` (`op_stores`): the op about to be recorded, listed when its pipeline matches a
    /// prefix and the prefix has ops left to list. `stores`: the ranges registered for the
    /// addresses it is handed when its pipeline stores by address (addrstores.rs), `None` when not.
    pub(crate) fn op_mem(&mut self, stage: Stage, trs: &[Translated], stores: Option<&[Target]>) {
        let id = self.rec.cur_pipeline;
        let shaders: Vec<(String, String)> = self.pipelines.get(&id).map(|p| p.shaders.iter().map(|(st, x)| (st.clone(), self.cfg.shaders.get(*x as usize).map_or_else(|| "?".into(), |s| s.1.clone()))).collect()).unwrap_or_default();
        let builder = self.builders.contains(&id);
        let picked = with(|st| {
            let indirect = st.indirect.take();
            let prefixes = &st.prefixes;
            let hit = st.by_pipe.entry(id).or_insert_with(|| (0..prefixes.len()).filter(|&i| (builder && prefixes[i] == "builder") || shaders.iter().any(|s| s.1.to_ascii_lowercase().starts_with(&prefixes[i]))).collect()).clone();
            if hit.is_empty() || hit.iter().all(|&i| st.budget[i] == 0) {
                return None;
            }
            for &i in &hit {
                st.budget[i] = st.budget[i].saturating_sub(1);
            }
            let names: Vec<String> = hit.iter().map(|&i| st.prefixes[i].clone()).collect();
            Some((names, st.slots.clone(), indirect))
        });
        let Some((hit, slots, indirect)) = picked else { return };
        let compute = matches!(stage, Stage::Compute);
        let kind = if compute { "dispatch" } else { "draw" };
        let mut out = vec![format!(
            "opmem: present {} {kind} pipeline {id:#x} shaders [{}] (prefix {}); listed: root descriptors, root and view addresses in user words, vertex and index buffers, buffer views in the first {WINDOW} slots of each descriptor table (a table's length is not known here: it may end before them or reach past them); not seen: addresses the shaders compute or read from memory themselves",
            self.present_no,
            shaders.iter().map(|(s, h)| format!("{s} {h}")).collect::<Vec<_>>().join(", "),
            hit.join(",")
        )];
        let mut t = Totals::default();
        let (mut roots, mut tables, mut words) = (Vec::new(), Vec::new(), Vec::new());
        let (mut base_word, mut heap_word) = (false, false);
        for tr in trs {
            for &(c, slot) in &tr.roots {
                if !roots.contains(&(c, slot)) {
                    roots.push((c, slot));
                }
            }
            for u in &tr.user_words {
                match u.root {
                    2 if !tables.contains(&u.slot) => tables.push(u.slot),
                    4 | 5 => heap_word = true,
                    r if r >= 6 => match r - 6 {
                        0x100 => base_word = true,
                        // Both halves of an address name one range: a view's slot, or a root view.
                        0x101 | 0x102 if !words.contains(&(false, u.slot, u.dword)) => words.push((false, u.slot, u.dword)),
                        0x104 | 0x105 if !words.contains(&(true, u.slot, 0)) => words.push((true, u.slot, 0)),
                        _ => {}
                    },
                    _ => {}
                }
            }
        }
        if base_word {
            out[0].push_str("; the shaders take the memory base (user word 0x100): what they reach through it is not listed");
        }
        if heap_word {
            out[0].push_str("; the shaders index a whole heap: not listed");
        }
        match stores {
            None => out.push("opmem   stores by address: none (no program of the pipeline stores by address: victory-gpu's flag)".into()),
            Some([]) => out.push("opmem   stores by address: the pipeline stores by address; no address among the ones it is handed (or VRAM copies are off)".into()),
            Some(ts) => {
                for x in ts {
                    self.range_line(&mut out, &mut t, &format!("stores by address: {} {:#x} registered whole ({})", x.src, x.at, x.bound.text()), x.start, x.end - x.start);
                }
            }
        }
        for (c, slot) in roots {
            if (c, slot) == ('s', 255) {
                t.ours += self.strides.as_ref().map_or(0, |b| b.size);
                out.push("opmem   stride table (t255): vkback memory".into());
                continue;
            }
            let what = match c { 'c' => "constant", 's' => "read", 'u' => "unordered", _ => "?" };
            self.root_line(&mut out, &mut t, &format!("root descriptor {c}{slot} ({what})"), self.rec.root_view(stage, slot), c == 'c');
            if c == 'c'
                && let Some(a) = self.rec.root_view(stage, slot)
            {
                self.const_pointers(&mut out, &mut t, &format!("root descriptor c{slot} at {a:#x}"), a, CONST_READ as u64);
            }
        }
        for (slot, w) in self.rec.all_root_consts().into_iter().filter(|(k, _)| k.0 == stage).map(|(k, w)| (k.1, w)) {
            out.push(format!("opmem   root constants {slot}: {}", w.iter().map(|x| format!("{x:x}")).collect::<Vec<_>>().join(",")));
            self.pointer_lines(&mut out, &mut t, &format!("root constants {slot}"), &w);
        }
        if let Some((args, len, count)) = indirect {
            let mut b = [0u8; 20];
            let words = crate::selfread::Peeker::new().filter(|p| p.peek(args, &mut b[..len.min(20) as usize])).map_or("unreadable".into(), |_| b[..len.min(20) as usize].chunks(4).map(|c| format!("{:x}", u32::from_le_bytes(c.try_into().unwrap()))).collect::<Vec<_>>().join(","));
            self.range_line(&mut out, &mut t, &format!("ExecuteIndirect record (words {words})"), args, len);
            if let Some(c) = count {
                let mut n = [0u8; 4];
                let v = crate::selfread::Peeker::new().filter(|p| p.peek(c, &mut n)).map_or("unreadable".into(), |_| format!("{:x}", u32::from_le_bytes(n)));
                self.range_line(&mut out, &mut t, &format!("ExecuteIndirect count (now {v})"), c, 4);
            }
        }
        for (root, slot, dword) in words {
            if root {
                self.root_line(&mut out, &mut t, &format!("root address word (root {slot})"), self.rec.root_view(stage, slot), false);
                continue;
            }
            let at = self.rec.root_table(stage, slot) + u64::from(dword) * 4;
            match self.slot_index(at).and_then(|i| slots.get(&i).map(|v| (i, *v))) {
                Some((i, v)) => self.slot_line(&mut out, &mut t, &format!("view address word (table {slot} dword {dword}, slot {i})"), v),
                None => out.push(format!("opmem   view address word (table {slot} dword {dword}, slot address {at:#x}): no buffer view known there")),
            }
        }
        // Images the table windows show (by raw handle), and which are bound in place over title memory.
        let in_place: HashSet<u64> = self.images.values().filter(|i| i.mem == vk::DeviceMemory::null() && !self.arena_of.contains_key(&i.image)).map(|i| i.image.as_raw()).collect();
        let mut imgs: HashSet<u64> = HashSet::default();
        for slot in tables {
            let handle = self.rec.root_table(stage, slot);
            let Some(base) = (handle != 0).then(|| self.slot_index(handle)).flatten() else {
                out.push(format!("opmem   table {slot} at {handle:#x}: not set or outside the view heaps (a sampler table)"));
                continue;
            };
            let (mut views, mut images, mut other) = (0, 0, 0);
            for i in base..base + WINDOW {
                if let Some(&v) = slots.get(&i) {
                    views += 1;
                    self.slot_line(&mut out, &mut t, &format!("table {slot} slot {i} (+{})", i - base), v);
                } else if let Some(&img) = self.shown.0.get(i as usize).filter(|&&m| m != 0) {
                    images += 1;
                    imgs.insert(img);
                } else {
                    other += 1;
                }
            }
            out.push(format!("opmem   table {slot} from slot {base}: of its first {WINDOW} slots {views} buffer views (above), {images} images, {other} null, samplers or not known"));
        }
        if !compute {
            for s in self.built.get(&id).map(|p| p.vb_slots).unwrap_or_default().iter() {
                if let Some(v) = self.rec.vertex_views[s as usize] {
                    self.range_line(&mut out, &mut t, &format!("vertex buffer {s}"), v.address, u64::from(v.size));
                }
            }
            if let Some(v) = self.rec.index_view {
                self.range_line(&mut out, &mut t, "index buffer (read if the draw is indexed)", v.address, u64::from(v.size));
            }
            let targets: Vec<u64> = self.rec.targets.iter().chain(self.rec.depth_target.iter()).map(|t| t.resource).collect();
            let placed = targets.iter().filter(|r| self.images.get(r).is_some_and(|i| in_place.contains(&i.image.as_raw()))).count();
            out.push(format!("opmem   render targets: {} ({placed} bound in place over title memory)", targets.len()));
        }
        let placed = imgs.iter().filter(|m| in_place.contains(m)).count();
        out.push(format!("opmem   images in the table windows: {} ({placed} bound in place over title memory; the rest vkback images, VRAM)", imgs.len()));
        out.push(format!(
            "opmem   total: {} ranges, {:#x} B reachable in title memory: VRAM copy {:#x} B, host {:#x} B, not shown {:#x} B; not title memory {:#x} B (vkback buffers; images not counted); ranges that overlap are counted once each",
            t.ranges, t.vram + t.host + t.none, t.vram, t.host, t.none, t.ours
        ));
        with(|st| st.lines.extend(out));
    }
}
