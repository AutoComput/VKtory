//! Which blocks of title memory get a VRAM copy (umem `shadow`), and when a copy goes.
//!
//! A block (64 KiB of title memory) the GPU reads through a buffer view, or that lies in a buffer
//! resource, is a candidate ([`Policy::reads`]). The PE side is asked to guard it (the texture
//! watch's guards, `texwatch::GUARD_REQUESTS`); once it has gone [`QUIET`] without a write report it
//! is copied ([`Policy::tick`]). A write report for it ([`Policy::written`]) lets the copy go at once
//! and ends the guard; the block is watched again later, twice as late each time. A block the GPU
//! writes ([`Policy::gpu_writes`]: unordered views, copies into title memory, resources the GPU may
//! write) never gets a copy: its host pages are where the title's CPU reads the result.
//!
//! What this rests on: GPU writes into title memory go to a resource created for them (render
//! target, depth or unordered access), through an unordered view, or through a copy this backend
//! records. A shader store by address into any other memory would land in a copy and be lost.

use crate::fx::{HashMap, HashSet};
use crate::texwatch::{GUARD_REQUESTS, PAGE, UNGUARD};
use std::collections::{BTreeSet, VecDeque};
use std::time::{Duration, Instant};

/// A watched block is copied after this long without a write.
const QUIET: Duration = Duration::from_millis(1000);
/// A written block is watched again after this long, doubled each time up to `<< HEAT_MAX`.
const COOL: Duration = Duration::from_millis(2000);
const HEAT_MAX: u8 = 5;
/// Blocks copied per tick (a tick holds umem's state lock through the copy).
const PER_TICK: usize = 512;

#[derive(Clone, Copy)]
enum St {
    /// Guard asked for at this time; the times it was written before.
    Watching(Instant, u8),
    Copied(u8),
    /// Written; watched again when its entry in `Policy::retry` is due.
    Hot(u8),
}

/// A block as the policy sees it ([`Policy::seen`]); `Wet` with an index into `Policy::WHY`.
#[derive(Clone, Copy)]
pub(crate) enum Seen {
    Copied,
    Watching,
    Hot,
    Wet(usize),
    Unknown,
}

#[derive(Default)]
pub(crate) struct Policy {
    /// By block number (title address / 64 KiB).
    blocks: HashMap<u64, St>,
    /// Blocks the GPU writes, with what first wrote them (`WHY`).
    wet: HashMap<u64, u8>,
    /// Watching blocks in the order their guards were asked for.
    due: VecDeque<(Instant, u64)>,
    retry: BTreeSet<(Instant, u64)>,
    /// Backing block (the same for every view of a page) -> the block watched for it.
    by_backing: HashMap<u64, u64>,
    /// View ranges seen before (`reads` is called for every slot write).
    seen: HashSet<(u64, u64)>,
    out: Vec<(u64, u64)>,
    /// No copy fitted at this time: none tried again for a while.
    full: Option<Instant>,
    last_line: Option<Instant>,
    /// Blocks in `wet` by what first wrote them (`WHY`).
    wet_why: [u64; 6],
    pub(crate) copied: u64,
    pub(crate) let_go: u64,
    /// Copies made equal to written host pages, and the calls that did it (`carry`).
    pub(crate) refreshed: [u64; 2],
}

/// `VKB_VRAM_COPY` (ab, default on where title memory is host memory: Windows; `0` = no copies).
fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::envc!("VKB_VRAM_COPY").ok().map_or(cfg!(windows), |v| v.trim() != "0"))
}

/// `VKB_VRAM_COPY=3` (study, wrong on purpose; `5` = with `carry`): buffers the GPU writes through unordered views get
/// copies too, as if it only read them. What it writes then stays in VRAM: the title's CPU reads
/// the bytes from before the copy, and a CPU write there drops what the GPU wrote. For measuring
/// what the frame costs with those buffers in VRAM.
pub(crate) fn study() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::envc!("VKB_VRAM_COPY").is_ok_and(|v| matches!(v.trim(), "3" | "5")))
}

/// `VKB_VRAM_COPY=2`: a copy stays when the CPU writes its block. Each write report makes the copy
/// equal to the host pages again before the lists that follow it run (umem `shadow_refresh`), and
/// the PE side guards the block again as it takes the report, so the next write is told too. A
/// block the CPU writes every frame and the GPU reads is then read from VRAM all the same.
pub(crate) fn carry() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::envc!("VKB_VRAM_COPY").is_ok_and(|v| matches!(v.trim(), "2" | "5")))
}

fn blocks_of(addr: u64, len: u64) -> std::ops::Range<u64> {
    addr / PAGE..(addr.saturating_add(len.max(1)) + PAGE - 1) / PAGE
}

