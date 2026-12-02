//! vkback live guards (split from watch.rs, AGENTS.md rule 4): the texture ranges vkback names are
//! guarded, writes to them are noted, and each batch takes the notes and guards the blocks again.

use super::*;

// ---- vkback live: title writes pushed to the renderer -------------------------------------------
//
// The D3D12 path asks, per submission, which pages of each texture it samples were written
// (`writes`). vkback (`VICTORY_VKBACK`) renders in the unix library and cannot ask; instead it
// names the texture ranges to guard (`OP_LIVE_GUARDS`, [`live_guard`]) and the writes come to it:
// every guard fault, kernel write ([`writing`]), remapping ([`title_memory_remapped`]) and write
// of ours through another view ([`title_memory_written`]) is noted, and at each batch handed to
// the unix side ([`live_take_written`]) the notes go along and the blocks are guarded again.
// Blocks the D3D12 path guards stay its own: a block guarded again here is left out of its clean
// set, so its own asking still sees the write.

struct LiveGuards {
    /// Blocks vkback wants guarded, with the number of its ranges in each.
    blocks: BTreeMap<usize, u32>,
    /// Written blocks not guarded again yet (a remapping was under way).
    rearm: BTreeSet<usize>,
    /// Blocks of other views made read-only for a vkback block ([`live_cover`]), with that block.
    /// A write through one opens only it ([`open`] with `VICTORY_OPEN_ONE_VIEW`, the default), and
    /// is noted at its own address, which is no block of vkback's: this says which block to guard
    /// again (and so cover again) and tell as written. Stale entries (the block no longer
    /// vkback's) are skipped.
    covers: BTreeMap<usize, usize>,
    /// How many `covers` entries the last pruning kept: the next one waits until there are twice
    /// as many ([`live_guard`]).
    covers_kept: usize,
}

static LIVE: Mutex<LiveGuards> = Mutex::new(LiveGuards {
    blocks: BTreeMap::new(),
    rearm: BTreeSet::new(),
    covers: BTreeMap::new(),
    covers_kept: 0,
});

/// Written since the last batch: (start, end). A lock of its own, held only to add or take, never
/// with another taken under it: noting a write (DirectStorage's workers, the fault handler) does not
/// wait for [`LIVE`], which the renderer holds while it guards blocks again (a `VirtualProtect` per
/// run of blocks, [`live_take_written`]). A note that comes while it does goes with the next batch,
/// as one that waited for [`LIVE`] did. (DirectStorage's workers waited 0.3-0.45 ms a request for
/// [`LIVE`] in the stream-in, dstor m3; the A/B switch `VICTORY_LIVE_NOTE_SPLIT` was removed in the
/// merge, rule 28: live wait 132 -> 0 us a request, kept under rule 26, dstorage.md.)
static LIVE_WRITTEN: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());

fn live_written() -> std::sync::MutexGuard<'static, Vec<(usize, usize)>> {
    LIVE_WRITTEN.lock().unwrap_or_else(|e| e.into_inner())
}

static LIVE_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn live() -> std::sync::MutexGuard<'static, LiveGuards> {
    if let Ok(l) = LIVE.try_lock() {
        return l;
    }
    lock_waited(1, || LIVE.lock().unwrap_or_else(|e| e.into_inner()))
}

