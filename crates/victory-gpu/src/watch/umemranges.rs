//! Ranges of title memory as the guards are told them: what the runtime gave the title ([`title_owns`]),
//! umem's CPU-mapped ones (`title_umem_mapped`, watched like views) and GPU-only views (boat30-3, C2: victory-hle xmem `show_pool` gives a pool view in one of the
//! title's GPU-only view spaces, console protection 0x800, the GPU's binding alone, with nothing mapped for
//! the CPU; the guards keep their blocks as read-only without a VirtualProtect, [`gpu_only_blocks`]).
use std::sync::Mutex;

use super::BLOCK;

/// Ranges of title memory with a GPU-only view (victory-hle xmem `show_pool` in a GPU-only view space,
/// console protection 0x800): bound on the GPU, nothing mapped for the CPU, start -> end. No CPU write can
/// reach them (the title's faults on the console as here; our own writers go through the pool window), so
/// the guards count their blocks as read-only without a VirtualProtect, which a placeholder refuses
/// ([`gpu_only_blocks`]).
static GPU_ONLY: Mutex<std::collections::BTreeMap<usize, usize>> = Mutex::new(std::collections::BTreeMap::new());
static GPU_ONLY_ANY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// victory-hle made (`on`) or took away a GPU-only view of `[at, at + len)` (see [`GPU_ONLY`]).
pub fn title_gpu_only_mapped(at: usize, len: usize, on: bool) {
    let mut m = GPU_ONLY.lock().unwrap_or_else(|e| e.into_inner());
    GPU_ONLY_ANY.store(true, std::sync::atomic::Ordering::Relaxed);
    if on {
        m.insert(at, at + len);
    } else {
        m.remove(&at);
    }
}

/// Whether every byte of blocks `[from, to)` is in a GPU-only view: guarded as they are, with no
/// protection change (nothing CPU-mapped there to change; the title's own aliases of their pages are
/// guarded through `cover` as before).
pub(crate) fn gpu_only_blocks(from: usize, to: usize) -> bool {
    if !GPU_ONLY_ANY.load(std::sync::atomic::Ordering::Relaxed) || from >= to {
        return false;
    }
    let m = GPU_ONLY.lock().unwrap_or_else(|e| e.into_inner());
    let (mut at, end) = (from * BLOCK, to * BLOCK);
    while at < end {
        match m.range(..=at).next_back() {
            Some((_, &e)) if e > at => at = e,
            _ => return false,
        }
    }
    true
}


/// Ranges of title memory that umem (VICTORY_UMEM) backs with dma-buf mappings: start -> end.
static UMEM: Mutex<std::collections::BTreeMap<usize, usize>> = Mutex::new(std::collections::BTreeMap::new());
static UMEM_ANY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// umem mapped (`on`) or unmapped `[at, at + len)`: the kernel's write watch does not see
/// writes there, so such memory is watched by the guards like a view.
pub fn title_umem_mapped(at: usize, len: usize, on: bool) {
    let mut m = UMEM.lock().unwrap_or_else(|e| e.into_inner());
    UMEM_ANY.store(true, std::sync::atomic::Ordering::Relaxed);
    if on {
        m.insert(at, at + len);
    } else {
        m.remove(&at);
    }
    // (The caller tells the change itself: `title_memory_remapped` after a mapping,
    // `title_memory_unmapping` before an unmapping.)
}