impl Policy {
    pub(crate) const WHY: [&'static str; 6] = ["unordered views", "copies", "readbacks, queries, labels", "textures in place", "buffers made for unordered access", "textures the GPU writes"];

    /// What the policy holds for block `b` (title address / 64 KiB), for `VKB_OP_MEM` (opmem.rs).
    pub(crate) fn seen(&self, b: u64) -> Seen {
        if let Some(&why) = self.wet.get(&b) {
            return Seen::Wet(why as usize);
        }
        match self.blocks.get(&b) {
            Some(St::Watching(..)) => Seen::Watching,
            Some(St::Copied(_)) => Seen::Copied,
            Some(St::Hot(_)) => Seen::Hot,
            None => Seen::Unknown,
        }
    }

    fn watch(&mut self, b: u64, heat: u8, now: Instant, backing: &dyn Fn(u64) -> Option<(u64, u64)>) {
        self.blocks.insert(b, St::Watching(now, heat));
        self.due.push_back((now, b));
        self.out.push((b * PAGE, PAGE));
        if let Some((back, _)) = backing(b * PAGE) {
            self.by_backing.insert(back / PAGE, b);
        }
    }

    /// The GPU reads `[addr, addr + len)` of title memory.
    pub(crate) fn reads(&mut self, addr: u64, len: u64, backing: &dyn Fn(u64) -> Option<(u64, u64)>) {
        if self.seen.len() > 1 << 20 {
            self.seen.clear();
        }
        if !on() || len == 0 || !self.seen.insert((addr, len)) {
            return;
        }
        let now = Instant::now();
        for b in blocks_of(addr, len) {
            if !self.wet.contains_key(&b) && !self.blocks.contains_key(&b) {
                self.watch(b, 0, now, backing);
            }
        }
    }

    /// The GPU writes `[addr, addr + len)` of title memory, now or later. Returns the ranges whose
    /// copies go (for `umem::Memory::shadow_demote`).
    #[must_use]
    pub(crate) fn gpu_writes(&mut self, addr: u64, len: u64, why: usize) -> Vec<(usize, u64)> {
        let mut gone = Vec::new();
        if !on() {
            return gone;
        }
        for b in blocks_of(addr, len) {
            if self.wet.contains_key(&b) {
                continue;
            }
            self.wet.insert(b, why as u8);
            self.wet_why[why] += 1;
            match self.blocks.remove(&b) {
                Some(St::Copied(_)) => {
                    gone.push(((b * PAGE) as usize, PAGE));
                    self.out.push((b * PAGE, PAGE | UNGUARD));
                    self.let_go += 1;
                }
                Some(St::Watching(..)) => self.out.push((b * PAGE, PAGE | UNGUARD)),
                Some(St::Hot(_)) | None => {}
            }
        }
        gone
    }

    /// The PE side reports `ranges` written by the CPU (any view of the pages).
    pub(crate) fn written(&mut self, ranges: &[(u64, u64)], backing: &dyn Fn(u64) -> Option<(u64, u64)>) {
        if self.blocks.is_empty() {
            return;
        }
        let now = Instant::now();
        for &(addr, len) in ranges {
            for b in blocks_of(addr, len) {
                let b = if self.blocks.contains_key(&b) {
                    b
                } else {
                    match backing(b * PAGE).and_then(|(back, _)| self.by_backing.get(&(back / PAGE))) {
                        Some(&o) => o,
                        None => continue,
                    }
                };
                let heat = match self.blocks.get(&b) {
                    Some(St::Watching(_, h)) => *h,
                    Some(St::Copied(h)) => {
                        self.let_go += 1;
                        *h
                    }
                    Some(St::Hot(_)) | None => continue,
                };
                self.blocks.insert(b, St::Hot(heat));
                self.out.push((b * PAGE, PAGE | UNGUARD));
                self.retry.insert((now + COOL * (1 << heat.min(HEAT_MAX)), b));
            }
        }
    }

    /// Watches the cooled blocks again and copies the quiet ones (`promote`: umem's
    /// `shadow_promote`, the blocks it copied). Sends the guard requests.
    pub(crate) fn tick(&mut self, promote: &dyn Fn(&[(usize, u64)]) -> u64, backing: &dyn Fn(u64) -> Option<(u64, u64)>) -> Option<String> {
        if !on() {
            return None;
        }
        let now = Instant::now();
        while let Some(&(t, b)) = self.retry.first() {
            if t > now {
                break;
            }
            self.retry.pop_first();
            if let Some(St::Hot(h)) = self.blocks.get(&b).copied() {
                self.watch(b, (h + 1).min(HEAT_MAX), now, backing);
            }
        }
        if self.full.is_none_or(|t| now.duration_since(t) > Duration::from_secs(5)) {
            self.full = None;
            let mut take: Vec<(u64, u8)> = Vec::new();
            while take.len() < PER_TICK {
                let Some(&(t, b)) = self.due.front() else { break };
                if now.duration_since(t) < if carry() { QUIET / 8 } else { QUIET } {
                    break;
                }
                self.due.pop_front();
                if let Some(St::Watching(since, h)) = self.blocks.get(&b).copied() {
                    if since == t {
                        take.push((b, h));
                    }
                }
            }
            if !take.is_empty() {
                take.sort_unstable();
                let mut ranges: Vec<(usize, u64)> = Vec::new();
                for &(b, _) in &take {
                    match ranges.last_mut() {
                        Some(l) if l.0 as u64 + l.1 == b * PAGE => l.1 += PAGE,
                        _ => ranges.push(((b * PAGE) as usize, PAGE)),
                    }
                }
                let n = promote(&ranges);
                if n == 0 {
                    // Nothing fits (or these cannot be copied): they stay watched, tried again later.
                    self.full = Some(now);
                    for &(b, h) in &take {
                        self.blocks.insert(b, St::Watching(now, h));
                        self.due.push_back((now, b));
                    }
                } else {
                    self.copied += n;
                    for &(b, h) in &take {
                        self.blocks.insert(b, St::Copied(h));
                    }
                }
            }
        }
        if !self.out.is_empty() {
            umem::lockwait::lock(&GUARD_REQUESTS).unwrap_or_else(|e| e.into_inner()).append(&mut self.out);
        }
        if self.last_line.is_none_or(|t| now.duration_since(t) > Duration::from_secs(5)) && !self.blocks.is_empty() {
            self.last_line = Some(now);
            let (mut w, mut c, mut h) = (0u64, 0u64, 0u64);
            for st in self.blocks.values() {
                match st {
                    St::Watching(..) => w += 1,
                    St::Copied(_) => c += 1,
                    St::Hot(_) => h += 1,
                }
            }
            return Some(format!("vram copies: blocks copied {c} ({} MB), watched {w}, written lately {h}, GPU-written {} ({}); copies made {} let go {} refreshed {} in {} calls",
                c * PAGE >> 20, self.wet.len(), Self::WHY.iter().zip(self.wet_why).map(|(w, n)| format!("{w} {n}")).collect::<Vec<_>>().join(", "), self.copied, self.let_go, self.refreshed[0], self.refreshed[1]));
        }
        None
    }
}

impl crate::VulkanBackend {
    pub(crate) fn vc_reads(&mut self, addr: u64, len: u64) {
        let tm = self.tm.as_ref();
        self.vc.reads(addr, len, &|a| tm.and_then(|t| t.backing(a)));
    }

