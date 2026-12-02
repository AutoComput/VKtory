//! Heap sync: the records the title copies into its shader-visible heaps as bytes (no
//! descriptor method sees those copies), found through the heaps' write watch and sent to the
//! heap's sink (the host heap on the D3D12 path, `sent::SentSlots` standalone) before a
//! submission goes to the queue. Split from descriptor.rs; the module is Windows only.

use super::*;

/// Whether [`sync_heaps`] is done (`VICTORY_HEAP_SYNC=0`: not).
fn sync_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HEAP_SYNC").is_none_or(|v| v != "0"))
}

/// Where [`sync_heaps`] sends what it finds of a heap: vkback, through the heap's
/// [`sent::SentSlots`].
#[derive(Clone, Copy)]
struct Sink<'a>(&'a sent::SentSlots);

impl<'a> Sink<'a> {
    fn of(heap: &'a Heap) -> Option<Self> {
        heap.sent.as_ref().map(Sink)
    }

    fn count(self) -> u32 {
        self.0.count()
    }

    fn copied_begin(self, step: usize) -> super::copied::Copied<'a> {
        self.0.copied_begin(step)
    }

    fn first_look(self) -> bool {
        self.0.first_look()
    }

    /// Batch-sends changed slots at `indices` (`start + index * step`) to vkback.
    fn send_batch(self, indices: &[u32], start: u64, step: u64, out: &mut Vec<crate::record::Loose>) {
        self.0.send_batch(indices, start, step, out);
    }
}

