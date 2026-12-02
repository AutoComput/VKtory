//! Which blocks of title memory get a VRAM copy (umem `shadow`), and when a copy goes.
//!
//! A block (64 KiB of title memory) the GPU reads through a buffer view, or that lies in a buffer
//! resource, is a candidate ([`Policy::reads`]). The PE side is asked to guard it (the texture
//! watch's guards, `texwatch::GUARD_REQUESTS`); once it has gone [`QUIET`] without a write report it
//! is copied ([`Policy::tick`]). A write report for it ([`Policy::written`]) lets the copy go at once
//! and ends the guard; the block is watched again later, twice as late each time. A block the GPU
//! writes ([`Policy::gpu_writes`]: unordered views, copies into title memory, resources the GPU may
//! write) never gets a copy, through that address or any other showing the same pages: its host
//! pages are where the title's CPU reads the result.
//!
//! With [`carry`], the guard is asked for with `texwatch::REPORT`: the PE side tells the block as
//! written once its guard is up, and the block is copied at the first tick after that report
//! ([`Policy::armed`]), so no CPU write between the request and the guard goes unseen.
//!
//! With [`owned`] (carry as well), the GPU-written blocks of [`Policy::OWNED_WHY`] get copies too,
//! in VRAM the CPU writes (umem `shadow_own`): a write report sends only the 64-byte chunks of the
//! block that changed (umem `shadow_carry`), so what the GPU wrote elsewhere in the block stays.
//! The title's CPU does not see what shaders write into such a copy (through unordered views or
//! stores by address): its host pages keep the older bytes. Copies into title memory are recorded
//! into the host pages as well (`VulkanBackend::vc_copied`).
//!
//! What this rests on: GPU writes into title memory go to a resource created for them (render
//! target, depth or unordered access), through an unordered view (in a table or a root view),
//! through a copy this backend records, or by address from a program victory-gpu flags as storing
//! by address, at the addresses its op is handed (addrstores.rs). A store by address at an address
//! the program reads out of memory, into memory none of these name, would land in a copy and be
//! lost.

use crate::fx::{HashMap, HashSet};
use crate::texwatch::{GUARD_REQUESTS, PAGE, REPORT, UNGUARD};
use std::collections::{BTreeSet, VecDeque};
use std::time::{Duration, Instant};

/// A watched block is copied after this long without a write.
const QUIET: Duration = Duration::from_millis(1000);
/// A block whose guard was asked for longer ago than this without a report counts as stuck (the
/// log line; `VKB_VC_STUCK`).
const STUCK: Duration = Duration::from_secs(10);
/// A written block is watched again after this long, doubled each time up to `<< HEAT_MAX`.
const COOL: Duration = Duration::from_millis(2000);
const HEAT_MAX: u8 = 5;
/// Blocks copied per tick (a tick holds umem's state lock through the copy).
const PER_TICK: usize = 512;

#[derive(Clone, Copy)]
enum St {
    /// Guard asked for at this time; the times it was written before.
    Watching(Instant, u8),
    /// [`carry`]: told written after its guard was asked for, so the guard is up; copied next.
    Armed(u8),
    Copied(u8),
    /// Written; watched again when its entry in `Policy::retry` is due.
    Hot(u8),
}

/// A block as the policy sees it ([`Policy::seen`]); `Wet` with an index into `Policy::WHY`.
#[derive(Clone, Copy)]
pub(crate) enum Seen {
    Copied,
    Watching,
    /// With an index into `Policy::HOT_WHY`.
    Hot(usize),
    Wet(usize),
    Unknown,
}

/// What the policy asks of umem.
pub(crate) trait Shadows {
    /// Backing (address, bytes left) of title address `a` (`TitleMemory::backing`).
    fn backing(&self, a: u64) -> Option<(u64, u64)>;
    /// Copies the blocks of `ranges`; how many it copied (`shadow_promote`; `gpu`: blocks the GPU
    /// may have written, `shadow_promote_gpu_written`).
    fn promote(&self, ranges: &[(usize, u64)], gpu: bool) -> u64;
    /// Whether the block at title address `a` shows a copy now (`shadow_count`).
    fn shows_copy(&self, a: u64) -> bool;
    /// The copies umem holds (`Stats::shadow_blocks`).
    fn held(&self) -> u64;
    /// How many more blocks fit under umem's limit (`shadow_room`).
    fn room(&self) -> u64;
    /// Lets go of the copies of the blocks of `ranges` (`shadow_demote`).
    fn demote(&self, ranges: &[(usize, u64)]);
}

impl Shadows for crate::tmem::TitleMemory {
    fn backing(&self, a: u64) -> Option<(u64, u64)> {
        crate::tmem::TitleMemory::backing(self, a)
    }

    fn promote(&self, ranges: &[(usize, u64)], gpu: bool) -> u64 {
        if gpu { self.m.shadow_promote_gpu_written(ranges) } else { self.m.shadow_promote(ranges) }
    }

    fn shows_copy(&self, a: u64) -> bool {
        self.m.shadow_count(a as usize, PAGE).0 != 0
    }

    fn held(&self) -> u64 {
        self.m.stats().shadow_blocks
    }

    fn room(&self) -> u64 {
        self.m.shadow_room()
    }

