//! vkback live (diagnostics builds under Wine): the title's GPU calls go, live, to vkback, the
//! Vulkan renderer running in the unix library that holds umem (`VICTORY_UMEM_SO`, built from
//! `greenfield/wine/vkback-unix`). vkback runs the title's GPU work alone and answers its fences.
//!
//! The recorder (`crate::record`) makes the events, in the capture's own format, from process
//! start; instead of a file they go into a buffer handed to the unix side in batches: at each
//! queue call (Execute, Signal, Wait, Present, a CPU fence signal) and at 8 MiB. The unix side copies a batch and
//! returns; its renderer thread replays it on the umem device and shows the title's present source
//! in the title's own window ([`send_window`]).
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// The unix library's call codes and argument block: one definition for both sides.
#[allow(dead_code)]
pub(crate) mod codes {
    include!("../../../greenfield/wine/codes.rs");
}
use codes::{Call, DONE_RENDERER_STOPPED, DONE_STAMP_GPU, DONE_STAMP_SYSTEM, OP_LIVE_DONE, OP_LIVE_EVENTS, OP_LIVE_GUARDS, OP_LIVE_STATS, OP_LIVE_WINDOW};
/// Event kind (`vicrec::event::WRITTEN`): title memory written, (address, length) u64 pairs.
const WRITTEN: u8 = 9;
/// Buffered events go to the unix side at each queue call and whenever this much has gathered.
/// 256 KiB, not the 8 MiB it was: a frame's first submissions come after 3-7 MB of list
/// recording, and with one batch at the Execute the renderer's list stage (vkback
/// live/liststage.rs) began its 4-6 ms on them only then, with the renderer and the GPU idle
/// and the title waiting for that submission's result (cpu-perf-1, 2026-11-28: "list stage,
/// recv -> renderer start" ~4 ms a present). In pieces, the stage works while the title records.
const FLUSH_AT: usize = 256 << 10;
/// Timestamps written at completion so far.
static STAMPS: AtomicU64 = AtomicU64::new(0);

struct Client {
    dispatch: unsafe extern "system" fn(u64, u32, *mut c_void) -> i32,
    funcs: u64,
}

#[link(name = "ntdll", kind = "raw-dylib")]
unsafe extern "system" {
    fn NtQueryVirtualMemory(process: *mut c_void, at: *const c_void, class: u32, out: *mut c_void, len: usize, returned: *mut usize) -> i32;
}

#[repr(C)]
struct UnicodeString {
    length: u16,
    max: u16,
    buffer: *const u16,
}

/// `VICTORY_VKBACK_FENCE_LOG=1` (standalone): every queue signal, CPU signal and fence the GPU
/// reached is logged, to find a fence the title waits for that never moves. Owner: vkback
/// (greenfield/main). Reason: the stalls of live4-a/-c (fixed by b4c1b1a3). Removal: once the
/// failed-submit stall (Fable #3) is fixed and no run stalls on a fence for two weeks.
pub(crate) fn fence_log() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_VKBACK_FENCE_LOG").is_some())
}

