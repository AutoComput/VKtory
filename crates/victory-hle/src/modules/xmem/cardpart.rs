//! `VICTORY_CARD_PART` (ab, off by default): pieces of the title's 32-bit graphics reservation in card memory,
//! CPU-mappable VRAM that is the only copy of their bytes (umem card.rs): the driver's CPU mapping lies at the
//! piece's own address and the GPU has the same memory bound there, so both processors write the same bytes,
//! with no guard, no copy and no carry. The question it answers: what the frame costs with the memory both
//! processors write each frame (the reservation holds the instance-culling, constant and indirect-argument
//! buffers) in VRAM, and whether the picture stays right. Values: piece numbers in address order (`3`,
//! `3,4`) or `all`.
//!
//! The reservation is the largest 32-bit placeholder reservation of at least [`MIN_BYTES`] (xmem's
//! `LOW_RESERVATIONS`); its pieces are numbered in the order the title replaces them (`MEM_REPLACE_PLACEHOLDER`,
//! which comes in address order). A wanted piece is placed at the first mapping call that touches it, together
//! with the wanted pieces beside it no call has touched yet (one allocation for the run: the driver's search
//! for the place is spent once per allocation, 15-30 s of the calling thread, and allocations of 10 MiB and
//! less cannot be placed at all). A run that cannot be placed stays the title's placeholder: its pieces are
//! host pages as without the switch (said in the log, counted as fallbacks).
//!
//! In card memory xmem makes no view: a mapping call there notes which physical page each address shows,
//! and the page's bytes go into card memory ([`map`]: copied from the page's own storage, or zeros for a page
//! nothing ever wrote); a page unmapped or replaced there takes the card's bytes back to its storage (a CPU
//! read of card memory, 26 MB/s: counted). DirectStorage writes to a page shown there are written at the card
//! address ([`write_physical`]). Page-mapping copies from or to card memory are refused (counted, loud), and
//! the title's `VirtualFree` there is absorbed (the range is the driver's mapping).
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use super::{LOW_RESERVATIONS, PAGE, Slice, page_table};

/// The smallest reservation taken for the reservation (the title's is 185 MiB).
const MIN_BYTES: usize = 64 << 20;

/// `VICTORY_CARD_PART`: which piece numbers are wanted (`None`: off).
fn wanted() -> Option<&'static [bool; 64]> {
    static W: LazyLock<Option<[bool; 64]>> = LazyLock::new(|| {
        let v = std::env::var("VICTORY_CARD_PART").ok()?;
        let v = v.trim();
        if v.is_empty() || v == "0" || v == "off" {
            return None;
        }
        let mut w = [false; 64];
        if v == "all" {
            w = [true; 64];
        } else {
            for part in v.split(',') {
                match part.trim().parse::<usize>() {
                    Ok(i) if i < 64 => w[i] = true,
                    _ => {
                        tracing::warn!(value = v, "VICTORY_CARD_PART: not piece numbers or `all`; off");
                        return None;
                    }
                }
            }
        }
        tracing::warn!(value = v, "VICTORY_CARD_PART: pieces of the 32-bit graphics reservation in card memory (ab, not the default)");
        Some(w)
    });
    W.as_ref()
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Where {
    /// Wanted in card memory, not placed yet.
    Wanted,
    Card,
    /// Host pages (not wanted, or not placed).
    Host,
}

struct Piece {
    at: usize,
    len: usize,
    index: usize,
    /// A mapping call touched it.
    touched: bool,
    place: Where,
}

#[derive(Default)]
struct Card {
    /// The reservation: start, bytes.
    reservation: Option<(usize, usize)>,
    /// Its pieces in address order.
    pieces: Vec<Piece>,
    /// Card page address -> the physical page shown there.
    shown: BTreeMap<usize, Slice>,
    /// (section, page index) -> the card page address showing it.
    by_page: HashMap<(usize, usize), usize>,
}

/// Held through placements and mapping changes in card memory (never around a title access).
fn card() -> MutexGuard<'static, Card> {
    static C: LazyLock<Mutex<Card>> = LazyLock::new(Default::default);
    C.lock().unwrap_or_else(|e| e.into_inner())
}

/// The reservation (start, end) once a piece of it is seen: mapping calls elsewhere pass without a lock.
static RESERVATION: [std::sync::atomic::AtomicUsize; 2] = [const { std::sync::atomic::AtomicUsize::new(0) }; 2];

fn in_reservation(at: usize, len: usize) -> bool {
    at < RESERVATION[1].load(Relaxed) && RESERVATION[0].load(Relaxed) < at.saturating_add(len)
}