    fn demote(&self, ranges: &[(usize, u64)]) {
        self.m.shadow_demote(ranges);
    }
}

#[derive(Default)]
pub(crate) struct Policy {
    /// By block number (title address / 64 KiB).
    blocks: HashMap<u64, St>,
    /// Blocks the GPU writes, with what first wrote them (`WHY`).
    wet: HashMap<u64, u8>,
    /// Backing blocks (backing address / 64 KiB) the GPU writes through some address: no address
    /// showing them gets a copy.
    wet_backing: HashSet<u64>,
    /// Hot blocks: why they cooled (an index into `HOT_WHY`).
    hot_why: HashMap<u64, u8>,
    /// Watching blocks in the order their guards were asked for.
    due: VecDeque<(Instant, u64)>,
    /// [`carry`]: blocks told written since their guard was asked for, in that order.
    armed: VecDeque<u64>,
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
    wet_why: [u64; WHYS],
    /// Pipelines that store by address and the targets their ops were handed (addrstores.rs).
    pub(crate) by_address: crate::addrstores::AddrStores,
    /// (on, carry) in place of `VKB_VRAM_COPY` (tests).
    mode: Option<(bool, bool)>,
    /// [`owned`]: whether umem made owned copies (`shadow_own`, asked once).
    owned: Option<bool>,
    /// [`owned`]: blocks the GPU writes that are candidates all the same: copied after a wait
    /// for the GPU work before (umem `shadow_promote_gpu_written`).
    gpu_owned: HashSet<u64>,
    /// Copies found gone in umem and watched again or forgotten.
    lost: u64,
    /// [`carry`]: blocks asked to be guarded with a report, and blocks armed by one (`VKB_VC_STUCK`).
    asked: u64,
    arms: u64,
    /// [`owned`]: blocks that got chunks, chunks and bytes carried since the last line.
    pub(crate) carried: [u64; 3],
    pub(crate) copied: u64,
    pub(crate) let_go: u64,
    /// Copies made equal to written host pages, and the calls that did it (`carry`).
    pub(crate) refreshed: [u64; 2],
    /// `VKB_VC_PRIORITY`: copies let go to make room for priority blocks.
    priority_let_go: u64,
    /// `VKB_VC_PRIORITY=stores`: the blocks of the targets of stores by address.
    prio: HashSet<u64>,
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
    *ON.get_or_init(|| crate::envc!("VKB_VRAM_COPY").is_ok_and(|v| matches!(v.trim(), "2" | "5" | "6")))
}

/// `VKB_VRAM_COPY=6` (ab, "owned"): [`carry`], with the copies in VRAM the CPU writes (umem
/// `shadow_own`), and the blocks the GPU writes for [`Policy::OWNED_WHY`] get copies too. A write
/// report sends the 64-byte chunks of the block whose bytes changed (umem `shadow_carry`), not the
/// whole block, so GPU-written chunks beside them stay. Without such VRAM it runs as `2` (umem
/// says so in the log).
pub(crate) fn owned() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::envc!("VKB_VRAM_COPY").is_ok_and(|v| v.trim() == "6"))
}

/// `VKB_VRAM_COPY=4` (ab): the title memory under a texture the GPU may write may get a copy.
fn textures_dry() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::envc!("VKB_VRAM_COPY").is_ok_and(|v| v.trim() == "4"))
}

mod census;
pub mod gpuview;
mod priority;
mod refused;
mod stuck;
use stuck::stuck_on;

/// Reasons a block is GPU-written (`Policy::WHY`).
const WHYS: usize = 7;
/// `Policy::WHY` index: an op of a program that stores by address (addrstores.rs).
pub(crate) const STORES_BY_ADDRESS: usize = 6;

/// `VKB_OWNED_TEST` (debug, for telling apart what a wrong picture with owned copies comes from):
/// 1 = a GPU copy into an owned block is not recorded into the host pages as well; 2 = blocks GPU
/// copies write into get no copy (they stay host memory); 3, 4, 5, 6 = the same for unordered views,
/// buffers made for unordered access, textures the GPU writes, stores by address; 7 = GPU
/// writes below 4 GiB get copies as well. Without it they stay host memory: the title's 32-bit
/// graphics reservation is there, whose blocks the CPU and the GPU both write every frame, and a
/// copy carried in chunks cannot hold both sides' bytes of a chunk (stretched triangles show).
fn owned_test() -> u8 {
    static T: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *T.get_or_init(|| crate::envc!("VKB_OWNED_TEST").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0))
}

fn blocks_of(addr: u64, len: u64) -> std::ops::Range<u64> {
    addr / PAGE..(addr.saturating_add(len.max(1)) + PAGE - 1) / PAGE
}