/// Mirrors records copied directly into placed shader-visible heaps. Calls
/// to `Create*View` are already mirrored by [`mirror`]; raw CPU copies leave
/// only write-watch pages to reveal which slots changed.
///
/// Upstream VIctory 86a5ed6 does the same and counts 1,300 to 14,400 such
/// slots a frame in the world of the title this fork works on, against a
/// few hundred views made by calls; without it those slots stayed
/// null in vkback, or went on showing what they showed before.
/// `VICTORY_HEAP_SYNC=0`: not done, as before. [`SYNCED`] counts.
pub(crate) fn sync_heaps() {
    use std::sync::atomic::Ordering::Relaxed;
    if !sync_on() {
        return;
    }
    let started = std::time::Instant::now();
    let (mut pages, mut looked, mut mirrored) = (0u64, 0u64, 0u64);
    let (mut views, mut bytes) = (0u64, 0u64);
    let mut spent = [0u64; 3];
    let since = |at: std::time::Instant| at.elapsed().as_nanos() as u64;
    let mut job_ns = [0u64; 3];
    let mut short = 0u64;
    let frame = crate::frame::current();
    let heaps = SHADER_HEAPS.read().unwrap_or_else(|e| e.into_inner());
    for &(start, end, at) in heaps.iter() {
        // SAFETY: registered heaps are live (removed when dropped).
        let heap = unsafe { &*(at as *const Heap) };
        let (Some(sink), Some(written), Some(step)) = (Sink::of(heap), &heap.written, increment(heap.desc.kind)) else {
            continue;
        };
        let step = u64::from(step);
        // Capped host heaps have no counterparts for the title slots reserved
        // for per-draw tables; raw writes there must not be mirrored.
        let mirrored_count = heap.desc.count.min(sink.count());
        let pages_a_job = sync_jobs();
        // Ranges of the heap to look at, and whether a range is one the
        // fallback of renderer port #2 looks at whole.
        let mut parts: Vec<(usize, usize, bool)> = Vec::new();
        let port = crate::port_descriptors::adopted(start);
        if port {
            // Renderer port #2: the slots the title's patched stores and our
            // calls marked, in place of the changed pages; and a few of the
            // pages the watch says were written, looked at whole.
            let phase = crate::timeline::span("the heaps' records: the marks taken (renderer port 2)");
            for (first, n) in crate::port_descriptors::take(start).unwrap_or_default() {
                let from = start as usize + first as usize * step as usize;
                parts.push((from, from + n as usize * step as usize, false));
            }
            phase.end();
            if crate::port_descriptors::ask_due(frame) {
                let began = std::time::Instant::now();
                let phase = crate::timeline::span("the heaps' records: asking (renderer port 2's fallback)");
                let taken = written.take(start as usize, end as usize);
                phase.end();
                spent[0] += since(began);
                crate::port_descriptors::asked(&taken);
            }
            for page in crate::port_descriptors::to_check(frame) {
                parts.push((page.max(start as usize), (page + crate::watch::PAGE).min(end as usize), true));
            }
        } else {
            let began = std::time::Instant::now();
            let phase = crate::timeline::span("the heaps' records: asking");
            let taken = written.take(start as usize, end as usize);
            phase.end();
            spent[0] += since(began);
            for (range_from, range_end) in taken {
                let mut page = range_from & !(crate::watch::PAGE - 1);
                while page < range_end {
                    parts.push((page.max(range_from), (page + crate::watch::PAGE).min(range_end), false));
                    page += crate::watch::PAGE;
                }
            }
        }
        // Standalone, a heap's first round: all of it (`SentSlots::first_look`), in place of what
        // was taken above (the parts must not overlap).
        if sink.first_look() {
            parts.clear();
            let mut page = start as usize;
            while page < end as usize {
                let next = (page & !(crate::watch::PAGE - 1)) + crate::watch::PAGE;
                parts.push((page, next.min(end as usize), false));
                page = next;
            }
        }
        // The marks' runs are short: more of them a job.
        let pages_a_job = if port { pages_a_job.max(parts.len() / 48) } else { pages_a_job };
        // A few pages a thread at a time: read, compared with what was last
        // seen there and sorted out, beside one another (14 ms a frame of one
        // thread at 160 pages, run faults-6).
        let began = std::time::Instant::now();
        let copied = sink.copied_begin(step as usize);
        let samplers = heap.samplers();
        // A changed page's records are read where they are, each once, and compared
        // with the ones last seen as they are read, 32 bytes at a time (records of
        // another size, or without `safecopy`: into a copy of the page first, then
        // compared).
        //
        // The copy and the compare were each a pass over all of the page: 7.4 and
        // 5.3 ms a frame of the six threads for 35 MB (run heapsync-ab1, in the
        // street). A page the title unmaps meanwhile fails where the copy failed;
        // the records before the place are taken as they were read. Run
        // heapsync-ab2 (A/B in the street) closed the switch `VICTORY_SYNC_IN_PLACE`
        // (8822ed4f): the pass 12.7 ms a frame against 15.7-16.2, the copy and
        // compare 7.4 ms of its threads against 13.3, the submitting thread's wait
        // for it 2.0 ms against 2.2-2.6; the picture the same.
        let in_place = step == 32 && crate::safecopy::on();
        let found: Vec<std::sync::Mutex<SyncPart>> = parts.chunks(pages_a_job).map(|_| Default::default()).collect();
        let phase = crate::timeline::span("the heaps' records: pages read and compared");
        crate::spread::each_view(true, found.len(), &|n| {
            let mut out = SyncPart::default();
            let mut page_bytes: Vec<u8> = Vec::new();
            let mut changed: Vec<u32> = Vec::new();
            let mut bits: Vec<u64> = Vec::new();
            for &(from, to, check) in parts.chunks(pages_a_job).nth(n).unwrap_or_default() {
                let checking = check.then(std::time::Instant::now);
                crate::census::own(crate::census::HEAP_SYNC, from, to.saturating_sub(from));
                let slots = changed_slots(from, to, start as usize, step, mirrored_count);
                // A record that straddles the range's ends is left
                // to the range that holds its first byte.
                let first = ((from - start as usize) as u64).div_ceil(step).max(slots.start);
                let lead = (start + first * step) as usize;
                let records: &[u8] = if in_place {
                    // Read where they are, each record once, and compared
                    // as it is read (`host::Copied::changes_in_place`).
                    let at = std::time::Instant::now();
                    let count = (to.saturating_sub(lead) as u64 / step).min(slots.end.saturating_sub(first));
                    changed.clear();
                    // SAFETY: as below; title memory is read by a copy that
                    // fails where a page is not there.
                    let whole = unsafe { copied.changes_in_place(first as u32, lead as *const u8, count as usize, &mut bits, &mut changed) };
                    out.ns[1] += since(at);
                    // (A run of marked slots is no page; nor does it ask the guards.)
                    if !port || check {
                        out.pages += 1;
                        out.views += u64::from(crate::watch::guarded(from, to));
                    }
                    out.bytes += (to - from) as u64;
                    out.looked += count;
                    out.short += u64::from(!whole);
                    // What was read of the changed records is in the records
                    // last seen now.
                    // SAFETY: this part's records alone, which nothing else
                    // writes meanwhile.
                    unsafe { copied.seen(first as u32, count as usize) }
                } else {
                    // The page's records are read through the kernel, into a
                    // copy: a page the title unmaps meanwhile fails the read
                    // where 2,048 reads in place would fault.
                    let at = std::time::Instant::now();
                    page_bytes.resize(to - from, 0);
                    if !crate::safecopy::read_into(from as *const u8, &mut page_bytes) {
                        continue;
                    }
                    out.ns[0] += since(at);
                    out.pages += 1;
                    out.views += u64::from(crate::watch::guarded(from, to));
                    out.bytes += (to - from) as u64;
                    let Some(records) = page_bytes.get(lead.wrapping_sub(from)..) else {
                        continue;
                    };
                    let count = (records.len() as u64 / step).min(slots.end.saturating_sub(first));
                    out.looked += count;
                    // Only the records that are not the ones last seen
                    // there (`host::Copied::changes`).
                    changed.clear();
                    let at = std::time::Instant::now();
                    // SAFETY: the parts are ranges of the heap apart from one
                    // another, and only records that lie whole in one are its.
                    unsafe { copied.changes(first as u32, &records[..(count * step) as usize], &mut changed) };
                    out.ns[1] += since(at);
                    records
                };
                let at = std::time::Instant::now();
                if check {
                    for &index in &changed {
                        let off = (u64::from(index) - first) as usize * step as usize;
                        let word = records
                            .get(off..off + 4)
                            .and_then(|b| b.try_into().ok())
                            .map_or(0, u32::from_le_bytes);
                        // Renderer port #2's fallback: what no mark told of.
                        crate::port_descriptors::missed(index, start + u64::from(index) * step, !samplers && word == VIEW_TAG, false);
                    }
                }
                if !changed.is_empty() {
                    out.mirrored += changed.len() as u64;
                    sink.send_batch(&changed, start, step, &mut out.loose);
                }
                out.ns[2] += since(at);
                if let Some(began) = checking {
                    crate::port_descriptors::CHECKED[4].fetch_add(since(began), Relaxed);
                }
            }
            *found[n].lock().unwrap_or_else(|e| e.into_inner()) = out;
        });
        phase.end();
        drop(copied);
        let mut loose_batches: Vec<Vec<crate::record::Loose>> = Vec::with_capacity(found.len());
        for part in found {
            let part = part.into_inner().unwrap_or_else(|e| e.into_inner());
            pages += part.pages;
            views += part.views;
            bytes += part.bytes;
            looked += part.looked;
            short += part.short;
            mirrored += part.mirrored;
            if !part.loose.is_empty() {
                loose_batches.push(part.loose);
            }
            for (ns, n) in job_ns.iter_mut().zip(part.ns) {
                *ns += n;
            }
        }
        spent[1] += since(began);
        let began = std::time::Instant::now();
        let phase = crate::timeline::span("the heaps' records: made");
        crate::record::extend_loose(&loose_batches);
        phase.end();
        spent[2] += since(began);
    }
    drop(heaps);
    let micros = started.elapsed().as_micros() as u64;
    crate::FRAME_SYNC_US.fetch_add(micros, Relaxed);
    for (count, n) in SYNCED.iter().zip([pages, looked, mirrored, micros]) {
        count.fetch_add(n, Relaxed);
    }
    let [taking, reading, making] = spent;
    for (count, n) in SYNC_SPLIT.iter().zip([views, bytes, taking, reading, making]) {
        count.fetch_add(n, Relaxed);
    }
    for (count, n) in SYNC_JOBS_NS.iter().zip(job_ns) {
        count.fetch_add(n, Relaxed);
    }
    SYNC_SHORT.fetch_add(short, Relaxed);
}