/// Card ranges placed: lock-free check for the hooks (`victory_gpu::card` holds the same ranges).
fn any() -> bool {
    victory_gpu::card::any()
}

const MAPS: usize = 0;
const ZEROED: usize = 1;
const COPIED_IN: usize = 2;
const COPIED_OUT: usize = 3;
const COPY_OUT_US: usize = 4;
const DS_WRITES: usize = 5;
const DS_BYTES: usize = 6;
const ALIASES_REFUSED: usize = 7;
const FREES_ABSORBED: usize = 8;
const FALLBACKS: usize = 9;
const PLACED_BYTES: usize = 10;
static COUNTS: [AtomicU64; 11] = [const { AtomicU64::new(0) }; 11];

fn count(i: usize, n: u64) {
    COUNTS[i].fetch_add(n, Relaxed);
}

fn key(s: &Slice) -> (usize, usize) {
    (Arc::as_ptr(&s.section) as usize, s.index)
}

/// xmem: the title replaced `[at, at + len)` of a placeholder (`MEM_REPLACE_PLACEHOLDER`) asking for `asked`.
pub(super) fn piece(at: usize, len: usize, asked: u32) {
    let Some(w) = wanted() else { return };
    let Some((rs, rl)) = LOW_RESERVATIONS.lock().unwrap_or_else(|e| e.into_inner()).iter().copied().filter(|r| r.1 >= MIN_BYTES).max_by_key(|r| r.1) else {
        return;
    };
    if at < rs || at + len > rs + rl {
        return;
    }
    let mut c = card();
    if c.reservation.is_some_and(|r| r != (rs, rl)) {
        return;
    }
    c.reservation = Some((rs, rl));
    RESERVATION[0].store(rs, Relaxed);
    RESERVATION[1].store(rs + rl, Relaxed);
    if c.pieces.iter().any(|p| p.at < at + len && at < p.at + p.len) {
        return;
    }
    let index = c.pieces.iter().filter(|p| p.at < at).count();
    if index != c.pieces.len() {
        tracing::warn!(at = format_args!("{at:#x}"), "card part: a piece replaced below one replaced before: piece numbers follow the order of replacement");
    }
    let place = if w[index.min(63)] { Where::Wanted } else { Where::Host };
    tracing::info!(
        "card part: piece {index} {at:#x}+{len:#x} ({:.1} MiB, offset {:#x} in the reservation {rs:#x}+{rl:#x}), protection asked {asked:#x}: {}",
        len as f64 / (1 << 20) as f64,
        at - rs,
        if place == Where::Wanted { "wanted in card memory" } else { "host pages" }
    );
    c.pieces.push(Piece { at, len, index, touched: false, place });
    c.pieces.sort_by_key(|p| p.at);
}

/// How `[base, base + len)` lies against card memory.
#[derive(PartialEq)]
enum Overlap {
    None,
    Whole,
    Mixed,
}

/// Before a mapping call over `[base, base + len)`: the wanted pieces it touches are placed (with their run),
/// and every piece it touches counts as touched. Says how the range lies against card memory then.
fn prepare(c: &mut Card, base: usize, len: usize) -> Overlap {
    let end = base + len;
    let hit: Vec<usize> = (0..c.pieces.len()).filter(|&i| c.pieces[i].at < end && base < c.pieces[i].at + c.pieces[i].len).collect();
    for &i in &hit {
        if c.pieces[i].place == Where::Wanted && !c.pieces[i].touched {
            place_run(c, i);
        }
    }
    for &i in &hit {
        c.pieces[i].touched = true;
    }
    let card_bytes: usize = c
        .pieces
        .iter()
        .filter(|p| p.place == Where::Card)
        .map(|p| (p.at + p.len).min(end).saturating_sub(p.at.max(base)))
        .sum();
    match card_bytes {
        0 => Overlap::None,
        n if n == len => Overlap::Whole,
        _ => Overlap::Mixed,
    }
}

