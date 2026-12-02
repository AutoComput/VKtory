//! Card memory (`VICTORY_CARD_PART`, victory-hle xmem/cardpart.rs): ranges of title memory that are
//! CPU-mappable VRAM, the only copy of their bytes, mapped for the CPU at the title's address and bound for the
//! GPU there (umem card.rs). What this crate does about them:
//! - the title's CPU stores there are write-combined: an `sfence` on the submitting thread before a submission
//!   or a signal is handed over ([`before_submit`]), so the GPU work after it reads them;
//! - no guard: vkback's guard requests for card blocks are not made; a requested block is told as written
//!   at every batch instead ([`take_guards`], [`watched_written`]), so what watches it (textures) takes it
//!   again;
//! - our own accesses there are counted by site ([`own`]; the CPU reads card memory at 26 MB/s), and told in
//!   victory-hle's summary line ([`line`]).
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, Release}};
use std::sync::Mutex;

/// Card ranges at most.
const MAX: usize = 8;
static RANGES: [AtomicUsize; 2 * MAX] = [const { AtomicUsize::new(0) }; 2 * MAX];
static COUNT: AtomicUsize = AtomicUsize::new(0);

/// victory-hle placed card memory at `[at, at + len)` (never taken back while the process runs).
pub fn placed(at: usize, len: usize) {
    let i = COUNT.load(Acquire);
    if i >= MAX {
        tracing::warn!(at = format_args!("{at:#x}"), len, "card memory: more ranges than this registry holds; this one is guarded as other memory");
        return;
    }
    RANGES[2 * i].store(at, Relaxed);
    RANGES[2 * i + 1].store(at + len, Relaxed);
    COUNT.store(i + 1, Release);
}

/// Whether any card memory is placed.
#[inline]
pub fn any() -> bool {
    COUNT.load(Relaxed) != 0
}

/// Whether any byte of `[at, at + len)` is card memory. Lock-free.
#[inline]
pub fn overlaps(at: usize, len: usize) -> bool {
    let n = COUNT.load(Acquire);
    if n == 0 {
        return false;
    }
    let end = at.saturating_add(len.max(1));
    (0..n.min(MAX)).any(|i| RANGES[2 * i].load(Relaxed) < end && at < RANGES[2 * i + 1].load(Relaxed))
}

/// Counters: sfences, guard blocks asked for and not made, blocks told written by [`watched_written`].
static FENCES: AtomicU64 = AtomicU64::new(0);
static GUARDS_SKIPPED: AtomicU64 = AtomicU64::new(0);
static TOLD: AtomicU64 = AtomicU64::new(0);
/// Per census site (`crate::census::SITES`): calls and bytes in card memory.
static OWN: [[AtomicU64; 2]; 3] = [const { [const { AtomicU64::new(0) }; 2] }; 3];

