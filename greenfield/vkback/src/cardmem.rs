//! Card memory as vkback sees it (umem card.rs, victory-hle `VICTORY_CARD_PART`): ranges of title memory that
//! are CPU-mappable VRAM, the only copy of their bytes, which the GPU reads and writes freely through the title
//! window. The VRAM copy policy leaves them out (vramcopy.rs: no candidates, no GPU-written marks, no guard
//! requests), and the CPU reads this backend makes there are counted ([`note`]; 26 MB/s): `read_self` refuses
//! them (umem's `cpu_read_ok` sees VRAM), `peek_small` reads them (a few bytes each).
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Reads counted, by [`Read`]: calls, bytes.
static READS: [[AtomicU64; 2]; 2] = [const { [const { AtomicU64::new(0) }; 2] }; 2];

/// Who read card memory.
#[derive(Clone, Copy)]
pub(crate) enum Read {
    /// `read_self` (refused there: umem says VRAM).
    ReadSelf = 0,
    /// `peek_small` (read).
    PeekSmall = 1,
}

/// A CPU read of `[addr, addr + len)` by `who`: counted when it touches card memory.
#[inline]
pub(crate) fn note(who: Read, addr: u64, len: usize) {
    if umem::card::overlaps(addr, len as u64) {
        READS[who as usize][0].fetch_add(1, Relaxed);
        READS[who as usize][1].fetch_add(len as u64, Relaxed);
    }
}

/// The parts of `[addr, addr + len)` outside card memory (all of it when there is none).
#[inline]
pub(crate) fn outside(addr: u64, len: u64) -> Option<Vec<(u64, u64)>> {
    umem::card::overlaps(addr, len).then(|| umem::card::outside(addr, len))
}

/// A line every 5 s once card memory is placed.
pub(crate) fn line() -> Option<String> {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let ranges = umem::card::ranges();
    if ranges.is_empty() {
        return None;
    }
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if last.is_some_and(|t| now.duration_since(t) < Duration::from_secs(5)) {
        return None;
    }
    *last = Some(now);
    let r: Vec<String> = ranges.iter().map(|(s, e)| format!("{s:#x}+{:#x}", e - s)).collect();
    let n = |w: Read, k: usize| READS[w as usize][k].load(Relaxed);
    Some(format!(
        "card memory {}: CPU reads by vkback there: read_self {} calls {} B (refused), peek_small {} calls {} B (read at 26 MB/s), umem backing reads (all memory) {}",
        r.join(", "),
        n(Read::ReadSelf, 0),
        n(Read::ReadSelf, 1),
        n(Read::PeekSmall, 0),
        n(Read::PeekSmall, 1),
        crate::selfread::backing_reads()
    ))
}