/// Places the run of wanted, untouched pieces beside piece `i` (and it) in card memory, or makes them host
/// pages if that fails.
fn place_run(c: &mut Card, i: usize) {
    let ok = |c: &Card, j: usize| c.pieces[j].place == Where::Wanted && !c.pieces[j].touched;
    let (mut lo, mut hi) = (i, i);
    while lo > 0 && ok(c, lo - 1) && c.pieces[lo - 1].at + c.pieces[lo - 1].len == c.pieces[lo].at {
        lo -= 1;
    }
    while hi + 1 < c.pieces.len() && ok(c, hi + 1) && c.pieces[hi].at + c.pieces[hi].len == c.pieces[hi + 1].at {
        hi += 1;
    }
    let (at, len) = (c.pieces[lo].at, c.pieces[hi].at + c.pieces[hi].len - c.pieces[lo].at);
    let names: Vec<String> = (lo..=hi).map(|j| c.pieces[j].index.to_string()).collect();
    let names = names.join(",");
    tracing::info!("card part: placing pieces {names} at {at:#x}+{len:#x} ({} MiB): the driver's search for the place takes a while", len >> 20);
    let started = std::time::Instant::now();
    let result = super::super::umem::card_place(at, len);
    let place = match result {
        Ok((alloc_ms, ty)) => {
            victory_gpu::card::placed(at, len);
            count(PLACED_BYTES, len as u64);
            tracing::info!(
                "card part: pieces {names} placed: {at:#x}+{len:#x} ({} MiB) is CPU-mappable VRAM (memory type {ty}), the driver's mapping landed at {at:#x} (the piece's own address), bound for the GPU there; allocate took {alloc_ms} ms, {:.1} s in all",
                len >> 20,
                started.elapsed().as_secs_f64()
            );
            Where::Card
        }
        Err(e) if e.contains("could not be made again") => {
            // The range is neither card memory nor the title's placeholder: mapping calls there fail (rule 32).
            count(FALLBACKS, 1);
            crate::loud::fail("card part: a placement failed and the title's placeholder could not be put back", || format!("pieces {names} at {at:#x}+{len:#x}: {e}"));
            Where::Host
        }
        Err(e) => {
            count(FALLBACKS, 1);
            tracing::warn!("card part: pieces {names} at {at:#x}+{len:#x} not placed, they stay host pages (the path without the switch): {e}");
            Where::Host
        }
    };
    for j in lo..=hi {
        c.pieces[j].place = place;
    }
}

/// `XMemMapPhysicalPages(base, n, pages)` (null `pages`: unmap). `None`: no card memory there (wanted pieces
/// it touches are placed first), the caller maps as usual. `Some`: done here, with the call's result.
pub(super) fn map(base: usize, n: usize, pages: Option<&[usize]>) -> Option<*mut c_void> {
    wanted()?;
    let len = n.checked_mul(PAGE)?;
    if len == 0 || !in_reservation(base, len) {
        return None;
    }
    let mut c = card();
    match prepare(&mut c, base, len) {
        Overlap::None => None,
        Overlap::Whole => Some(map_card(&mut c, base, n, pages)),
        Overlap::Mixed => {
            drop(c);
            Some(mixed(base, n, pages))
        }
    }
}

/// A mapping call partly in card memory: its card part here, the rest through xmem as usual.
fn mixed(base: usize, n: usize, pages: Option<&[usize]>) -> *mut c_void {
    let mut ok = true;
    let mut i = 0;
    while i < n {
        let in_card = victory_gpu::card::overlaps(base + i * PAGE, PAGE);
        let run = (i..n).take_while(|&k| victory_gpu::card::overlaps(base + k * PAGE, PAGE) == in_card).count();
        let part = pages.map(|p| &p[i..i + run]);
        let at = base + i * PAGE;
        ok &= if in_card {
            !map_card(&mut card(), at, run, part).is_null()
        } else {
            !super::XMemMapPhysicalPages(at as *mut c_void, run, part.map_or(std::ptr::null(), <[usize]>::as_ptr)).is_null()
        };
        i += run;
    }
    if ok { base as *mut c_void } else { std::ptr::null_mut() }
}