    /// `why`: an index into `Policy::WHY` (the line's counts).
    pub(crate) fn vc_gpu_writes(&mut self, addr: u64, len: u64, why: usize) {
        if study() && why == 1 {
            return self.vc_reads(addr, len);
        }
        let gone = self.vc.gpu_writes(addr, len, why);
        if let (false, Some(t)) = (gone.is_empty(), self.tm.as_ref()) {
            t.m.shadow_demote(&gone);
        }
    }

    /// A resource of the title's at `addr`: a buffer the GPU does not write is read by it; what it
    /// may write (render target, depth, unordered access) never gets a copy.
    pub(crate) fn vc_resource(&mut self, addr: u64, size: u64, buffer: bool, flags: u32) {
        if flags & 7 != 0 && !study() {
            self.vc_gpu_writes(addr, size, if buffer { 4 } else { 5 });
        } else if buffer {
            self.vc_reads(addr, size);
        }
    }

    pub(crate) fn vc_written(&mut self, ranges: &[(u64, u64)]) {
        let Some(t) = self.tm.as_ref() else { return };
        let r: Vec<(usize, u64)> = ranges.iter().map(|&(a, l)| (a as usize, l)).collect();
        if carry() {
            let n = t.m.shadow_refresh(&r);
            if n != 0 {
                self.vc.refreshed[0] += n;
                self.vc.refreshed[1] += 1;
            }
            return;
        }
        t.m.shadow_demote(&r);
        self.vc.written(ranges, &|a| t.backing(a));
    }

    /// A line for the log every few seconds.
    pub(crate) fn vc_tick(&mut self) -> Option<String> {
        let t = self.tm.as_ref()?;
        self.vc.tick(&|r| t.m.shadow_promote(r), &|a| t.backing(a))
    }
}