impl Policy {
    /// Why a block cooled ([`Seen::Hot`]).
    pub(crate) const HOT_WHY: [&'static str; 4] = ["refused while umem had room", "left out of a batch that copied some", "written by the CPU", "let go for a priority block"];
    pub(crate) const WHY: [&'static str; WHYS] = ["unordered views", "copies", "readbacks, queries, labels", "textures in place", "buffers made for unordered access", "textures the GPU writes", "stores by address"];
    /// Indices into `WHY`.
    pub(crate) const UNORDERED: usize = 0;
    pub(crate) const COPIES: usize = 1;
    pub(crate) const UA_BUFFERS: usize = 4;
    pub(crate) const GPU_TEXTURES: usize = 5;
    /// [`owned`]: what the GPU writes into blocks that get copies all the same. The rest (readbacks,
    /// queries, labels; textures in place) stays GPU-written: the CPU reads those results.
    pub(crate) const OWNED_WHY: [usize; 5] = [Self::UNORDERED, Self::COPIES, Self::UA_BUFFERS, Self::GPU_TEXTURES, 6];

    fn on(&self) -> bool {
        self.mode.map_or_else(on, |m| m.0)
    }

    /// Whether the policy makes copies at all (`VKB_VRAM_COPY`).
    pub(crate) fn enabled(&self) -> bool {
        self.on()
    }

    fn carry(&self) -> bool {
        self.mode.map_or_else(carry, |m| m.1)
    }

    /// What the policy holds for block `b` (title address / 64 KiB), for `VKB_OP_MEM` (opmem.rs).
    pub(crate) fn seen(&self, b: u64) -> Seen {
        if let Some(&why) = self.wet.get(&b) {
            return Seen::Wet(why as usize);
        }
        match self.blocks.get(&b) {
            Some(St::Watching(..) | St::Armed(_)) => Seen::Watching,
            Some(St::Copied(_)) => Seen::Copied,
            Some(St::Hot(_)) => Seen::Hot(self.hot_why.get(&b).map_or(0, |&w| usize::from(w))),
            None => Seen::Unknown,
        }
    }

    /// Whether the pages block `b` shows are written by the GPU through some address.
    fn backing_wet(&self, b: u64, backing: &dyn Fn(u64) -> Option<(u64, u64)>) -> bool {
        !self.wet_backing.is_empty() && backing(b * PAGE).is_some_and(|(x, _)| self.wet_backing.contains(&(x / PAGE)))
    }

    fn watch(&mut self, b: u64, heat: u8, now: Instant, backing: &dyn Fn(u64) -> Option<(u64, u64)>) {
        self.blocks.insert(b, St::Watching(now, heat));
        if self.carry() {
            self.asked += 1;
            self.out.push((b * PAGE, PAGE | REPORT));
        } else {
            self.due.push_back((now, b));
            self.out.push((b * PAGE, PAGE));
        }
        if let Some((back, _)) = backing(b * PAGE) {
            self.by_backing.insert(back / PAGE, b);
        }
    }

    /// Block `b` is no candidate any more: its guard is let go (a copy it has is umem's to drop).
    fn forget(&mut self, b: u64) {
        self.hot_why.remove(&b);
        match self.blocks.remove(&b) {
            Some(St::Copied(_)) => {
                self.out.push((b * PAGE, PAGE | UNGUARD));
                self.let_go += 1;
            }
            Some(St::Watching(..) | St::Armed(_)) => self.out.push((b * PAGE, PAGE | UNGUARD)),
            Some(St::Hot(_)) | None => {}
        }
    }

    /// Block `b` was written or could not be copied (`why`: an index into `HOT_WHY`): its guard
    /// goes, and it is watched again later.
    fn cool(&mut self, b: u64, heat: u8, now: Instant, why: u8) {
        self.blocks.insert(b, St::Hot(heat));
        self.hot_why.insert(b, why);
        self.out.push((b * PAGE, PAGE | UNGUARD));
        self.retry.insert((now + COOL * (1 << heat.min(HEAT_MAX)), b));
    }

    /// The GPU reads `[addr, addr + len)` of title memory.
    pub(crate) fn reads(&mut self, addr: u64, len: u64, backing: &dyn Fn(u64) -> Option<(u64, u64)>) {
        if self.seen.len() > 1 << 20 {
            self.seen.clear();
        }
        if !self.on() || len == 0 || !self.seen.insert((addr, len)) {
            return;
        }
        let now = Instant::now();
        for b in blocks_of(addr, len) {
            if !self.wet.contains_key(&b) && !self.blocks.contains_key(&b) && !self.backing_wet(b, backing) {
                self.watch(b, 0, now, backing);
            }
        }
    }

    /// The GPU writes `[addr, addr + len)` of title memory, now or later. Returns the ranges whose
    /// copies go (for `umem::Memory::shadow_demote`, which finds a block's copy by its pages, at
    /// whatever address it is bound): every block the policy did not know as GPU-written, by its
    /// address or by its pages, until now. A block it knew either way has had its copy dropped then,
    /// and none made since: no address of GPU-written pages gets one.
    #[must_use]
    pub(crate) fn gpu_writes(&mut self, addr: u64, len: u64, why: usize, backing: &dyn Fn(u64) -> Option<(u64, u64)>) -> Vec<(usize, u64)> {
        let mut gone = Vec::new();
        if !self.on() {
            return gone;
        }
        for b in blocks_of(addr, len) {
            let mut new = false;
            if let std::collections::hash_map::Entry::Vacant(e) = self.wet.entry(b) {
                e.insert(why as u8);
                self.wet_why[why] += 1;
                self.forget(b);
                new = true;
            }
            if let Some((x, _)) = backing(b * PAGE)
                && self.wet_backing.insert(x / PAGE)
            {
                new = true;
                // The block watched for these pages at another address.
                if let Some(o) = self.by_backing.remove(&(x / PAGE)) {
                    self.forget(o);
                }
            }
            if new {
                match gone.last_mut() {
                    Some(l) if l.0 as u64 + l.1 == b * PAGE => l.1 += PAGE,
                    _ => gone.push(((b * PAGE) as usize, PAGE)),
                }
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
                let Some(b) = self.watched(b, backing) else { continue };
                let heat = match self.blocks.get(&b) {
                    Some(St::Watching(_, h) | St::Armed(h)) => *h,
                    Some(St::Copied(h)) => {
                        self.let_go += 1;
                        *h
                    }
                    Some(St::Hot(_)) | None => continue,
                };
                self.cool(b, heat, now, 2);
            }
        }
    }

    /// [`carry`]: the PE side reports `ranges` written. A watched block among them has its guard up
    /// (the report comes after the request, `texwatch::REPORT`) and is copied at the next tick.
    ///
    /// A report the PE side made before it took the request (a write ahead of it, still on its way
    /// here) arms the block too early; the report its guard brings follows and makes the copy
    /// equal to the host pages again (`shadow_refresh`), before any list submitted after the
    /// guard went up runs.
    pub(crate) fn armed(&mut self, ranges: &[(u64, u64)], backing: &dyn Fn(u64) -> Option<(u64, u64)>) {
        if self.blocks.is_empty() {
            return;
        }
        for &(addr, len) in ranges {
            for b in blocks_of(addr, len) {
                let Some(b) = self.watched(b, backing) else { continue };
                if let Some(&St::Watching(_, h)) = self.blocks.get(&b) {
                    self.blocks.insert(b, St::Armed(h));
                    self.armed.push_back(b);
                    self.arms += 1;
                }
            }
        }
    }

    /// The block the policy holds for block `b`: itself, or the one watched for its pages.
    fn watched(&self, b: u64, backing: &dyn Fn(u64) -> Option<(u64, u64)>) -> Option<u64> {
        if self.blocks.contains_key(&b) {
            return Some(b);
        }
        backing(b * PAGE).and_then(|(back, _)| self.by_backing.get(&(back / PAGE))).copied()
    }

    /// Copies the blocks `take` (block, heat); `gpu`: blocks the GPU writes ([`owned`]).
    fn promote(&mut self, m: &dyn Shadows, take: &[(u64, u8)], gpu: bool, now: Instant) {
        let mut ranges: Vec<(usize, u64)> = Vec::new();
        for &(b, _) in take {
            match ranges.last_mut() {
                Some(l) if l.0 as u64 + l.1 == b * PAGE => l.1 += PAGE,
                _ => ranges.push(((b * PAGE) as usize, PAGE)),
            }
        }
        let n = m.promote(&ranges, gpu);
        self.copied += n;
        // None copied although there is room: these blocks cannot be copied now (not a whole
        // block at their address, or not bindable). They cool like the ones left out of a batch
        // that copied some, so the armed blocks behind them get their turn.
        let room = m.room();
        let refused = n == 0 && room >= take.len() as u64;
        // Every block got its own copy, or umem is asked which show one.
        let all = n as usize == take.len();
        for &(b, h) in take {
            if all || m.shows_copy(b * PAGE) {
                self.blocks.insert(b, St::Copied(h));
            } else if n == 0 && !refused {
                // Nothing fits: they stay watched, tried again later.
                self.full = Some(now);
                if self.carry() {
                    self.blocks.insert(b, St::Armed(h));
                    self.armed.push_back(b);
                } else {
                    self.blocks.insert(b, St::Watching(now, h));
                    self.due.push_back((now, b));
                }
            } else if self.first(b) && self.carry() && room == 0 {
                // A priority block left out for want of room stays armed (`VKB_VC_PRIORITY`); one
                // umem refuses while it has room cools like any other.
                self.blocks.insert(b, St::Armed(h));
                self.armed.push_back(b);
            } else {
                // Not copied while others were (not a whole block at its address, or not
                // bindable): watched again later, twice as late each time.
                self.cool(b, h, now, if refused { 0 } else { 1 });
            }
        }
    }

    /// Watches the cooled blocks again and copies the quiet ones (or, with [`carry`], the armed
    /// ones). Sends the guard requests.
    pub(crate) fn tick(&mut self, m: &dyn Shadows) -> Option<String> {
        if !self.on() {
            return None;
        }
        let backing = |a: u64| m.backing(a);
        let now = Instant::now();
        while let Some(&(t, b)) = self.retry.first() {
            if t > now {
                break;
            }
            self.retry.pop_first();
            if let Some(St::Hot(h)) = self.blocks.get(&b).copied() {
                self.watch(b, (h + 1).min(HEAT_MAX), now, &backing);
            }
        }
        if self.full.is_none_or(|t| now.duration_since(t) > Duration::from_secs(5)) {
            self.full = None;
            let mut take: Vec<(u64, u8)> = Vec::new();
            if self.carry() {
                if priority::on() {
                    self.priority_front();
                }
                while take.len() < PER_TICK {
                    let Some(b) = self.armed.pop_front() else { break };
                    if let Some(St::Armed(h)) = self.blocks.get(&b).copied() {
                        take.push((b, h));
                    }
                }
            } else {
                while take.len() < PER_TICK {
                    let Some(&(t, b)) = self.due.front() else { break };
                    if now.duration_since(t) < QUIET {
                        break;
                    }
                    self.due.pop_front();
                    if let Some(St::Watching(since, h)) = self.blocks.get(&b).copied() {
                        if since == t {
                            take.push((b, h));
                        }
                    }
                }
            }
            // Pages the GPU began to write through another address since the block was watched.
            take.retain(|&(b, _)| {
                let wet = self.backing_wet(b, &backing);
                if wet {
                    self.forget(b);
                }
                !wet
            });
            take.sort_unstable();
            if priority::on() {
                self.priority_room(m, &take, now);
            }
            // [`owned`]: the blocks the GPU writes are copied after the GPU work before them.
            let (gpu, dry): (Vec<_>, Vec<_>) = take.into_iter().partition(|(b, _)| self.gpu_owned.contains(b));
            for (take, gpu) in [(dry, false), (gpu, true)] {
                if !take.is_empty() {
                    self.promote(m, &take, gpu, now);
                }
            }
        }
        if !self.out.is_empty() {
            umem::lockwait::lock(&GUARD_REQUESTS).unwrap_or_else(|e| e.into_inner()).append(&mut self.out);
        }
        if self.last_line.is_none_or(|t| now.duration_since(t) > Duration::from_secs(5)) && !self.blocks.is_empty() {
            self.last_line = Some(now);
            // Copies umem let go on its own (the pages were mapped anew or got one more view): a
            // block still mapped is watched again, one that is not is no candidate any more.
            let lost: Vec<(u64, u8)> = self.blocks.iter().filter_map(|(&b, st)| match st {
                St::Copied(h) if !m.shows_copy(b * PAGE) => Some((b, *h)),
                _ => None,
            }).collect();
            if !lost.is_empty() {
                self.seen.clear();
            }
            for &(b, h) in &lost {
                if backing(b * PAGE).is_some() && !self.backing_wet(b, &backing) {
                    self.watch(b, h, now, &backing);
                } else {
                    self.blocks.remove(&b);
                    self.out.push((b * PAGE, PAGE | UNGUARD));
                }
            }
            self.lost += lost.len() as u64;
            if !self.out.is_empty() {
                umem::lockwait::lock(&GUARD_REQUESTS).unwrap_or_else(|e| e.into_inner()).append(&mut self.out);
            }
            let (mut w, mut c, mut h, mut a, mut old) = (0u64, 0u64, 0u64, 0u64, 0u64);
            for st in self.blocks.values() {
                match st {
                    St::Watching(t, _) => {
                        w += 1;
                        old += u64::from(now.duration_since(*t) > STUCK);
                    }
                    St::Armed(_) => {
                        w += 1;
                        a += 1;
                    }
                    St::Copied(_) => c += 1,
                    St::Hot(_) => h += 1,
                }
            }
            let mut line = format!("vram copies: blocks copied {c} ({} MB; umem holds {}), watched {w} (armed {a}, budget {}; waiting for the guard's report {}, of them asked over {} s ago {old}), written lately {h}, GPU-written {} ({}), pages GPU-written {}; copies made {} let go {} found gone {} refreshed {} in {} calls",
                c * PAGE >> 20, m.held(), if self.full.is_some() { "full" } else { "not full" }, w - a, STUCK.as_secs(), self.wet.len(), Self::WHY.iter().zip(self.wet_why).map(|(w, n)| format!("{w} {n}")).collect::<Vec<_>>().join(", "), self.wet_backing.len(), self.copied, self.let_go, self.lost, self.refreshed[0], self.refreshed[1]);
            if self.owned == Some(true) {
                let [b, k, n] = std::mem::take(&mut self.carried);
                line += &format!("; owned: GPU-written candidates {}, carried since the last line {b} blocks, {k} chunks, {:.1} MB", self.gpu_owned.len(), n as f64 / 1e6);
            }
            if priority::on() {
                line += &format!("; priority: armed {}, copied {}, copies let go for them {}", self.blocks.iter().filter(|(b, s)| self.first(**b) && matches!(s, St::Armed(_) | St::Watching(..))).count(), self.blocks.iter().filter(|(b, s)| self.first(**b) && matches!(s, St::Copied(_))).count(), self.priority_let_go);
            }
            line += &format!("; stores by address: targets registered by buffer {}, by texture {}, by reach {}", self.by_address.counts[0], self.by_address.counts[1], self.by_address.counts[2]);
            if stuck_on() {
                line += &self.stuck_line(now, &backing);
            }
            return Some(line);
        }
        None
    }
}

impl crate::VulkanBackend {
    pub(crate) fn vc_reads(&mut self, addr: u64, len: u64) {
        // Card memory is VRAM already, and the only copy of its bytes: never a candidate.
        if let Some(parts) = crate::cardmem::outside(addr, len) {
            return parts.into_iter().for_each(|(a, l)| self.vc_reads(a, l));
        }
        let tm = self.tm.as_ref();
        self.vc.reads(addr, len, &|a| tm.and_then(|t| t.backing(a)));
    }

    /// [`owned`] and umem made owned copies (`shadow_own`, asked once title memory is there).
    fn vc_owned(&mut self) -> bool {
        if !owned() {
            return false;
        }
        if let Some(o) = self.vc.owned {
            return o;
        }
        let Some(t) = self.tm.as_ref() else { return false };
        let o = t.m.shadow_own();
        self.vc.owned = Some(o);
        o
    }

    /// `why`: an index into `Policy::WHY` (the line's counts).
    pub(crate) fn vc_gpu_writes(&mut self, addr: u64, len: u64, why: usize) {
        // The GPU writes card memory as freely as it reads it (cardmem.rs).
        if let Some(parts) = crate::cardmem::outside(addr, len) {
            return parts.into_iter().for_each(|(a, l)| self.vc_gpu_writes(a, l, why));
        }
        census::gpu_writes(addr, len, why);
        let own = Policy::OWNED_WHY.contains(&why) && [(2, Policy::COPIES), (3, Policy::UNORDERED), (4, Policy::UA_BUFFERS), (5, Policy::GPU_TEXTURES), (6, 6)].iter().all(|&(t, w)| !(why == w && owned_test() == t)) && (addr >= 1 << 32 || owned_test() == 7) && self.vc_owned();
        if own {
            self.vc.gpu_owned.extend(blocks_of(addr, len));
        }
        if own || (study() && why == Policy::COPIES) {
            return self.vc_reads(addr, len);
        }
        let tm = self.tm.as_ref();
        let gone = self.vc.gpu_writes(addr, len, why, &|a| tm.and_then(|t| t.backing(a)));
        if let (false, Some(t)) = (gone.is_empty(), tm) {
            t.m.shadow_demote(&gone);
        }
    }

    /// A copy of `len` bytes into title address `dst` was recorded into `cb`, from `src_offset` of
    /// `src`: the GPU writes there ([`Policy::COPIES`]). With owned copies, the pieces of `dst`
    /// that show one (the copy went into it through the window) get the same bytes recorded into
    /// their host pages (umem `shadow_home`), where the title's CPU reads them. Both read the same
    /// source and write different memory; the op's barriers follow.
    pub(crate) fn vc_copied(&mut self, cb: ash::vk::CommandBuffer, src: ash::vk::Buffer, src_offset: u64, dst: u64, len: u64) {
        self.vc_gpu_writes(dst, len, Policy::COPIES);
        if !self.vc_owned() || owned_test() == 1 {
            return;
        }
        let Some(t) = self.tm.as_ref() else { return };
        for (buf, off, from, n) in t.m.shadow_home(dst as usize, len) {
            let r = ash::vk::BufferCopy { src_offset: src_offset + from, dst_offset: off, size: n };
            // SAFETY: `cb` is recording; `src` is the buffer the copy before read, `buf` a live chunk's buffer (umem keeps it until the reader's work recorded so far is done).
            unsafe { self.vk.cmd_copy_buffer(cb, src, buf, &[r]) };
        }
    }

    /// A fill of `len` bytes of `word` at title address `dst` was recorded into `cb` (a UAV clear of
    /// a buffer view): the GPU writes there through an unordered view ([`Policy::UNORDERED`]). With
    /// owned copies, the pieces of `dst` that show one get the same fill in their host pages, as
    /// [`Self::vc_copied`] does for copies.
    pub(crate) fn vc_filled(&mut self, cb: ash::vk::CommandBuffer, dst: u64, len: u64, word: u32) {
        self.vc_gpu_writes(dst, len, Policy::UNORDERED);
        if !self.vc_owned() || owned_test() == 3 {
            return;
        }
        let Some(t) = self.tm.as_ref() else { return };
        for (buf, off, _, n) in t.m.shadow_home(dst as usize, len) {
            if !off.is_multiple_of(4) || !n.is_multiple_of(4) {
                umem::loud::fail("vkback: UAV clear: a host piece not on 4 bytes is not filled", || format!("{dst:#x} offset {off:#x} len {n}"));
                continue;
            }
            // SAFETY: `cb` is recording; `buf` a live chunk's buffer (umem keeps it until the reader's work recorded so far is done).
            unsafe { self.vk.cmd_fill_buffer(cb, buf, off, n, word) };
        }
    }

    /// The title address of root view `slot` (`listrec`'s `root_view`); an unordered one (`kind`
    /// 'u') is a GPU write from there to the end of the buffer resource that holds it (its own
    /// length is not known here), or of the block it begins in when no buffer resource holds it.
    pub(crate) fn root_view_seen(&mut self, stage: frame::backend::Stage, kind: char, slot: u32) -> Option<u64> {
        let a = self.rec.root_view(stage, slot);
        if let (Some(a), 'u') = (a, kind) {
            let len = self.buffers.values().find(|&&(base, size)| base <= a && a < base + size).map_or(1, |&(base, size)| base + size - a);
            self.vc_gpu_writes(a, len, Policy::UNORDERED);
        }
        a
    }

    /// A resource of the title's at `addr`: a buffer the GPU does not write is read by it; what it
    /// may write (render target, depth, unordered access) never gets a copy. With `VKB_VRAM_COPY=4`
    /// a texture it may write is left out of that: the texture has memory of its own in the arena,
    /// and what writes its title memory registers itself (an image bound in place, a write-back of
    /// its texels, a copy or readback into it, a store by address at an address an op is handed:
    /// addrstores.rs registers the whole texture then).
    pub(crate) fn vc_resource(&mut self, addr: u64, size: u64, buffer: bool, flags: u32) {
        if self.vc.on() {
            self.vc.by_address.resource(addr, size, !buffer && flags & 7 != 0);
        }
        if flags & 7 != 0 && !study() && (buffer || !textures_dry()) {
            self.vc_gpu_writes(addr, size, if buffer { Policy::UA_BUFFERS } else { Policy::GPU_TEXTURES });
        } else if buffer {
            self.vc_reads(addr, size);
        }
    }

    pub(crate) fn vc_written(&mut self, ranges: &[(u64, u64)]) {
        census::written(ranges);
        let own = self.vc_owned();
        let Some(t) = self.tm.as_ref() else { return };
        let r: Vec<(usize, u64)> = ranges.iter().map(|&(a, l)| (a as usize, l)).collect();
        if own {
            // Only the chunks that changed (plain copies, if any, by a GPU copy).
            let (b, k, n) = t.m.shadow_carry(&r);
            self.vc.carried = [self.vc.carried[0] + b, self.vc.carried[1] + k, self.vc.carried[2] + n];
            self.vc.armed(ranges, &|a| t.backing(a));
            return;
        }
        if carry() {
            let n = t.m.shadow_refresh(&r);
            if n != 0 {
                self.vc.refreshed[0] += n;
                self.vc.refreshed[1] += 1;
            }
            self.vc.armed(ranges, &|a| t.backing(a));
            return;
        }
        t.m.shadow_demote(&r);
        self.vc.written(ranges, &|a| t.backing(a));
    }

    /// A line for the log every few seconds.
    pub(crate) fn vc_tick(&mut self) -> Option<String> {
        census::due();
        let cover = self.gpu_view_tick();
        let card = crate::cardmem::line();
        let Some(t) = self.tm.as_ref() else { return card };
        let refused = self.vc.refused_line(&t.m);
        let lines: Vec<String> = [self.vc.tick(t), card, cover, refused].into_iter().flatten().collect();
        (!lines.is_empty()).then(|| lines.join("\nvkback live: "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// umem as the policy sees it: title block -> backing block; the blocks that show a copy.
    #[derive(Default)]
    struct Fake {
        backing: HashMap<u64, u64>,
        /// What `promote` answers, and the ranges it was asked for.
        copies: u64,
        asked: RefCell<Vec<(usize, u64)>>,
        /// The ranges asked for as GPU-written (`shadow_promote_gpu_written`).
        asked_gpu: RefCell<Vec<(usize, u64)>>,
        shown: HashSet<u64>,
    }

    impl Shadows for Fake {
        fn backing(&self, a: u64) -> Option<(u64, u64)> {
            self.backing.get(&(a / PAGE)).map(|&x| (x * PAGE + a % PAGE, PAGE - a % PAGE))
        }

        fn promote(&self, ranges: &[(usize, u64)], gpu: bool) -> u64 {
            if gpu {
                self.asked_gpu.borrow_mut().extend_from_slice(ranges);
                return self.copies;
            }
            self.asked.borrow_mut().extend_from_slice(ranges);
            self.copies
        }

        fn shows_copy(&self, a: u64) -> bool {
            self.shown.contains(&(a / PAGE))
        }

        fn held(&self) -> u64 {
            self.shown.len() as u64
        }

        fn room(&self) -> u64 {
            0
        }

        fn demote(&self, _ranges: &[(usize, u64)]) {}
    }

    fn policy(carry: bool) -> Policy {
        Policy { mode: Some((true, carry)), ..Policy::default() }
    }

    /// Two addresses showing the same pages (blocks 0x10 and 0x20, backing block 7).
    fn aliased() -> Fake {
        Fake { backing: [(0x10, 7), (0x20, 7)].into_iter().collect(), copies: 1, ..Fake::default() }
    }

    #[test]
    fn pages_the_gpu_writes_through_one_address_get_no_copy_through_another() {
        let f = aliased();
        let mut p = policy(true);
        p.reads(0x10 * PAGE, PAGE, &|a| f.backing(a));
        assert!(matches!(p.seen(0x10), Seen::Watching));
        let gone = p.gpu_writes(0x20 * PAGE, PAGE, 0, &|a| f.backing(a));
        assert_eq!(gone, vec![((0x20 * PAGE) as usize, PAGE)], "umem drops the copy of the pages");
        assert!(matches!(p.seen(0x10), Seen::Unknown), "the watch through the other address goes");
        assert!(p.out.contains(&(0x10 * PAGE, PAGE | UNGUARD)));
        // Read again through the other address (another view range): not watched.
        p.reads(0x10 * PAGE, 2 * PAGE - 1, &|a| f.backing(a));
        assert!(matches!(p.seen(0x10), Seen::Unknown));
        // Known GPU-written by address and by pages: nothing more to drop.
        assert!(p.gpu_writes(0x20 * PAGE, PAGE, 0, &|a| f.backing(a)).is_empty());
    }

    #[test]
    fn a_block_whose_pages_became_gpu_written_after_it_was_armed_is_not_copied() {
        let f = Fake { backing: [(0x10, 7)].into_iter().collect(), copies: 1, ..Fake::default() };
        let mut p = policy(true);
        p.reads(0x10 * PAGE, PAGE, &|a| f.backing(a));
        p.armed(&[(0x10 * PAGE, PAGE)], &|a| f.backing(a));
        // The pages now show at 0x20 as well, which the GPU writes.
        let g = Fake { backing: [(0x10, 7), (0x20, 7)].into_iter().collect(), ..Fake::default() };
        p.by_backing.clear();
        let _ = p.gpu_writes(0x20 * PAGE, PAGE, 0, &|a| g.backing(a));
        p.tick(&f);
        assert!(f.asked.borrow().is_empty(), "{:x?}", f.asked.borrow());
        assert!(matches!(p.seen(0x10), Seen::Unknown));
    }

    #[test]
    fn carried_blocks_are_copied_only_after_a_report_that_follows_their_guard_request() {
        let mut f = Fake { copies: 1, ..Fake::default() };
        f.shown.insert(0x10);
        let mut p = policy(true);
        p.reads(0x10 * PAGE, PAGE, &|_| None);
        assert_eq!(p.out, vec![(0x10 * PAGE, PAGE | REPORT)], "the guard is asked for with a report");
        p.tick(&f);
        assert!(f.asked.borrow().is_empty(), "no report yet: not copied");
        p.armed(&[(0x10 * PAGE + 0x100, 4)], &|_| None);
        p.tick(&f);
        assert_eq!(*f.asked.borrow(), vec![((0x10 * PAGE) as usize, PAGE)]);
        assert!(matches!(p.seen(0x10), Seen::Copied));
    }

    #[test]
    fn a_copied_block_a_store_by_address_may_reach_loses_its_copy_and_gets_none_again() {
        let mut f = Fake { copies: 1, ..Fake::default() };
        f.shown.insert(0x10);
        let mut p = policy(true);
        p.reads(0x10 * PAGE, PAGE, &|_| None);
        p.armed(&[(0x10 * PAGE, PAGE)], &|_| None);
        p.tick(&f);
        assert!(matches!(p.seen(0x10), Seen::Copied));
        // An op that stores by address is handed an address in it: the copy goes before the op runs.
        let gone = p.gpu_writes(0x10 * PAGE + 0x100, 2 * PAGE, STORES_BY_ADDRESS, &|_| None);
        assert_eq!(gone, vec![((0x10 * PAGE) as usize, 3 * PAGE)]);
        assert!(matches!(p.seen(0x10), Seen::Wet(STORES_BY_ADDRESS)));
        assert_eq!(Policy::WHY[STORES_BY_ADDRESS], "stores by address");
        assert_eq!(p.wet_why[STORES_BY_ADDRESS], 3);
        // Read again through a new view: not watched, so never copied.
        p.out.clear();
        p.reads(0x10 * PAGE, 4 * PAGE, &|_| None);
        assert!(matches!(p.seen(0x12), Seen::Wet(STORES_BY_ADDRESS)));
        assert_eq!(p.out, vec![(0x13 * PAGE, PAGE | REPORT)], "only the block past the store's range is watched");
    }

    #[test]
    fn plain_guard_requests_ask_for_no_report() {
        let mut p = policy(false);
        p.reads(0x10 * PAGE, PAGE, &|_| None);
        assert_eq!(p.out, vec![(0x10 * PAGE, PAGE)]);
    }

    #[test]
    fn owned_blocks_the_gpu_writes_are_copied_after_its_work_and_readbacks_stay_gpu_written() {
        let mut f = Fake { copies: 1, ..Fake::default() };
        f.shown.extend([0x10, 0x11]);
        let mut p = Policy { owned: Some(true), ..policy(true) };
        // What `vc_gpu_writes` does with an owned reason: a candidate, known as GPU-written.
        p.gpu_owned.extend(blocks_of(0x11 * PAGE, PAGE));
        p.reads(0x10 * PAGE, 2 * PAGE, &|_| None);
        p.armed(&[(0x10 * PAGE, 2 * PAGE)], &|_| None);
        p.tick(&f);
        assert_eq!(*f.asked.borrow(), vec![((0x10 * PAGE) as usize, PAGE)]);
        assert_eq!(*f.asked_gpu.borrow(), vec![((0x11 * PAGE) as usize, PAGE)], "after the GPU's work");
        assert!(matches!(p.seen(0x11), Seen::Copied));
        // A readback into the block: its copy goes (the CPU reads the result).
        assert!(Policy::OWNED_WHY.iter().all(|&w| w != 2 && w != 3));
        assert_eq!(p.gpu_writes(0x11 * PAGE, 4, 2, &|_| None), vec![((0x11 * PAGE) as usize, PAGE)]);
        assert!(matches!(p.seen(0x11), Seen::Wet(2)));
    }

    #[test]
    fn only_the_blocks_umem_copied_are_held_as_copied() {
        let mut f = Fake { copies: 1, ..Fake::default() };
        f.shown.insert(0x10);
        let mut p = policy(true);
        p.reads(0x10 * PAGE, 2 * PAGE, &|_| None);
        p.armed(&[(0x10 * PAGE, 2 * PAGE)], &|_| None);
        p.tick(&f);
        assert!(matches!(p.seen(0x10), Seen::Copied));
        assert!(matches!(p.seen(0x11), Seen::Hot(_)), "not copied: watched again later");
    }
}