/// The mapping change in card memory: each address keeps the page it shows (same page: nothing to do), or
/// gives its page's bytes back to the page's storage and takes the new page's bytes.
fn map_card(c: &mut Card, base: usize, n: usize, pages: Option<&[usize]>) -> *mut c_void {
    let slices: Vec<Option<Slice>> = match pages {
        Some(p) => {
            let table = page_table();
            let s: Vec<Option<Slice>> = p.iter().map(|page| table.pages.get(page).cloned()).collect();
            if let Some(i) = s.iter().position(Option::is_none) {
                drop(table);
                super::refused(super::Refused::UnknownPage, || {
                    format!("XMemMapPhysicalPages({base:#x}, {n}, ...) in card memory: page {i} of the list is {:#x}, not the title's; nothing changed", p[i])
                });
                return std::ptr::null_mut();
            }
            s
        }
        None => vec![None; n],
    };
    count(MAPS, 1);
    // Same page at the same address: nothing to do.
    let changes: Vec<(usize, Option<Slice>)> = slices
        .into_iter()
        .enumerate()
        .map(|(i, s)| (base + i * PAGE, s))
        .filter(|(at, new)| !matches!((c.shown.get(at), new), (Some(old), Some(new)) if key(old) == key(new)))
        .collect();
    // Every page leaving gives its bytes back first, so a page that moves within the call is taken from
    // its storage with them.
    for (at, _) in &changes {
        if let Some(old) = c.shown.remove(at) {
            if c.by_page.get(&key(&old)) == Some(at) {
                c.by_page.remove(&key(&old));
            }
            copy_out(*at, &old);
        }
    }
    for (at, new) in changes {
        if let Some(new) = new {
            copy_in(at, &new);
            if let Some(other) = c.by_page.insert(key(&new), at) {
                // One page at two card addresses: their bytes are two copies from here on (loud).
                crate::loud::fail("card part: a physical page mapped at two card addresses (their bytes part)", || format!("{other:#x} and {at:#x}"));
            }
            c.shown.insert(at, new);
        }
    }
    victory_gpu::card::store_fence();
    // What vkback took from there is stale.
    victory_gpu::title_memory_written(base, n * PAGE, false);
    base as *mut c_void
}

/// Whether nothing was ever written to physical page `s` (it reads zeros).
fn fresh(s: &Slice) -> bool {
    match s.section.pool {
        Some(pool) => !super::super::umem::pool_backed(pool + (s.index * PAGE) as u64),
        None => s.section.committed[s.index / 64].load(std::sync::atomic::Ordering::Acquire) >> (s.index % 64) & 1 == 0,
    }
}

/// Card page `at` takes the bytes of physical page `s`.
fn copy_in(at: usize, s: &Slice) {
    let src = if fresh(s) { None } else { s.section.window(s.index, 1) };
    match src {
        Some(p) => {
            // SAFETY: a page of the section's window (committed) and a page of card memory, ours to write.
            unsafe { std::ptr::copy_nonoverlapping(p as *const u8, at as *mut u8, PAGE) };
            count(COPIED_IN, 1);
        }
        None => {
            // SAFETY: a page of card memory.
            unsafe { std::ptr::write_bytes(at as *mut u8, 0, PAGE) };
            count(ZEROED, 1);
        }
    }
}

/// Physical page `s` takes back the bytes card page `at` holds for it (a CPU read of card memory).
fn copy_out(at: usize, s: &Slice) {
    let started = std::time::Instant::now();
    let Some(p) = s.section.window(s.index, 1) else {
        crate::loud::fail("card part: a page left card memory and its storage could not be reached (its bytes are lost)", || format!("{at:#x}"));
        return;
    };
    // SAFETY: a page of card memory (readable, slowly) and a committed page of the section's window.
    unsafe { std::ptr::copy_nonoverlapping(at as *const u8, p as *mut u8, PAGE) };
    count(COPIED_OUT, 1);
    count(COPY_OUT_US, started.elapsed().as_micros() as u64);
}

/// xmem's batched scatter: the entries (address, page number, 0 to unmap) in card memory are done here; the
/// others come back. False in the second value if one of those failed.
pub(super) fn scatter(wanted_pages: &[(usize, usize)]) -> (Vec<(usize, usize)>, bool) {
    if wanted().is_none() || !wanted_pages.iter().any(|w| in_reservation(w.0, PAGE)) {
        return (wanted_pages.to_vec(), true);
    }
    let mut rest = Vec::with_capacity(wanted_pages.len());
    let mut ok = true;
    let mut c = card();
    for &(to, page) in wanted_pages {
        if prepare(&mut c, to, PAGE) == Overlap::Whole {
            let pages = [page];
            ok &= !map_card(&mut c, to, 1, (page != 0).then_some(&pages[..])).is_null();
        } else {
            rest.push((to, page));
        }
    }
    (rest, ok)
}

/// Page-mapping copies (to, from, bytes): those from or to card memory are refused (counted, loud); the
/// others come back.
pub(super) fn aliases(ranges: &[(u64, u64, u64)]) -> Vec<(u64, u64, u64)> {
    if !any() {
        return ranges.to_vec();
    }
    ranges
        .iter()
        .copied()
        .filter(|&(to, from, len)| {
            let hit = victory_gpu::card::overlaps(to as usize, len as usize) || (from != 0 && victory_gpu::card::overlaps(from as usize, len as usize));
            if hit {
                count(ALIASES_REFUSED, 1);
                crate::loud::fail("card part: a page-mapping copy from or to card memory (refused)", || format!("to {to:#x} from {from:#x}, {len:#x} bytes"));
            }
            !hit
        })
        .collect()
}