/// Pages [`sync_heaps`] read in place of which a part could not be read,
/// since the last frame line.
static SYNC_SHORT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Of [`sync_heaps`]'s page jobs since the last frame line, on all threads:
/// nanoseconds reading pages, comparing them with what was last seen, and
/// sorting out the records that changed.
static SYNC_JOBS_NS: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// Pages [`sync_heaps`] gives a thread at a time
/// (`VICTORY_SYNC_FINE=1`: [`SYNC_PAGES_FINE`];
/// otherwise [`SYNC_PAGES`], as before).
///
/// A round for a submission finds a dozen pages or so: by eight a job that
/// was two jobs, on two of the six threads, while the submission waited
/// for the round (2 to 3.4 ms at a time, run city4).
fn sync_jobs() -> usize {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let fine = *ON.get_or_init(|| std::env::var_os("VICTORY_SYNC_FINE").is_some_and(|v| v != "0"));
    if fine { SYNC_PAGES_FINE } else { SYNC_PAGES }
}

const SYNC_PAGES_FINE: usize = 2;

/// What a thread found on its pages of a heap, for [`sync_heaps`].
#[derive(Default)]
struct SyncPart {
    pages: u64,
    views: u64,
    bytes: u64,
    looked: u64,
    mirrored: u64,
    loose: Vec<crate::record::Loose>,
    /// Nanoseconds reading, comparing, batch-sending ([`SYNC_JOBS_NS`]).
    ns: [u64; 3],
    /// Pages read in place not all there ([`SYNC_SHORT`]).
    short: u64,
}