/// A write fault opened a guarded block (counted for the stats line, diagnostics builds); takes the
/// handler's `drop` of its guards so the count costs no line in watch.rs (over its size limit).
pub(super) fn fault_opened(_dropped: ()) {
    #[cfg(feature = "diagnostics")]
    crate::vklive::LIVE_WAITS[6].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Notes `[at, at + len)` written, for vkback.
pub(super) fn live_note(at: usize, len: usize) {
    if len == 0 || !LIVE_ON.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    live_written().push((at, at.saturating_add(len)));
}

/// A write fault at `at` in a block vkback has guarded that the guards no longer hold as
/// read-only (a remapping cleared their note after we protected it): write access back, noted.
pub(super) fn live_reopen(at: usize) -> bool {
    use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
    if !LIVE_ON.load(std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    let block = at / BLOCK;
    let l = live();
    if !l.blocks.contains_key(&block) {
        return false;
    }
    let mut old = 0;
    // SAFETY: a block of title memory we may have made read-only.
    let ok = unsafe { VirtualProtect((block * BLOCK) as *const _, BLOCK, PAGE_READWRITE, &mut old) } != 0;
    if ok {
        live_written().push((block * BLOCK, (block + 1) * BLOCK));
    }
    ok
}

/// Diagnostics, since the start: blocks vkback guards whose pages other views show (covered as
/// [`cover`] does), and of those, the times one could not be covered (then told as written).
pub(crate) static LIVE_ALIASES: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Blocks vkback asked to guard that are no title memory (neither umem's nor a view, [`is_view`]),
/// left writable: counted, the first 16 logged in full.
pub(crate) static LIVE_NOT_TITLE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Whether block `b` may be guarded: title memory, as [`guard`] asks of its ranges ([`is_view`]:
/// umem's mappings, views, or nothing mapped now). Without it, a texture range the title names at
/// 0x1_0000_0000, below its first umem mapping, covered two Wine thread stacks: `live_protect`'s
/// whole run failed across their views, its block-by-block retry made all 32 blocks read-only, and
/// the thread owning the upper stack faulted at once in Wine's syscall dispatcher writing its
/// syscall frame (docs/learnings/wine-unixlib.md, "Live guards on Wine thread stacks").
///
/// Memory the runtime gave the title is answered from its own record ([`super::title_owns`], umem's
/// ranges) without asking Windows: a `VirtualQuery` costs ~100 us under Wine's `virtual_mutex`, and asking
/// it for every guarded block (re-guarded thousands of times a second while the world streams in) was the
/// slowdown on #171. Anything else is asked once ([`is_view`]: a view mapped some other way); a block found
/// no title memory is noted (`Guards::not_title`) until the runtime gives the title memory there.
fn live_title_block(g: &mut Guards, b: usize) -> bool {
    let (from, to) = (b * BLOCK, (b + 1) * BLOCK);
    if super::title_owns(from, to) || umem_has(from) {
        return true;
    }
    if !g.not_title.contains(&b) {
        if is_view(from, to) {
            return true;
        }
        g.not_title.insert(b);
    }
    let n = LIVE_NOT_TITLE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if n < 16 {
        tracing::error!(
            block = format_args!("{:#x}", b * BLOCK),
            so_far = n + 1,
            "vkback guards: a block asked to be guarded is no title memory (neither umem's nor a view); \
             left writable, not guarded (counted in LIVE_NOT_TITLE)"
        );
    }
    false
}

/// Makes the blocks read-only that are not already, and notes them guarded (not clean: the D3D12
/// path's own asking still copies them once). Leaves out blocks that are no title memory
/// ([`live_title_block`]), blocks that fail (not mapped now) and
/// blocks the kernel writes or a remapping changes now (`Guards::kernel`, `Guards::changing`:
/// [`guard`] leaves those as they are too). Called with the guards held; [`PROTECTED`] is set
/// ahead of the protection, as [`guard`] does, so a fault in between waits for the lock.
///
/// Every other view of a guarded block's pages is made read-only too, as [`protect`] does with
/// [`cover`]: the title writes a texture's pages through another view of them (the Bink intro's
/// planes: guarded, read-only and never faulting while the video played, b3/b5), and [`open`]
/// then opens and notes every view, the texture's own among them. Returns the guarded blocks
/// whose other views could not all be made read-only: a write through those would not be seen,
/// so the caller tells them as written until they can be ([`cover`]: "not clean"); and the
/// blocks left out because the kernel writes them or a remapping changes them now, which the
/// caller keeps in `LiveGuards::rearm` to guard at a later batch.
fn live_protect(
    g: &mut Guards,
    covers: &mut BTreeMap<usize, usize>,
    blocks: impl Iterator<Item = usize>,
) -> (Vec<usize>, Vec<usize>) {
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, VirtualProtect};
    let asked: Vec<usize> = blocks.collect();
    let mut held_off: Vec<usize> = Vec::new();
    let mut todo: Vec<usize> = Vec::with_capacity(asked.len());
    for &b in &asked {
        if g.protected.contains(b) {
            continue;
        }
        if g.kernel.iter().chain(&g.changing).any(|&(from, to)| from <= b && b < to) {
            held_off.push(b);
        } else if live_title_block(g, b) {
            todo.push(b);
        }
    }
    let set = |from: usize, to: usize| {
        if super::gpu_only_blocks(from, to) {
            return true;
        }
        let mut old = 0;
        // SAFETY: title memory; only its protection changes.
        unsafe { VirtualProtect((from * BLOCK) as *const _, (to - from) * BLOCK, PAGE_READONLY, &mut old) != 0 }
    };
    let mut i = 0;
    while i < todo.len() {
        let mut k = i + 1;
        while k < todo.len() && todo[k] == todo[k - 1] + 1 {
            k += 1;
        }
        for &b in &todo[i..k] {
            PROTECTED.set(b);
        }
        if set(todo[i], todo[k - 1] + 1) {
            for &b in &todo[i..k] {
                g.protected.insert(b);
            }
        } else {
            for &b in &todo[i..k] {
                if set(b, b + 1) {
                    g.protected.insert(b);
                } else {
                    PROTECTED.clear(b);
                }
            }
        }
        i = k;
    }
    (live_cover(g, covers, &asked), held_off)
}

/// A kernel write ([`super::kernel_writing`]) ends: `kernel[i]`, its blocks, goes, and they are
/// noted written. A batch that took them while the kernel wrote told part of what it reads and
/// left them unguarded (busy, [`live_protect`]); this note tells the whole of it and has them
/// guarded again at the next batch.
pub(super) fn kernel_write_ended(kernel: &mut Vec<(usize, usize)>, i: usize) {
    let (first, last) = kernel.swap_remove(i);
    live_note(first * BLOCK, (last - first) * BLOCK);
}

/// [`cover`] for vkback's blocks (in order): the other views of those of them that are guarded
/// now are made read-only ([`protect_alias`]) and noted in `covers`. Returns the blocks not all of
/// whose views could be.
fn live_cover(g: &mut Guards, covers: &mut BTreeMap<usize, usize>, blocks: &[usize]) -> Vec<usize> {
    use std::sync::atomic::Ordering::Relaxed;
    let mut uncovered = vec![];
    let mut i = 0;
    while i < blocks.len() {
        let mut k = i + 1;
        while k < blocks.len() && blocks[k] == blocks[k - 1] + 1 {
            k += 1;
        }
        for (page, others) in elsewhere(blocks[i] * BLOCK, (blocks[k - 1] + 1 - blocks[i]) * BLOCK) {
            let block = page / BLOCK;
            if !g.protected.contains(block) {
                continue;
            }
            LIVE_ALIASES[0].fetch_add(1, Relaxed);
            g.aliased.insert(block);
            // Every view, not up to the first that fails.
            let covered = others.into_iter().fold(true, |all, other| {
                covers.insert(other / BLOCK, block);
                protect_alias(g, other / BLOCK) & all
            });
            if !covered {
                uncovered.push(block);
            }
        }
        i = k;
    }
    if !uncovered.is_empty() {
        let n = LIVE_ALIASES[1].fetch_add(uncovered.len() as u64, Relaxed);
        static TOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !TOLD.swap(true, Relaxed) {
            tracing::warn!(
                block = format_args!("{:#x}", uncovered[0] * BLOCK),
                so_far = n + uncovered.len() as u64,
                "vkback guards: another view of a guarded texture page could not be made read-only; \
                 told as written at each batch until it can (counted in LIVE_ALIASES)"
            );
        }
    }
    uncovered
}

/// Set in a guard request's length: stop guarding the range.
const UNGUARD: u64 = 1 << 63;
/// Set in a guard request's length: tell the range's blocks as written once they are guarded, so
/// vkback knows when the guard is up (`vkback::vramcopy`: a copy taken after that report misses
/// no write). A block guarded at once is told with the next batch that takes the writes; one
/// put off (`LiveGuards::rearm`) is told when it is guarded ([`live_take_written`]).
const REPORT: u64 = 1 << 62;

/// vkback's guard requests: (start, length) ranges to guard, or to stop guarding with
/// `length | UNGUARD`; `length | REPORT` asks for a report once the guard is up.
///
/// shortcut: a write between vkback's first fill (when the GPU runs it) and the guard going up
/// here is not seen until the next write. Counting each new range as written closed that, but
/// filled every texture twice: the title places thousands of textures anew a second during the
/// intro (tex-r3: 7.6 s of refills per 5 s). The texture watch asks without `REPORT`.
pub(crate) fn live_guard(ranges: &[(u64, u64)]) {
    if ranges.is_empty() {
        return;
    }
    LIVE_ON.store(true, std::sync::atomic::Ordering::Relaxed);
    // Card memory is never guarded: its blocks are told written at every batch (`crate::card`).
    let ranges = &crate::card::take_guards(ranges, BLOCK, UNGUARD, REPORT);
    install();
    // While a remapping is under way, protecting could outlive its note: then at the next batch.
    let reading = title_memory_reading_now();
    let mut g = guards();
    let mut l = live();
    let (mut fresh, mut report) = (vec![], BTreeSet::new());
    for &(a, n) in ranges {
        let unguard = n & UNGUARD != 0;
        let tell = n & REPORT != 0;
        let (a, n) = (a as usize, (n & !(UNGUARD | REPORT)) as usize);
        for b in a / BLOCK..a.saturating_add(n).div_ceil(BLOCK) {
            if unguard {
                if let Some(c) = l.blocks.get_mut(&b) {
                    *c -= 1;
                    if *c == 0 {
                        l.blocks.remove(&b);
                    }
                }
            } else {
                *l.blocks.entry(b).or_default() += 1;
                fresh.push(b);
                if tell {
                    report.insert(b);
                }
            }
        }
    }
    fresh.sort_unstable();
    fresh.dedup();
    // Entries of blocks vkback let go: dropped now and then, not per unguard (no reverse index).
    // Stale ones are skipped where they are read, so how often this runs changes no outcome; once
    // the map has grown to twice what the last pruning kept, the cost stays a constant per entry.
    // (The old rule pruned whenever the map held more than 65,536 entries: with more live entries than
    // that, a `retain` over the whole map at every batch, 10-14 % of the title's submitting thread in the
    // boat stream-in, twait t2. The A/B switch `VICTORY_LIVE_PRUNE_GROW` was removed in the merge, rule 28:
    // prunings 7.5-7.9 s -> 0 per 45 s of stream-in, title-waits.md.)
    let floor = (2 * l.covers_kept).max(1 << 16);
    if l.covers.len() > floor {
        let began = std::time::Instant::now();
        let LiveGuards { covers, blocks, covers_kept, .. } = &mut *l;
        covers.retain(|_, b| blocks.contains_key(b));
        *covers_kept = covers.len();
        #[cfg(feature = "diagnostics")]
        {
            let w = &crate::vklive::LIVE_WAITS;
            w[4].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            w[5].fetch_add(began.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
        }
        let _ = began;
    }
    let stuck = stuck_on();
    if stuck {
        REPORTS[0].fetch_add(report.len() as u64, std::sync::atomic::Ordering::Relaxed);
    }
    if reading.is_some() {
        let (uncovered, held_off) = live_protect(&mut g, &mut l.covers, fresh.into_iter());
        for b in &held_off {
            report.remove(b);
        }
        if stuck {
            let unguarded: Vec<usize> = report.iter().copied().filter(|&b| !g.protected.contains(b)).collect();
            let umem = unguarded.iter().filter(|&&b| umem_has(b * BLOCK)).count();
            let other = unguarded.iter().filter(|&&b| !is_view(b * BLOCK, (b + 1) * BLOCK)).count();
            for (i, n) in [(1, report.len()), (3, held_off.len()), (5, unguarded.len()), (6, umem), (7, other)] {
                REPORTS[i].fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
            }
        }
        l.rearm.extend(held_off);
        live_written().extend(uncovered.into_iter().chain(report).map(|b| (b * BLOCK, (b + 1) * BLOCK)));
    } else {
        if stuck {
            REPORTS[2].fetch_add(report.len() as u64, std::sync::atomic::Ordering::Relaxed);
        }
        // Told when they are guarded, as every block guarded from `rearm` is.
        l.rearm.extend(fresh);
    }
}

/// `VKB_VC_STUCK=1` (debug; vkback vramcopy/stuck.rs): counts of guard requests with [`REPORT`]
/// for the `vkback guard reports:` line ([`reports_line`]).
fn stuck_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VKB_VC_STUCK").is_ok_and(|v| v.trim() == "1"))
}

/// Since the start, in blocks: asked with [`REPORT`]; told at once; put off while a remapping was
/// under way; put off while the kernel wrote them or a remapping changed them; told later when
/// guarded (`rearm`, any block); told at once although not read-only, and of those the ones umem
/// maps for the CPU, and the ones that are no title memory or a view now ([`is_view`]).
static REPORTS: [std::sync::atomic::AtomicU64; 8] = [const { std::sync::atomic::AtomicU64::new(0) }; 8];

/// With `VKB_VC_STUCK=1`, the counts of [`REPORTS`] and the blocks put off now.
pub(crate) fn reports_line() -> Option<String> {
    if !stuck_on() {
        return None;
    }
    let n: Vec<u64> = REPORTS.iter().map(|a| a.load(std::sync::atomic::Ordering::Relaxed)).collect();
    let put_off = live().rearm.len();
    Some(format!(
        "vkback guard reports: blocks asked with a report {}, told at once {} (of them not read-only {}: umem-mapped {}, no title memory {}), put off during a remapping {}, put off while busy {}, told later when guarded {}; put off now {put_off}",
        n[0], n[1], n[5], n[6], n[7], n[2], n[3], n[4]
    ))
}

/// What was written since the last batch (merged ranges), with vkback's blocks among it guarded
/// again first: a write after this faults anew and goes with a later batch. Blocks put off
/// before (`LiveGuards::rearm`) and guarded now are told too: they were open until now, and a
/// write to them in that time was told by nothing else.
pub(crate) fn live_take_written() -> Vec<(usize, usize)> {
    if !LIVE_ON.load(std::sync::atomic::Ordering::Relaxed) {
        return vec![];
    }
    let reading = title_memory_reading_now();
    let mut g = guards();
    let mut l = live();
    let mut w = std::mem::take(&mut *live_written());
    w.extend(crate::card::watched_written(BLOCK));
    if w.is_empty() && (l.rearm.is_empty() || reading.is_none()) {
        return vec![];
    }
    w.sort_unstable();
    let mut merged: Vec<(usize, usize)> = vec![];
    for (s, e) in w {
        match merged.last_mut() {
            Some(m) if s <= m.1 => m.1 = m.1.max(e),
            _ => merged.push((s, e)),
        }
    }
    // Blocks vkback let go of meanwhile are left as they are.
    let rearmed: BTreeSet<usize> = std::mem::take(&mut l.rearm).into_iter().filter(|b| l.blocks.contains_key(b)).collect();
    let mut want = rearmed.clone();
    // The blocks the ranges below tell already.
    let mut told = BTreeSet::new();
    let mut through_other_views = vec![];
    for &(s, e) in &merged {
        for (&b, _) in l.blocks.range(s / BLOCK..e.div_ceil(BLOCK)) {
            want.insert(b);
            told.insert(b);
        }
        // Written through another view of a vkback block's pages (the Bink planes: the title writes
        // them at title-0x600000000, b8): that block's bytes changed, and the view that was
        // written is open now; guarding the block again covers it again, as the D3D12 path's next
        // refresh of the texture does (`protect` -> `cover`).
        for (_, &b) in l.covers.range(s / BLOCK..e.div_ceil(BLOCK)) {
            if l.blocks.contains_key(&b) && told.insert(b) {
                want.insert(b);
                through_other_views.push((b * BLOCK, (b + 1) * BLOCK));
            }
        }
    }
    merged.extend(through_other_views);
    if reading.is_some() {
        // Blocks that fail are not mapped now: a mapping is noted written when it comes, and
        // guarded again then.
        // Blocks with a view left writable: told as written with the next batch too.
        #[cfg(feature = "diagnostics")]
        crate::vklive::LIVE_WAITS[7].fetch_add(want.len() as u64, std::sync::atomic::Ordering::Relaxed);
        let (uncovered, held_off) = live_protect(&mut g, &mut l.covers, want.into_iter());
        live_written().extend(uncovered.into_iter().map(|b| (b * BLOCK, (b + 1) * BLOCK)));
        // Put off again while the kernel writes them or a remapping changes them; told once
        // they are guarded (a kernel write's end notes its blocks written as well).
        let held_off: BTreeSet<usize> = held_off.into_iter().collect();
        for &b in rearmed.difference(&told) {
            if !held_off.contains(&b) {
                merged.push((b * BLOCK, (b + 1) * BLOCK));
                REPORTS[4].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
        l.rearm.extend(held_off);
    } else {
        // A remapping is under way: protecting now could outlive its note; next batch.
        l.rearm = want;
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_WRITE, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, MEMORY_BASIC_INFORMATION,
        MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READONLY, PAGE_READWRITE, UnmapViewOfFile, VirtualAlloc,
        VirtualFree, VirtualQuery,
    };

    fn protection(at: usize) -> u32 {
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        assert_ne!(unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) }, 0);
        info.Protect
    }

    /// Private memory vkback names (Wine's thread stacks at the start of the title window,
    /// wine-unixlib.md) stays writable and is counted; a view asked in the same call is guarded.
    #[test]
    fn live_guards_leave_memory_that_is_no_title_memory_writable() {
        use std::sync::atomic::Ordering::Relaxed;
        // SAFETY: a fresh private allocation of two blocks, freed at the end.
        let private =
            unsafe { VirtualAlloc(std::ptr::null(), 2 * BLOCK, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as usize;
        assert_ne!(private, 0);
        // SAFETY: a pagefile section of two blocks, mapped read-write, unmapped at the end.
        let view = unsafe {
            let section =
                CreateFileMappingW(-1isize as _, std::ptr::null(), PAGE_READWRITE, 0, (2 * BLOCK) as u32, std::ptr::null());
            assert!(!section.is_null());
            MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, 2 * BLOCK).Value as usize
        };
        assert_ne!(view, 0);
        // SAFETY: a fresh private allocation of one block the runtime is told it gave the title, freed at the end.
        let given = unsafe { VirtualAlloc(std::ptr::null(), BLOCK, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as usize;
        assert_ne!(given, 0);
        title_memory_allocated(given, BLOCK);
        let refused = LIVE_NOT_TITLE.load(Relaxed);
        let blocks = [private / BLOCK, private / BLOCK + 1, view / BLOCK, view / BLOCK + 1, given / BLOCK];
        {
            let mut g = guards();
            let mut l = live();
            live_protect(&mut g, &mut l.covers, blocks.into_iter());
        }
        assert_eq!(protection(private), PAGE_READWRITE);
        assert_eq!(protection(private + BLOCK), PAGE_READWRITE);
        // Other tests may count refusals of their own meanwhile, never fewer than ours.
        assert!(LIVE_NOT_TITLE.load(Relaxed) >= refused + 2);
        // SAFETY: our private memory, writable as before.
        unsafe { ((private + BLOCK + 8) as *mut u8).write_volatile(1) };
        assert_eq!(protection(view), PAGE_READONLY);
        assert_eq!(protection(view + BLOCK), PAGE_READONLY);
        // Private memory the title was given is title memory, guarded without asking Windows.
        assert_eq!(protection(given), PAGE_READONLY);
        // Memory found no title memory is noted, so the next guarding does not ask Windows again.
        assert!(guards().not_title.contains(&(private / BLOCK)));
        title_memory_freed(given, 0);
        // Before the view goes, as the runtime does: the address may be another test's the moment it is free.
        title_memory_unmapping(view, 2 * BLOCK);
        // SAFETY: our view and our allocation.
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view as *mut _ });
            VirtualFree(private as *mut _, 0, MEM_RELEASE);
            VirtualFree(given as *mut _, 0, MEM_RELEASE);
        }
    }

    /// The tests below take the written ranges, which are one list for the process: one at a time.
    static TAKING: Mutex<()> = Mutex::new(());

    /// A view of one block of a fresh pagefile section, read-write.
    fn one_block_view() -> usize {
        // SAFETY: a pagefile section of one block, mapped read-write; the test unmaps it ([`let_go`]).
        let view = unsafe {
            let section = CreateFileMappingW(-1isize as _, std::ptr::null(), PAGE_READWRITE, 0, BLOCK as u32, std::ptr::null());
            assert!(!section.is_null());
            MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, BLOCK).Value as usize
        };
        assert_ne!(view, 0);
        view
    }

    fn let_go(view: usize) {
        {
            let mut l = live();
            l.blocks.remove(&(view / BLOCK));
            l.rearm.remove(&(view / BLOCK));
        }
        title_memory_unmapping(view, BLOCK);
        // SAFETY: our view.
        unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: view as *mut _ }) };
    }

    /// Takes the written ranges until block `view` is read-only (a remapping elsewhere in the process
    /// may put a take off); what those takes told.
    fn take_until_guarded(view: usize) -> Vec<(usize, usize)> {
        let mut told = vec![];
        for _ in 0..1000 {
            told.extend(live_take_written());
            if protection(view) == PAGE_READONLY {
                return told;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("block {view:#x} never guarded");
    }

    fn tells(told: &[(usize, usize)], view: usize) -> bool {
        told.iter().any(|&(s, e)| s <= view && view + BLOCK <= e)
    }

    /// A block put off at a batch (a remapping was under way) is told when a later batch guards it:
    /// it was writable until then.
    #[test]
    fn live_blocks_guarded_from_rearm_are_told() {
        let _one = TAKING.lock().unwrap_or_else(|e| e.into_inner());
        let view = one_block_view();
        LIVE_ON.store(true, std::sync::atomic::Ordering::Relaxed);
        {
            let mut l = live();
            l.blocks.insert(view / BLOCK, 1);
            l.rearm.insert(view / BLOCK);
        }
        let told = take_until_guarded(view);
        assert!(tells(&told, view), "{told:x?}");
        let_go(view);
    }

    /// A block the kernel writes while a batch takes the writes is told (with part of the read in it)
    /// and kept to guard later; the end of the kernel's write tells it again, and the batch after
    /// that guards it.
    #[test]
    fn live_kernel_writes_put_their_blocks_off_and_tell_them_at_the_end() {
        let _one = TAKING.lock().unwrap_or_else(|e| e.into_inner());
        let view = one_block_view();
        LIVE_ON.store(true, std::sync::atomic::Ordering::Relaxed);
        live().blocks.insert(view / BLOCK, 1);
        let reading = super::super::kernel_writing(view, BLOCK);
        live_note(view + 8, 4);
        let told = live_take_written();
        assert!(tells(&told, view), "{told:x?}");
        assert_eq!(protection(view), PAGE_READWRITE, "the kernel writes it");
        assert!(live().rearm.contains(&(view / BLOCK)), "kept to guard later");
        drop(reading);
        let told = take_until_guarded(view);
        assert!(tells(&told, view), "{told:x?}");
        let_go(view);
    }

    /// A request with `REPORT` is told once the block is guarded.
    #[test]
    fn live_requests_with_report_are_told_once_guarded() {
        let _one = TAKING.lock().unwrap_or_else(|e| e.into_inner());
        let view = one_block_view();
        live_guard(&[(view as u64, BLOCK as u64 | REPORT)]);
        let told = take_until_guarded(view);
        assert!(tells(&told, view), "{told:x?}");
        live_guard(&[(view as u64, BLOCK as u64 | UNGUARD)]);
        let_go(view);
    }
}
