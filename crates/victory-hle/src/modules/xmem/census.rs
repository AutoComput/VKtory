//! What the title asks its memory to be, as it asks: the protections it asks for ([`note_protection`], always), and
//! with `VKB_WRITE_CENSUS=1` (diagnostic, off by default) each reservation and allocation, for the join with vkback's
//! GPU-write and CPU-write census (vkback vramcopy/census.rs) by scripts/write_census.py. The question: which of
//! the title's allocations hold the buffers the GPU writes through unordered access, and the protection they were
//! asked with (0x400: write-combined), so that such memory can be placed at allocation where both processors reach
//! it.
//!
//! Lines (err.txt), each beginning `xmem census: `, `seq` one count over all of them:
//! - `alloc <seq> <at:#x> <size:#x> kind <kind:#x> flags <flags:#x> protect <protect:#x> placeholder <0|1>
//!   given <0|1>`: an `XMemVirtualAlloc` that succeeded, with the title's own kind, flags and protection
//!   (`placeholder`: a reservation of 64 KiB pages that `XMemMapPhysicalPages` fills; `given`: at the title's base);
//! - `piece <seq> <at:#x> <size:#x> protect <protect:#x>`: part of such a placeholder the title split off
//!   (`MEM_REPLACE_PLACEHOLDER`), with the protection asked for it;
//! - `default <seq> <at:#x> <size:#x> attributes <attributes:#x>`: `XMemAllocDefault`'s block at that address (the
//!   `alloc` line before it is its reservation);
//! - `free <seq> <at:#x> <size:#x>`: a release;
//! - `maps <reservation:#x> calls <n> pages <p>`: `XMemMapPhysicalPages` calls into a placeholder reservation, at
//!   every power-of-two count of calls.
//!
//! Rows past [`MAX_ROWS`] are counted, not listed (`not listed <n>` at every power of two).
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};

const MAX_ROWS: u64 = 50_000;

/// `VKB_WRITE_CENSUS=1`.
fn on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| {
        let on = std::env::var("VKB_WRITE_CENSUS").is_ok_and(|v| v.trim() == "1");
        if on {
            tracing::warn!("xmem census on (VKB_WRITE_CENSUS=1)");
        }
        on
    });
    *ON
}

static SEQ: AtomicU64 = AtomicU64::new(0);

fn row(what: impl FnOnce(u64) -> String) {
    let n = SEQ.fetch_add(1, Relaxed);
    if n < MAX_ROWS {
        tracing::info!("xmem census: {}", what(n));
    } else if (n - MAX_ROWS + 1).is_power_of_two() {
        tracing::info!("xmem census: not listed {}", n - MAX_ROWS + 1);
    }
}

/// Placeholder reservations: base -> (end, calls, pages mapped).
static PLACEHOLDERS: Mutex<BTreeMap<usize, (usize, u64, u64)>> = Mutex::new(BTreeMap::new());

/// An `XMemVirtualAlloc` of the title's: what it asked (`kind`, `flags`, `protect`) and where it got it (`at`,
/// null when refused).
#[allow(clippy::too_many_arguments)]
pub(super) fn alloc(at: usize, size: usize, asked_kind: u32, kind: u32, flags: u64, protect: u32, placeholder: bool, given: bool) {
    note_protection(protect, kind, flags, at, size);
    if !on() || at == 0 {
        return;
    }
    if placeholder {
        PLACEHOLDERS.lock().unwrap_or_else(|e| e.into_inner()).insert(at, (at + size, 0, 0));
    }
    row(|n| {
        format!(
            "alloc {n} {at:#x} {size:#x} kind {asked_kind:#x} flags {flags:#x} protect {protect:#x} placeholder {} given {}",
            u8::from(placeholder),
            u8::from(given)
        )
    });
}

/// Part of a placeholder the title split off and asked `protect` for.
pub(super) fn piece(at: usize, size: usize, protect: u32) {
    if on() {
        row(|n| format!("piece {n} {at:#x} {size:#x} protect {protect:#x}"));
    }
}

/// `XMemAllocDefault`'s block at `at` for `attributes`.
pub(super) fn default(at: usize, size: usize, attributes: u64) {
    if on() && at != 0 {
        row(|n| format!("default {n} {at:#x} {size:#x} attributes {attributes:#x}"));
    }
}

/// A release of the title's at `at`.
pub(super) fn freed(at: usize, size: usize) {
    if !on() {
        return;
    }
    PLACEHOLDERS.lock().unwrap_or_else(|e| e.into_inner()).remove(&at);
    row(|n| format!("free {n} {at:#x} {size:#x}"));
}

/// `XMemMapPhysicalPages(base, n, ..)`.
pub(super) fn mapped(base: usize, n: usize) {
    if !on() {
        return;
    }
    let mut p = PLACEHOLDERS.lock().unwrap_or_else(|e| e.into_inner());
    let Some((&at, e)) = p.range_mut(..=base).next_back().filter(|(_, e)| base < e.0) else { return };
    e.1 += 1;
    e.2 += n as u64;
    if e.1.is_power_of_two() {
        tracing::info!("xmem census: maps {at:#x} calls {} pages {}", e.1, e.2);
    }
}

/// What the title asks its memory to be (the console's protection, with the
/// bits that say how each processor reaches it: 0x200 uncached, 0x400
/// write-combined, 0x800 and on the GPU's): said for the 1st, 2nd, 4th.. time of
/// each, with how much so far. (For placing it: memory the CPU reaches
/// uncached or write-combined is memory it does not read.)
fn note_protection(protect: u32, kind: u32, flags: u64, at: usize, size: usize) {
    type Seen = std::collections::HashMap<(u32, u32, u64), (u64, usize)>;
    static SEEN: std::sync::Mutex<Option<Seen>> = std::sync::Mutex::new(None);
    let (n, bytes) = {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let e = seen.get_or_insert_with(Default::default).entry((protect, kind, flags)).or_default();
        *e = (e.0 + 1, e.1 + size);
        *e
    };
    if n.is_power_of_two() {
        tracing::info!(
            "title memory asked for as protection {protect:#x}, kind {kind:#x}, flags {flags:#x}: {n} times, {} MB, last {at:#x}+{size:#x}",
            bytes >> 20
        );
    }
}