/// Standalone: a thread that takes the fences the GPU has reached from the unix side and sets
/// them (and the events waiting for them). Started with the first batch.
fn start_watcher() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new().name("vkback-fences".into()).spawn(|| {
            let Some(c) = client() else { return };
            let mut pairs = vec![0u64; 2 * 256];
            loop {
                let mut call = Call::default();
                call.a[0] = pairs.as_mut_ptr() as u64;
                call.a[1] = 256;
                call.a[2] = 50;
                // SAFETY: the dispatcher of ntdll with the library's table; `call` and `pairs` outlive it.
                let st = unsafe { crate::unixgate::dispatch(c.dispatch, c.funcs, OP_LIVE_DONE, (&raw mut call).cast()) };
                if st == crate::unixgate::ENDING {
                    return;
                }
                if st == 0 && call.ret == DONE_RENDERER_STOPPED {
                    // This thread has returned from dispatch. Close the gate and let any
                    // other unix calls return before Wine ends their PE threads.
                    tracing::error!("vkback live: renderer stopped; ending the title (see vk.log for the renderer error)");
                    crate::unixgate::close();
                    std::process::exit(6);
                }
                if st != 0 || call.ret < 0 {
                    tracing::warn!(status = st, ret = call.ret, "vkback live: no fences from the unix side; the watcher stops");
                    return;
                }
                for i in 0..call.ret as usize {
                    let (fence, value) = (pairs[2 * i], pairs[2 * i + 1]);
                    // A timestamp the GPU has passed: written now, with the D3D12 path's clocks,
                    // as that path writes it when the list has run (before the fences behind it).
                    if fence == DONE_STAMP_GPU || fence == DONE_STAMP_SYSTEM {
                        let what = if fence == DONE_STAMP_GPU { crate::queue::Written::GpuTimestamp } else { crate::queue::Written::SystemTimestamp };
                        if value != 0 {
                            what.write(value as *mut u8, 8);
                            STAMPS.fetch_add(1, Relaxed);
                        }
                        continue;
                    }
                    if fence_log() {
                        let now = crate::fence::completed(fence as crate::object::This);
                        tracing::info!(fence = format_args!("{fence:#x}"), value, now, "fence log: the GPU reached");
                    }
                    // Upload blocks of reset lists that waited for this signal are free again.
                    crate::upload::reached(fence as usize, value);
                    crate::fence::reach(fence as crate::object::This, value);
                }
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(%e, "vkback live: no fence watcher");
        }
    });
}

/// Standalone: the unix side's counters (draws, renderer µs, GPU-busy µs, dispatches), totals.
pub(crate) fn counters() -> Option<[u64; 4]> {
    let c = client()?;
    let mut call = Call::default();
    // SAFETY: as in `send`.
    let st = unsafe { crate::unixgate::dispatch(c.dispatch, c.funcs, OP_LIVE_STATS, (&raw mut call).cast()) };
    (st == 0).then(|| [call.o[3], call.o[4], call.o[5] & ((1 << 40) - 1), call.o[5] >> 40])
}

/// The title's top-level window (victory-hle lifecycle, at its creation); 0 = none yet.
static TITLE_WINDOW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) fn title_window_made(hwnd: usize) {
    TITLE_WINDOW.store(hwnd, Relaxed);
}

/// Standalone: hands the title window's X window to the unix side, which presents into it, when
/// it is new or changed. winex11 keeps it in the window property `__wine_x11_whole_window`
/// (winex11 window.c `whole_window_prop`) and makes it again on some style changes, so it is read
/// again once a second (a wineserver call). Only winex11 sets it: under winewayland nothing can be
/// shown, which is logged once.
fn send_window() {
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, GetPropW};
    static SENT: AtomicU64 = AtomicU64::new(0);
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let hwnd = TITLE_WINDOW.load(Relaxed);
    if hwnd == 0 {
        if !WARNED.swap(true, Relaxed) {
            tracing::warn!("vkback live: the title presents before it made a window; nothing is shown until it has one");
        }
        return;
    }
    let name: Vec<u16> = "__wine_x11_whole_window\0".encode_utf16().collect();
    // On Windows itself the library presents into the window by its handle (no X window: 0).
    let wine = crate::unixgate::on_wine();
    // SAFETY: a property read of the title's window; the name is NUL-terminated.
    let xid = if wine { (unsafe { GetPropW(hwnd as HWND, name.as_ptr()) }) as u64 } else { 0 };
    if wine && xid == 0 {
        if !WARNED.swap(true, Relaxed) {
            tracing::warn!(
                hwnd = format_args!("{hwnd:#x}"),
                "vkback live: the title's window has no X11 window (__wine_x11_whole_window unset; the winewayland driver?): vkback presents through winex11 only, so nothing is shown"
            );
        }
        return;
    }
    let key = if wine { xid } else { hwnd as u64 };
    if SENT.swap(key, Relaxed) == key {
        return;
    }
    let Some(c) = client() else { return };
    let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: as above; `rect` is ours.
    unsafe { GetClientRect(hwnd as HWND, &mut rect) };
    let mut call = Call { a: [xid, hwnd as u64, (rect.right - rect.left) as u64, (rect.bottom - rect.top) as u64, 0, 0], ..Default::default() };
    // SAFETY: as in `send`.
    let st = unsafe { crate::unixgate::dispatch(c.dispatch, c.funcs, OP_LIVE_WINDOW, (&raw mut call).cast()) };
    tracing::info!(hwnd = format_args!("{hwnd:#x}"), xid = format_args!("{xid:#x}"), status = st, "vkback live: the title's window handed to the unix side");
}