/// Before a submission or a signal is handed over on the title's thread: its write-combined stores to card
/// memory are made visible first.
#[inline]
pub fn before_submit() {
    if !any() {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    // SAFETY: `sfence` has no operands and no preconditions.
    unsafe {
        std::arch::x86_64::_mm_sfence()
    };
    FENCES.fetch_add(1, Relaxed);
}

/// Makes the calling thread's stores before it (write-combined ones included) visible before what follows.
#[inline]
pub fn store_fence() {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: `sfence` has no operands and no preconditions.
    unsafe {
        std::arch::x86_64::_mm_sfence()
    };
}

/// Our code at census site `site` reaches `[at, at + len)`: counted when it is card memory.
#[inline]
pub(crate) fn own(site: usize, at: usize, len: usize) {
    if any() && overlaps(at, len) && site < OWN.len() {
        OWN[site][0].fetch_add(1, Relaxed);
        OWN[site][1].fetch_add(len as u64, Relaxed);
    }
}

/// Card blocks vkback asked to guard: block -> requests outstanding.
static WATCHED: Mutex<BTreeMap<usize, u32>> = Mutex::new(BTreeMap::new());

/// vkback's guard requests (`watch::live::live_guard`): the ones over card memory are taken out (their blocks
/// noted, or let go with `unguard`); the rest come back. `block` is the guards' block size, `unguard` and
/// `report` the length bits of a request.
pub(crate) fn take_guards(ranges: &[(u64, u64)], block: usize, unguard: u64, report: u64) -> Vec<(u64, u64)> {
    if !any() {
        return ranges.to_vec();
    }
    let mut rest = Vec::with_capacity(ranges.len());
    let mut w = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
    for &(a, n) in ranges {
        let len = (n & !(unguard | report)) as usize;
        if !overlaps(a as usize, len) {
            rest.push((a, n));
            continue;
        }
        for b in a as usize / block..(a as usize).saturating_add(len).div_ceil(block) {
            if !overlaps(b * block, block) {
                rest.push(((b * block) as u64, block as u64 | (n & (unguard | report))));
                continue;
            }
            if n & unguard != 0 {
                if let Some(c) = w.get_mut(&b) {
                    *c -= 1;
                    if *c == 0 {
                        w.remove(&b);
                    }
                }
            } else {
                *w.entry(b).or_default() += 1;
                GUARDS_SKIPPED.fetch_add(1, Relaxed);
            }
        }
    }
    rest
}

/// The card blocks vkback watches, as written ranges (start, end): told at every batch, since no guard sees
/// their writes.
pub(crate) fn watched_written(block: usize) -> Vec<(usize, usize)> {
    if !any() {
        return vec![];
    }
    let w = WATCHED.lock().unwrap_or_else(|e| e.into_inner());
    TOLD.fetch_add(w.len() as u64, Relaxed);
    w.keys().map(|&b| (b * block, (b + 1) * block)).collect()
}

/// The counters as one line part (victory-hle's card summary).
pub fn line() -> String {
    let own: Vec<String> = crate::census::SITES
        .iter()
        .zip(&OWN)
        .map(|(name, c)| format!("{name} {} calls {} B", c[0].load(Relaxed), c[1].load(Relaxed)))
        .collect();
    format!(
        "sfences before submissions {}; guard requests not made {} (blocks told written at every batch: {} now, {} told so far); our accesses in card memory: {}",
        FENCES.load(Relaxed),
        GUARDS_SKIPPED.load(Relaxed),
        WATCHED.lock().unwrap_or_else(|e| e.into_inner()).len(),
        TOLD.load(Relaxed),
        own.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Guard requests over card memory are taken out and their blocks told written at every batch; the
    /// others pass; an unguard lets a block go.
    #[test]
    fn guard_requests_over_card_memory_are_held_back() {
        const B: usize = 0x10000;
        // Far from what other tests use.
        let k = 0x7e00_0000usize;
        placed((k + 0x100) * B, 4 * B);
        let at = |b: usize| ((k + b) * B) as u64;
        let (unguard, report) = (1u64 << 63, 1u64 << 62);
        let rest = take_guards(&[(at(0xfe), 4 * B as u64 | report), (at(0x200), B as u64)], B, unguard, report);
        assert_eq!(rest, vec![(at(0xfe), B as u64 | report), (at(0xff), B as u64 | report), (at(0x200), B as u64)]);
        let told = |v: Vec<(usize, usize)>| v.iter().map(|r| ((r.0 / B - k), (r.1 / B - k))).collect::<Vec<_>>();
        assert_eq!(told(watched_written(B)), vec![(0x100, 0x101), (0x101, 0x102)]);
        let rest = take_guards(&[(at(0x100), B as u64 | unguard)], B, unguard, report);
        assert!(rest.is_empty());
        assert_eq!(told(watched_written(B)), vec![(0x101, 0x102)]);
        assert!(overlaps((k + 0x103) * B, 1) && !overlaps((k + 0x104) * B, B));
    }
}