/// The title's `VirtualFree(address, size, kind)`: over card memory it is absorbed (the range is the driver's
/// mapping of card memory, which stays): `Some(TRUE)`.
pub(super) fn virtual_free(address: usize, size: usize, kind: u32) -> Option<i32> {
    if !any() || !victory_gpu::card::overlaps(address, size.max(1)) {
        return None;
    }
    let n = COUNTS[FREES_ABSORBED].fetch_add(1, Relaxed);
    if n < 8 {
        tracing::info!("card part: VirtualFree({address:#x}, {size:#x}, {kind:#x}) over card memory absorbed");
    }
    Some(1)
}

/// DirectStorage writes `data` to physical pages from `offset` on: the pages shown in card memory get their
/// bytes there, the others through xmem as usual. `None`: no page of it is in card memory.
pub(super) fn write_physical(pages: &[usize], offset: usize, data: &[u8]) -> Option<bool> {
    if !any() || data.is_empty() {
        return None;
    }
    let first = offset / PAGE;
    let numbers = pages.get(first..(offset + data.len()).div_ceil(PAGE))?;
    let slices: Vec<Option<Slice>> = {
        let table = page_table();
        numbers.iter().map(|p| table.pages.get(p).cloned()).collect()
    };
    let c = card();
    let at: Vec<Option<usize>> = slices.iter().map(|s| s.as_ref().and_then(|s| c.by_page.get(&key(s)).copied())).collect();
    if at.iter().all(Option::is_none) {
        return None;
    }
    drop(c);
    let (mut within, mut done, mut ok) = (offset % PAGE, 0, true);
    for (k, a) in at.iter().enumerate() {
        let n = (PAGE - within).min(data.len() - done);
        match a {
            Some(a) => {
                // SAFETY: a page of card memory showing this physical page; the title's other uses race as
                // on the console.
                unsafe { std::ptr::copy_nonoverlapping(data[done..].as_ptr(), (a + within) as *mut u8, n) };
                count(DS_WRITES, 1);
                count(DS_BYTES, n as u64);
                victory_gpu::card::store_fence();
                victory_gpu::title_memory_written(a + within, n, false);
            }
            None => ok &= super::write_physical(&numbers[k..=k], within, &data[done..done + n]),
        }
        (within, done) = (0, done + n);
    }
    Some(ok)
}

/// Whether a page of bytes `[offset, offset + len)` of `pages` is shown in card memory (xmem's page windows
/// are not made for those: [`write_physical`] writes them).
pub(super) fn shown_any(pages: &[usize], offset: usize, len: usize) -> bool {
    if !any() {
        return false;
    }
    let Some(numbers) = pages.get(offset / PAGE..(offset + len).div_ceil(PAGE)) else { return false };
    // The page table before the card's lock and not with it (`map_card` takes them the other way).
    let keys: Vec<(usize, usize)> = {
        let table = page_table();
        numbers.iter().filter_map(|p| table.pages.get(p).map(key)).collect()
    };
    let c = card();
    keys.iter().any(|k| c.by_page.contains_key(k))
}

/// The summary line (every 5 s, victory-hle umem.rs), once the switch is on.
pub(crate) fn line() -> Option<String> {
    wanted()?;
    let n: [u64; 11] = std::array::from_fn(|i| COUNTS[i].load(Relaxed));
    let pieces: Vec<String> = card().pieces.iter().map(|p| format!("{} {:?}", p.index, p.place)).collect();
    Some(format!(
        "card part: pieces [{}], {} MiB in card memory, placements failed {}; mapping calls there {} (pages zeroed {}, copied in {}, copied out {} in {:.1} ms: CPU reads of card memory); DirectStorage page writes there {} ({} B); page-mapping copies refused {}; VirtualFree absorbed {}; {}",
        pieces.join(", "),
        n[PLACED_BYTES] >> 20,
        n[FALLBACKS],
        n[MAPS],
        n[ZEROED],
        n[COPIED_IN],
        n[COPIED_OUT],
        n[COPY_OUT_US] as f64 / 1e3,
        n[DS_WRITES],
        n[DS_BYTES],
        n[ALIASES_REFUSED],
        n[FREES_ABSORBED],
        victory_gpu::card::line()
    ))
}