/// The frame flight recorder's note of title present `frame` (vkback frec.rs, `OP_LIVE_FRAME`), on the
/// title's thread at its Present: one unix call that only stores five words (~1 us). Only once the live
/// path has loaded the library, as [`hotkey`].
pub(crate) fn frame_note(frame: u64) {
    // The title thread's CPU time is not taken here: GetThreadTimes under Wine moves in 10 ms ticks
    // (boat30-r1: 0 or multiples of 10 ms); greenfield/tools/frec/schedsamp.py samples every thread's
    // schedstat from outside instead (boat30-2, 2026-11-29).
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let Some(Some(c)) = CLIENT.get() else { return };
    let now = std::time::Instant::now();
    let wall = LAST.lock().unwrap_or_else(|e| e.into_inner()).replace(now).map_or(0, |t| now.duration_since(t).as_micros() as u64);
    let io = [0, 1].map(|i| crate::FRAME_IO[i].swap(0, Relaxed));
    // Shader translations that missed the PE side's cache since the last note: fresh shader work, which
    // exempts the frame from the 30 fps goal (user rule, 2026-11-29) and, with a warmed cache, is a
    // precompilation gap.
    static MISSES: AtomicU64 = AtomicU64::new(0);
    let misses = crate::shader_cache::counts().1;
    let fresh = misses.saturating_sub(MISSES.swap(misses, Relaxed));
    let mut call = Call { a: [frame, wall, crate::FRAME_SYNC_US.swap(0, Relaxed), io[0], io[1] >> 10, fresh], ..Default::default() };
    // SAFETY: as in `send`.
    unsafe { crate::unixgate::dispatch(c.dispatch, c.funcs, codes::OP_LIVE_FRAME, (&raw mut call).cast()) };
}

/// Standalone: at each present, once a second, the frame line in the host's format.
pub(crate) fn frame_presented() {
    struct Line {
        since: std::time::Instant,
        frames: u64,
        last: [u64; 4],
    }
    static LINE: Mutex<Option<Line>> = Mutex::new(None);
    let mut l = LINE.lock().unwrap_or_else(|e| e.into_inner());
    let line = l.get_or_insert_with(|| {
        send_window();
        Line { since: std::time::Instant::now(), frames: 0, last: counters().unwrap_or_default() }
    });
    line.frames += 1;
    let elapsed = line.since.elapsed();
    if elapsed < std::time::Duration::from_secs(1) {
        return;
    }
    send_window();
    let now = counters().unwrap_or_default();
    let frames = line.frames as f64;
    let d = |i: usize| now[i].saturating_sub(line.last[i]) as f64 / frames;
    let fps = frames / elapsed.as_secs_f64();
    let ms = elapsed.as_secs_f64() * 1000.0 / frames;
    tracing::info!(
        target: "victory_gpu::host",
        "{fps:.1} fps, {ms:.1} ms/frame ({:.1} preparing: vkback recording and submitting; {:.1} on the GPU), {:.0} draws/frame, {:.0} dispatches/frame (vkback standalone)",
        d(1) / 1000.0,
        d(2) / 1000.0,
        d(0),
        d(3)
    );
    // What the heaps' sync sent (`descriptor::sent`), and its pages and slots: the host frame
    // line that says it does not run standalone.
    crate::descriptor::sync_line(frames);
    let mut call = Call::default();
    if let Some(c) = client() {
        // SAFETY: as in `send`; a1 = 0 asks for the counters.
        unsafe { crate::unixgate::dispatch(c.dispatch, c.funcs, OP_LIVE_DONE, (&raw mut call).cast()) };
    }
    if let Some(l) = crate::watch::reports_line() {
        tracing::info!("{l}");
    }
    let lw: Vec<u64> = LIVE_WAITS.iter().map(|a| a.swap(0, Relaxed)).collect();
    tracing::info!(
        "vkback standalone event stream since the last line: buffer waits {} ({:.1} ms), sending waits {} ({:.1} ms), cover prunings {} ({:.1} ms), write faults opened {}, blocks guarded again {}",
        lw[0], lw[1] as f64 / 1e6, lw[2], lw[3] as f64 / 1e6, lw[4], lw[5] as f64 / 1e6, lw[6], lw[7]
    );
    let po: Vec<u64> = PAGE_OPS.iter().map(|a| a.swap(0, Relaxed)).collect();
    tracing::info!(
        "vkback standalone page remaps since the last line: page ops {} (skipped, page already there: {}), CopyPageMappings calls {} pages {} (one page at many addresses: {})",
        po[0], po[1], po[2], po[3], po[4]
    );
    let w = |i: usize| crate::fence::WAITS[i].load(Relaxed);
    tracing::info!(
        "vkback standalone fences: queue signals {} reached {} (pending {}), submits pending {}, done serial {}; blocking waits {} ({} ms total), event waits {}; timestamps written at completion {}; repeated slot reads left out {}",
        call.o[0], call.o[1], call.o[4], call.o[2], call.o[3], w(0), w(1) / 1000, w(2), STAMPS.load(Relaxed), crate::record::DEDUPED_READS.load(Relaxed)
    );
    *line = Line { since: std::time::Instant::now(), frames: 0, last: now };
}

