//! `VICTORY_UMEM_CPU_PROBE=card` (diagnostic; victory-hle cpuprobe.rs runs it): our own code's accesses to the
//! census range (the title's 32-bit graphics reservation) that do not fault through the title's view of it:
//! kernel copies into it, the heap sync's reads, DirectStorage destinations there. A counter per site and piece of
//! the range. Off (the range's end 0), each site costs one relaxed load.
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

/// The kernel writes there for us or the title (ReadFile, fread, DirectStorage file reads:
/// [`crate::kernel_writing`], [`crate::kernel_will_write`]).
pub const KERNEL_WRITE: usize = 0;
/// The descriptor heaps' sync reads a page there (descriptor/sync.rs).
pub const HEAP_SYNC: usize = 1;
/// A DirectStorage request's destination lies there (whatever path fills it).
pub const DSTORAGE_DESTINATION: usize = 2;
/// Names of the sites, by number.
pub const SITES: [&str; 3] = ["kernel writes (ReadFile/fread/DirectStorage reads)", "descriptor heap sync reads", "DirectStorage destinations"];
/// Pieces of the range told apart (the title splits it in five).
pub const PIECES: usize = 8;

/// `[start, end)` of the range; end 0: the census is off.
static RANGE: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
/// Starts of the pieces in address order (0: none); a piece ends where the next starts or at the range's end.
static PIECE_AT: [AtomicUsize; PIECES] = [const { AtomicUsize::new(0) }; PIECES];
/// Per site and piece: calls, bytes in the range.
static COUNTS: [[[AtomicU64; 2]; PIECES]; SITES.len()] = [const { [const { [const { AtomicU64::new(0) }; 2] }; PIECES] }; SITES.len()];
/// Called before the kernel writes a range in the census range (victory-hle cpuprobe: gives sampled pages there
/// their access back, since the kernel fails on a page without access instead of faulting).
static BEFORE_KERNEL: AtomicUsize = AtomicUsize::new(0);

/// Turns the census on for `[start, end)` with pieces starting at `pieces` (sorted), and `before_kernel` to call
/// ahead of a kernel write there.
pub fn set_range(start: usize, end: usize, pieces: &[usize], before_kernel: fn(usize, usize)) {
    for (i, slot) in PIECE_AT.iter().enumerate() {
        slot.store(pieces.get(i).copied().unwrap_or(0), Relaxed);
    }
    BEFORE_KERNEL.store(before_kernel as usize, Relaxed);
    RANGE[0].store(start, Relaxed);
    RANGE[1].store(end, Relaxed);
}

/// The piece of the range `at` lies in.
fn piece_of(at: usize) -> usize {
    let mut p = 0;
    for (i, slot) in PIECE_AT.iter().enumerate() {
        let s = slot.load(Relaxed);
        if s != 0 && s <= at {
            p = i;
        }
    }
    p
}

/// Our code at `site` reaches `[at, at + len)`: counted where it lies in the range.
#[inline]
pub fn own(site: usize, at: usize, len: usize) {
    if site != KERNEL_WRITE {
        crate::card::own(site, at, len);
    }
    let end = RANGE[1].load(Relaxed);
    if end == 0 {
        return;
    }
    own_slow(site, at, len, RANGE[0].load(Relaxed), end);
}

#[cold]
fn own_slow(site: usize, at: usize, len: usize, start: usize, end: usize) {
    let (from, to) = (at.max(start), at.saturating_add(len).min(end));
    if from >= to {
        return;
    }
    let c = &COUNTS[site][piece_of(from)];
    c[0].fetch_add(1, Relaxed);
    c[1].fetch_add((to - from) as u64, Relaxed);
}

/// Before the kernel writes `[at, at + len)` (watch.rs `writing`, `kernel_writing`).
#[inline]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn kernel(at: usize, len: usize) {
    crate::card::own(KERNEL_WRITE, at, len);
    let end = RANGE[1].load(Relaxed);
    if end == 0 || at >= end || at.saturating_add(len) <= RANGE[0].load(Relaxed) {
        return;
    }
    own(KERNEL_WRITE, at, len);
    let f = BEFORE_KERNEL.load(Relaxed);
    if f != 0 {
        // SAFETY: stored from a `fn(usize, usize)` by `set_range`.
        let f: fn(usize, usize) = unsafe { std::mem::transmute(f) };
        f(at, len);
    }
}

/// The guards changed the protection of a page the census holds without access: (made read-only, given write
/// access).
static GUARD_OVER: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The guards (watch.rs) just changed `[at, at + len)` to read-only (`write` false) or read-write, and the call
/// says it had protection `old` before. Whether that was the census's no-access sample of a page there: then the
/// page is the guards' with the new protection (the census sees the change and lets the page go, cpuprobe card.rs),
/// not memory to put back as it was. Putting the census's no-access back would leave the guards holding a block
/// they no longer handle: the census later gives the page the protection it saw when it took it (read-only), and a
/// write there then faults into no one.
pub fn guard_over_sample(at: usize, old: u32, write: bool) -> bool {
    /// `PAGE_NOACCESS`.
    const NO_ACCESS: u32 = 0x01;
    let end = RANGE[1].load(Relaxed);
    if old != NO_ACCESS || end == 0 || at < RANGE[0].load(Relaxed) || at >= end {
        return false;
    }
    GUARD_OVER[usize::from(write)].fetch_add(1, Relaxed);
    true
}

/// The guards' changes over the census's samples so far: (made read-only, given write access).
pub fn guard_over() -> (u64, u64) {
    (GUARD_OVER[0].load(Relaxed), GUARD_OVER[1].load(Relaxed))
}

/// Per site and piece: (calls, bytes) so far.
pub fn counts() -> [[(u64, u64); PIECES]; SITES.len()] {
    std::array::from_fn(|s| std::array::from_fn(|p| (COUNTS[s][p][0].load(Relaxed), COUNTS[s][p][1].load(Relaxed))))
}

/// Frames the title presented so far.
pub fn frames() -> u64 {
    crate::queue::frames_presented()
}

/// Installs the guards' fault handler now if the runtime uses one (the safe copies'), so that a handler
/// registered after this call runs ahead of it.
pub fn guard_handler_installed() {
    #[cfg(windows)]
    let _ = crate::safecopy::on();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nothing(_: usize, _: usize) {}

    /// Counted per piece, and only the bytes inside the range.
    #[test]
    fn sites_count_per_piece_inside_the_range() {
        let base = 0x7_0000_0000;
        set_range(base, base + 0x30_0000, &[base, base + 0x10_0000, base + 0x20_0000], nothing);
        own(HEAP_SYNC, base - 0x1000, 0x2000);
        own(HEAP_SYNC, base + 0x18_0000, 0x10);
        own(HEAP_SYNC, base + 0x40_0000, 0x10);
        let c = counts();
        assert_eq!(c[HEAP_SYNC][0], (1, 0x1000));
        assert_eq!(c[HEAP_SYNC][1], (1, 0x10));
        assert_eq!(c[HEAP_SYNC][2], (0, 0));
        set_range(0, 0, &[], nothing);
    }
}