pub(super) fn umem_has(at: usize) -> bool {
    if !UMEM_ANY.load(std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    let m = UMEM.lock().unwrap_or_else(|e| e.into_inner());
    !m.is_empty() && m.range(..=at).next_back().is_some_and(|(_, &end)| at < end)
}

pub(super) fn umem_overlaps(start: usize, end: usize) -> bool {
    if !UMEM_ANY.load(std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    let m = UMEM.lock().unwrap_or_else(|e| e.into_inner());
    !m.is_empty() && m.range(..end).next_back().is_some_and(|(_, &e)| e > start)
}

/// What the runtime gave the title, start -> end, merged: its allocations and commits
/// (`title_memory_allocated`) and its placeholder reservations (`title_placeholder_reserved`), until it
/// releases them (`title_memory_freed` with no length). Lets the live guards tell title memory from
/// Wine's without asking Windows: a `VirtualQuery` costs ~100 us under Wine's `virtual_mutex` (it walks the
/// region's page bytes to its end), and asking it per guarded block was most of the #171 slowdown.
static TITLE: Mutex<std::collections::BTreeMap<usize, usize>> = Mutex::new(std::collections::BTreeMap::new());

/// Each call's own range, start -> end, unmerged: what a release with no length (the whole allocation at
/// its start) takes away, without asking Windows where the allocation ends.
static GIVEN: Mutex<std::collections::BTreeMap<usize, usize>> = Mutex::new(std::collections::BTreeMap::new());

/// The runtime gave the title `[at, at + len)` (allocated, committed or reserved as a placeholder).
pub(super) fn title_given(at: usize, len: usize) {
    if len == 0 {
        return;
    }
    let (mut from, mut to) = (at, at.saturating_add(len));
    {
        let mut g = GIVEN.lock().unwrap_or_else(|e| e.into_inner());
        let end = g.entry(at).or_insert(to);
        *end = (*end).max(to);
    }
    let mut m = TITLE.lock().unwrap_or_else(|e| e.into_inner());
    // Merge with every range that overlaps or touches `[from, to)`.
    while let Some((&s, &e)) = m.range(..=to).next_back() {
        if e < from {
            break;
        }
        m.remove(&s);
        from = from.min(s);
        to = to.max(e);
    }
    m.insert(from, to);
}

/// The title releases or decommits `[at, at + len)`, or with no length the whole allocation at `at`.
/// A release is no longer its memory (Wine may put its own there next); a decommit (a length) stays the
/// title's reservation, so only a whole release takes the range away.
pub(super) fn title_released(at: usize, len: usize) {
    if len != 0 {
        return;
    }
    let end = {
        let mut g = GIVEN.lock().unwrap_or_else(|e| e.into_inner());
        let Some(end) = g.get(&at).copied() else {
            return;
        };
        // Commits inside the allocation were given on their own: they go with it.
        let inside: Vec<usize> = g.range(at..end).map(|(&s, _)| s).collect();
        for s in inside {
            g.remove(&s);
        }
        end
    };
    let mut m = TITLE.lock().unwrap_or_else(|e| e.into_inner());
    let hit: Vec<(usize, usize)> = m.range(..end).rev().take_while(|&(_, &e)| e > at).map(|(&s, &e)| (s, e)).collect();
    for (s, e) in hit {
        m.remove(&s);
        if s < at {
            m.insert(s, at);
        }
        if e > end {
            m.insert(end, e);
        }
    }
}

/// Whether all of `[from, to)` lies in what the runtime gave the title ([`TITLE`]).
pub(super) fn title_owns(from: usize, to: usize) -> bool {
    let m = TITLE.lock().unwrap_or_else(|e| e.into_inner());
    m.range(..=from).next_back().is_some_and(|(_, &e)| to <= e)
}

/// The runtime gave the title `[at, at + len)`: title memory for the live guards ([`title_given`]), and
/// blocks there they found to be none are asked again.
pub(super) fn title_memory_given(at: usize, len: usize) {
    if len == 0 {
        return;
    }
    title_given(at, len);
    let mut g = super::guards();
    let blocks: Vec<usize> = g.not_title.range(at / BLOCK..at.saturating_add(len).div_ceil(BLOCK)).copied().collect();
    for block in blocks {
        g.not_title.remove(&block);
    }
}

/// The end of the allocation at `at`, if `inside` lies in it; else `at`.
pub(super) fn allocation_end(at: usize, inside: usize) -> usize {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    let ask = |address: usize| {
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        let n = unsafe { VirtualQuery(address as *const _, &mut info, size_of_val(&info)) };
        (n != 0 && info.AllocationBase as usize == at)
            .then(|| (info.BaseAddress as usize).saturating_add(info.RegionSize))
    };
    let mut end = at;
    let mut next = ask(inside.max(at));
    while let Some(to) = next {
        end = to;
        next = ask(to);
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_ranges_merge_and_release_in_part() {
        let base = 0x7f00_0000_0000usize;
        title_given(base, 0x10000);
        // A commit inside the first allocation, and a second allocation right after it.
        title_given(base + 0x4000, 0x2000);
        title_given(base + 0x10000, 0x10000);
        title_given(base + 0x40000, 0x10000);
        assert!(title_owns(base, base + 0x20000));
        assert!(!title_owns(base, base + 0x28000));
        assert!(title_owns(base + 0x40000, base + 0x50000));
        // A decommit (a length) keeps the reservation the title's.
        title_released(base + 0x4000, 0x2000);
        assert!(title_owns(base, base + 0x20000));
        // A release of the second allocation takes away its range only; the first stays.
        title_released(base + 0x10000, 0);
        assert!(title_owns(base, base + 0x10000));
        assert!(!title_owns(base + 0x10000, base + 0x11000));
        title_released(base, 0);
        title_released(base + 0x40000, 0);
        assert!(!title_owns(base, base + 0x1000));
        assert!(!title_owns(base + 0x40000, base + 0x41000));
    }
}