/// Pages [`sync_heaps`] gives a thread at a time.
const SYNC_PAGES: usize = 8;

/// Since the last frame line, of [`sync_heaps`]: changed pages of placed
/// shader-visible heaps looked at, slots on them, slots whose record was
/// not the one last seen and was mirrored, the microseconds it took.
pub(crate) static SYNCED: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// The same, of [`SYNCED`]'s pages: those in view memory that was guarded;
/// bytes read; nanoseconds asking what was written, reading it and comparing
/// it with what was last seen, making views.
static SYNC_SPLIT: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// With the frame line: what [`sync_heaps`] did per frame over `frames`.
/// Nothing while no heap page changed.
pub(crate) fn sync_line(frames: f64) {
    #[cfg(windows)]
    sent::line(frames);
    crate::port_descriptors::line(frames);
    let [pages, looked, mirrored, micros] = [0, 1, 2, 3].map(|i| SYNCED[i].swap(0, std::sync::atomic::Ordering::Relaxed));
    let split = [0, 1, 2, 3, 4].map(|i| SYNC_SPLIT[i].swap(0, std::sync::atomic::Ordering::Relaxed) as f64);
    let jobs = [0, 1, 2].map(|i| SYNC_JOBS_NS[i].swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / 1e6 / frames);
    let short = SYNC_SHORT.swap(0, std::sync::atomic::Ordering::Relaxed);
    if pages == 0 {
        return;
    }
    tracing::info!(
        "the heaps' records' jobs per frame (VICTORY_SYNC_FINE={}): on all threads {:.2} ms reading pages, \
         {:.2} comparing (in place: reading too), {:.2} sorting out; {} pages read in place not all there",
        u8::from(sync_jobs() == SYNC_PAGES_FINE),
        jobs[0],
        jobs[1],
        jobs[2],
        short
    );
    tracing::info!(
        "descriptor records the title copied into its heap as bytes (VICTORY_HEAP_SYNC=0: not looked for): per frame \
         {:.1} changed heap pages, {:.0} slots looked at, {:.1} whose record was new and was mirrored, \
         {:.2} ms; {:.1} of the pages guarded views, {:.1} MB read; {:.2} ms asking, {:.2} reading and comparing, {:.2} making",
        pages as f64 / frames,
        looked as f64 / frames,
        mirrored as f64 / frames,
        micros as f64 / 1000.0 / frames,
        split[0] / frames,
        split[1] / (1 << 20) as f64 / frames,
        split[2] / 1e6 / frames,
        split[3] / 1e6 / frames,
        split[4] / 1e6 / frames
    );
}

/// Title descriptor slots in a changed byte range that have host counterparts.
/// `range_end` is exclusive.
pub(super) fn changed_slots(
    range_from: usize,
    range_end: usize,
    heap_start: usize,
    step: u64,
    mirrored_count: u32,
) -> std::ops::Range<u64> {
    let from = (range_from - heap_start) as u64;
    let to = (range_end - heap_start) as u64;
    let first = from / step;
    let last = to.div_ceil(step).min(u64::from(mirrored_count));
    first.min(last)..last
}