static CLIENT: OnceLock<Option<Client>> = OnceLock::new();

fn client() -> Option<&'static Client> {
    CLIENT.get_or_init(load).as_ref()
}

fn load() -> Option<Client> {
    match crate::unixgate::load("/tmp/libvkback_unix.so") {
        Ok((dispatch, funcs)) => Some(Client { dispatch, funcs }),
        Err(e) => {
            tracing::warn!(error = %e, "vkback live: the renderer library did not load");
            None
        }
    }
}

static BUF: Mutex<Vec<u8>> = Mutex::new(Vec::new());
/// Batches taken from [`BUF`] (in sequence order: taken under its lock), not with the unix side
/// yet, and emptied buffers kept for their room.
static TAKEN: Mutex<(std::collections::VecDeque<(Vec<u8>, bool)>, Vec<Vec<u8>>)> =
    Mutex::new((std::collections::VecDeque::new(), Vec::new()));
/// Held while taken batches go to the unix side, one after another in order.
static SENDING: Mutex<()> = Mutex::new(());
static SENT: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);
/// Since the last stats line, all threads: waits for [`BUF`] (count, ns), for [`SENDING`] (count, ns),
/// prunings of the live guards' cover map (count, ns; `watch::live`), write faults that opened a
/// guarded block (`watch` handler), blocks guarded again after a write (`live_take_written`).
/// Logged with the fences line.
pub(crate) static LIVE_WAITS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
/// Since the last stats line: the title's page remaps (`crate::count_page_ops`).
pub(crate) static PAGE_OPS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// `m.lock()`, the wait (if it had to wait) counted in [`LIVE_WAITS`] at `at`, `at + 1`.
fn lock_counted<T>(m: &'static Mutex<T>, at: usize) -> std::sync::MutexGuard<'static, T> {
    if let Ok(g) = m.try_lock() {
        return g;
    }
    let began = std::time::Instant::now();
    let g = m.lock().unwrap_or_else(|e| e.into_inner());
    LIVE_WAITS[at].fetch_add(1, Relaxed);
    LIVE_WAITS[at + 1].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    g
}

/// Appends events (numbered from `sequence`, under the buffer's lock so the order is the
/// sequence's); queue calls flush.
pub(crate) fn write(events: &[(u8, &[u8])], sequence: &AtomicU64) {
    write_then(events, sequence, None);
}

/// [`write`], with `then` called with the last event's sequence number under the buffer's lock,
/// before the batch can reach the unix side (the remap registration, `crate::maporder`).
pub(crate) fn write_then(events: &[(u8, &[u8])], sequence: &AtomicU64, then: Option<&mut dyn FnMut(u64)>) {
    let mut b = lock_counted(&BUF, 0);
    let mut queue_call = false;
    let mut last = 0;
    for &(kind, payload) in events {
        let seq = sequence.fetch_add(1, Relaxed);
        last = seq;
        b.push(kind);
        b.extend_from_slice(&seq.to_le_bytes());
        b.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        b.extend_from_slice(payload);
        if kind == crate::record::CALL && payload.len() >= 2 {
            let entry = u16::from_le_bytes([payload[0], payload[1]]);
            // Execute, Signal, Wait, Present; CopyPageMappingsRanges (105), a queue operation the
            // renderer releases in queue order (maporder): it goes to the unix side at once; and a
            // CPU fence signal (311), on which the renderer releases lists held behind a wait for the
            // fence: the writes made before it go in front of it (`written_first`), as for a submission.
            use crate::record::Entry;
            queue_call |= (100..=103).contains(&entry)
                || entry == Entry::CopyPageMappingsRanges as u16
                || entry == Entry::FenceSignal as u16;
        }
    }
    if let Some(then) = then {
        then(last);
    }
    if queue_call || b.len() >= FLUSH_AT {
        hand_over(b, queue_call);
    }
}

/// Sends what `b` (the locked [`BUF`]) holds. Split: the batch is queued in [`TAKEN`] under
/// [`BUF`] (so in sequence order), [`BUF`] is let go at once, and the batches queued so far go out
/// in order under [`SENDING`] while the other threads append. The call returns only once its batch
/// (and every one before it) is with the unix side, as before: a queue call's batch is there when
/// the title's call returns. (The whole hand-over under [`BUF`] made the title's five list-recording
/// threads wait 4-10 ms a frame each, twait t2; the A/B switch `VICTORY_LIVE_SEND_SPLIT` was removed in
/// the merge, rule 28: [`BUF`] waits 52-55 -> 8 s per 45 s of stream-in, title-waits.md.)
fn hand_over(mut b: std::sync::MutexGuard<'_, Vec<u8>>, queue: bool) {
    if b.is_empty() {
        return;
    }
    {
        let mut t = TAKEN.lock().unwrap_or_else(|e| e.into_inner());
        let spare = t.1.pop().unwrap_or_default();
        let batch = std::mem::replace(&mut *b, spare);
        t.0.push_back((batch, queue));
    }
    drop(b);
    let _sending = lock_counted(&SENDING, 2);
    loop {
        let next = TAKEN.lock().unwrap_or_else(|e| e.into_inner()).0.pop_front();
        let Some((mut batch, queue)) = next else { break };
        send(&mut batch, queue);
        let mut t = TAKEN.lock().unwrap_or_else(|e| e.into_inner());
        if t.1.len() < 4 {
            t.1.push(batch);
        }
    }
}

/// Texture writes for vkback (`crate::watch` live guards): takes the ranges vkback wants guarded,
/// then puts what was written since the last batch in front of this one, so its textures are
/// filled again before the batch's lists run.
fn written_first(c: &Client, b: &mut Vec<u8>, take_written: bool) {
    const CAP: usize = 1024;
    let mut pairs = vec![0u64; 2 * CAP];
    loop {
        let mut call = Call::default();
        call.a[0] = pairs.as_mut_ptr() as u64;
        call.a[1] = CAP as u64;
        // SAFETY: as in `send`; `pairs` holds `CAP` pairs.
        let st = unsafe { crate::unixgate::dispatch(c.dispatch, c.funcs, OP_LIVE_GUARDS, (&raw mut call).cast()) };
        if st != 0 || call.ret <= 0 {
            break;
        }
        let n = call.ret as usize;
        let ranges: Vec<(u64, u64)> = (0..n).map(|i| (pairs[2 * i], pairs[2 * i + 1])).collect();
        crate::watch::live_guard(&ranges);
        if n < CAP {
            break;
        }
    }
    if !take_written {
        return;
    }
    let written = crate::watch::live_take_written();
    if written.is_empty() || b.len() < 13 {
        return;
    }
    // The sequence number of the batch's first event (the event does not name objects).
    let seq: [u8; 8] = b[1..9].try_into().unwrap();
    let mut head = Vec::with_capacity(13 + written.len() * 16);
    head.push(WRITTEN);
    head.extend_from_slice(&seq);
    head.extend_from_slice(&((written.len() * 16) as u32).to_le_bytes());
    for (s, e) in written {
        head.extend_from_slice(&(s as u64).to_le_bytes());
        head.extend_from_slice(&((e - s) as u64).to_le_bytes());
    }
    b.splice(0..0, head);
}

/// Page mappings in queue order (`crate::maporder`): registers remap `seq` with its destination
/// ranges (`what`: codes `REMAP_*`). Whether the unix side took it as deferred (false: map now).
pub(crate) fn remap(seq: u64, ranges: &[(u64, u64)], what: u64) -> bool {
    let Some(c) = client() else { return false };
    let flat: Vec<u64> = ranges.iter().flat_map(|&(a, n)| [a, n]).collect();
    let mut call = Call { a: [seq, flat.as_ptr() as u64, ranges.len() as u64, what, 0, 0], ..Default::default() };
    // SAFETY: as in `send`; `flat` outlives the call.
    let st = unsafe { crate::unixgate::dispatch(c.dispatch, c.funcs, codes::OP_LIVE_REMAP, (&raw mut call).cast()) };
    st == 0 && call.ret == 0 && what == codes::REMAP_DEFERRED
}

/// The remapper's wait (`OP_LIVE_REMAPS`): reports every number up to `done` mapped, then fills
/// `out` with released numbers (waiting up to `wait_ms`). None: no unix side, or it is ending.
pub(crate) fn remaps_released(out: &mut [u64], wait_ms: u64, done: u64) -> Option<usize> {
    let c = client()?;
    let mut call = Call { a: [out.as_mut_ptr() as u64, out.len() as u64, wait_ms, done, 0, 0], ..Default::default() };
    // SAFETY: as in `send`; `out` holds `a1` numbers.
    let st = unsafe { crate::unixgate::dispatch(c.dispatch, c.funcs, codes::OP_LIVE_REMAPS, (&raw mut call).cast()) };
    (st == 0 && call.ret >= 0).then_some(call.ret as usize)
}

/// A hotkey went down (`OP_LIVE_HOTKEY`): the unix side only counts it, so any thread may call this.
/// Only once the live path has loaded the library (the first event batch): this never loads it, so a run
/// whose `VICTORY_UMEM_SO` is umem-unix (no live calls in its table) never calls past its table.
pub(crate) fn hotkey(vk: u8) {
    let Some(Some(c)) = CLIENT.get() else { return };
    let mut call = Call { a: [u64::from(vk), 0, 0, 0, 0, 0], ..Default::default() };
    // SAFETY: as in `send`.
    let st = unsafe { crate::unixgate::dispatch(c.dispatch, c.funcs, codes::OP_LIVE_HOTKEY, (&raw mut call).cast()) };
    tracing::info!(vk = format_args!("{vk:#x}"), status = st, "vkback live: hotkey sent");
}

/// Whether the unix side is there (vkback live runs the title's GPU work).
pub(crate) fn live() -> bool {
    client().is_some()
}

/// Hands what is buffered to the unix side.
pub(crate) fn flush() {
    hand_over(lock_counted(&BUF, 0), true);
}

fn send(b: &mut Vec<u8>, queue: bool) {
    if b.is_empty() {
        return;
    }
    let Some(c) = client() else {
        b.clear();
        return;
    };
    start_watcher();
    // Written blocks are guarded again (and the writes told) only with batches that end in a queue call,
    // as the D3D12 path asks per submission which pages were written (`writes`); writes still reach vkback
    // before the queue call that may read them (the notes go in front of that call's batch), and new ranges
    // vkback names are still guarded at every batch (`written_first`). Guarding again at every 256 KiB batch
    // made a block the title keeps writing fault several times a frame. The A/B switch
    // `VICTORY_LIVE_REGUARD_AT_SUBMIT` was removed in the merge (rule 28; faults opening a block 227k -> 197k
    // per 45 s of stream-in, kept under rule 26, title-waits.md).
    written_first(c, b, queue);
    let mut call = Call::default();
    call.a[0] = b.as_ptr() as u64;
    call.a[1] = b.len() as u64;
    // SAFETY: the dispatcher of ntdll with the library's table; `call` and the buffer outlive it.
    let st = unsafe { crate::unixgate::dispatch(c.dispatch, c.funcs, OP_LIVE_EVENTS, (&raw mut call).cast()) };
    if st != 0 || call.ret != 0 {
        if REFUSED.fetch_add(1, Relaxed) == 0 {
            tracing::warn!(status = st, ret = call.ret, "vkback live: the renderer refused events (stopped?)");
        }
    } else {
        SENT.fetch_add(b.len() as u64, Relaxed);
    }
    b.clear();
}
