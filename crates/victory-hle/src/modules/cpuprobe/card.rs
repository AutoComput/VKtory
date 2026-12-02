//! `VICTORY_UMEM_CPU_PROBE=card` (diagnostic, off by default; not a picture or performance run): who reads and writes
//! the title's 32-bit graphics reservation on the CPU, per piece the title split it into. The question it answers:
//! may that memory be CPU-mappable VRAM, which the CPU writes at 2.7 GB/s but reads at 26 MB/s.
//!
//! The reservation is recognised where xmem reserves it (the largest 32-bit graphics reservation of at least
//! [`MIN_BYTES`], `card_reserved`); its pieces where the title replaces them (`MEM_REPLACE_PLACEHOLDER`,
//! `card_piece`), each logged once with the console protection the title asked for (0x400: write-combined).
//!
//! Sampling: every [`WINDOW`] + [`GAP`] one piece in turn has up to [`PAGES_PER_WINDOW`] of its mapped 64 KiB pages
//! made no-access for [`WINDOW`]. A fault there is counted (read, write, execute: exception information word 0 = 0, 1,
//! 8) by who made it (the module of the faulting instruction: the title's images, our own exe (HLE and victory-gpu),
//! vkback_unix.dll, the graphics driver, other; an instruction in a system DLL (memcpy) is put on the module its
//! return address lies in). The page gets its protection back, the instruction runs once with the trap flag, and the
//! single-step trap takes the access away again, so every access in the window counts, up to [`CAP`] a page; a page
//! that reaches the cap stays open for the rest of the window (its count is then a floor). Several threads may fault on
//! one page: each is stepped, and the page is armed again after the last one's step.
//!
//! Handler order: ours is registered at the first window, after the guards' (victory-gpu watch.rs, installed first
//! here) and umem's, so it runs ahead of both; it continues execution only for its own pages and its own steps.
//! The handler takes one lock (never held around a fault) and allocates nothing.
//!
//! Our own accesses that do not fault through the title's view are counted at their sites (victory-gpu census.rs:
//! kernel writes, the heap sync, DirectStorage destinations; HLE reads through `umem::cpu_read_ok` here); vkback's
//! reads (read_self, peek_small) are counted in vkback by address and printed to vk.log ("vkback cpu census").
//!
//! The kernel fails (instead of faulting) on a page without access: before a kernel write in the range (ReadFile,
//! DirectStorage) the sampled pages there get their access back and the range is left out of sampling for
//! [`KERNEL_QUIET`]. A view mapped or unmapped there drops its pages from the window (`view_changed`).
//!
//! The write guards (victory-gpu watch.rs) change a page the census holds without access as if it had the
//! protection the census took it from: they make it read-only or give it write access and keep it
//! (victory-gpu census.rs `guard_over_sample`); the census sees the page's protection changed and lets it go
//! (`put_back` keeps a change that comes between the census's look and its own call). A block the guards gave
//! write access never goes back to read-only through the census, so a write there never faults into no one.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex, MutexGuard, Once, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, EXCEPTION_SINGLE_STEP, NTSTATUS};
use windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS;
use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, PAGE_NOACCESS, VirtualProtect, VirtualQuery};

const PAGE: usize = 64 << 10;
/// The smallest reservation taken for the census.
const MIN_BYTES: usize = 64 << 20;
/// Pages of the range tracked at most (2 GiB).
const MAX_PAGES: usize = 1 << 15;
const WINDOW: Duration = Duration::from_millis(100);
const GAP: Duration = Duration::from_millis(100);
const PAGES_PER_WINDOW: usize = 64;
/// Accesses counted a page a window at most.
const CAP: u32 = 64;
/// Threads stepped at once at most (more: the page stays open for the window).
const MAX_STEPPING: usize = 512;
const REPORT: Duration = Duration::from_secs(5);
/// How long a range the kernel wrote stays out of sampling.
const KERNEL_QUIET: Duration = Duration::from_secs(2);
/// Pieces told apart (the title makes five).
const PIECES: usize = victory_gpu::census::PIECES;
/// The CPU's read rate from CPU-mappable VRAM, for the cost estimate.
const VRAM_READ_BYTES_PER_S: f64 = 26e6;
/// Bytes one counted access is taken to read (a cache line).
const ACCESS_BYTES: u64 = 64;

const CONTINUE_EXECUTION: i32 = -1;
const CONTINUE_SEARCH: i32 = 0;
const TRAP_FLAG: u32 = 0x100;

/// Who made an access, by the faulting instruction's module.
pub(super) const TITLE: u8 = 0;
pub(super) const VICTORY: u8 = 1;
pub(super) const VKBACK: u8 = 2;
pub(super) const DRIVER: u8 = 3;
pub(super) const OTHER: u8 = 4;
/// A system DLL (memcpy and the like): the access is put on its caller's module.
pub(super) const SYSTEM: u8 = 5;
const ACTORS: [&str; 5] = ["title", "victory", "vkback", "driver", "other"];
/// Kinds of access: read, write, execute.
const KINDS: usize = 3;

/// `VICTORY_UMEM_CPU_PROBE=card`.
fn on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var("VICTORY_UMEM_CPU_PROBE").is_ok_and(|v| v.trim() == "card"));
    *ON
}

/// The census range: start and end (end 0 until it is chosen), read by the handler without its lock.
static RANGE: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

/// A sampled page.
#[derive(Clone, Copy, Default)]
struct Armed {
    /// The protection it gets back.
    old: u32,
    /// Threads stepping its access now.
    open: u16,
    /// Accesses counted this window.
    hits: u32,
    /// Left open for the rest of the window (capped, or too many threads stepping).
    left_open: bool,
}

#[derive(Default)]
struct State {
    /// Sampled now: page index in the range -> its state.
    armed: HashMap<usize, Armed>,
    /// Threads stepping an access: (thread id, page index).
    stepping: Vec<(u32, usize)>,
    /// A window is open (a stepped page is armed again after its step).
    live: bool,
    /// Piece starts in address order (the range's start when the title split nothing).
    pieces: Vec<usize>,
    /// Loaded modules: (start, end, actor), sorted by start.
    modules: Vec<(usize, usize, u8)>,
}

fn state() -> MutexGuard<'static, State> {
    static S: LazyLock<Mutex<State>> = LazyLock::new(|| {
        Mutex::new(State {
            armed: HashMap::with_capacity(PAGES_PER_WINDOW * 2),
            stepping: Vec::with_capacity(MAX_STEPPING),
            ..Default::default()
        })
    });
    S.lock().unwrap_or_else(|e| e.into_inner())
}

/// Counters, all atomics (the handler adds to them under the state lock; the report reads them without it).
struct Counts {
    /// Per piece, actor and kind: accesses.
    access: [[[AtomicU64; KINDS]; 5]; PIECES],
    /// Per piece: windows, page-windows, page-windows capped, page-nanoseconds sampled.
    windows: [[AtomicU64; 4]; PIECES],
    /// Per page of the range: windows sampled, reads, writes.
    page: OnceLock<Box<[[AtomicU32; 3]]>>,
}

static COUNTS: Counts = Counts {
    access: [const { [const { [const { AtomicU64::new(0) }; KINDS] }; 5] }; PIECES],
    windows: [const { [const { AtomicU64::new(0) }; 4] }; PIECES],
    page: OnceLock::new(),
};

/// The title's reservations recognised: (start, bytes, protection asked).
static RESERVATIONS: Mutex<Vec<(usize, usize, u32)>> = Mutex::new(Vec::new());
/// The pieces the title replaced: (start, bytes, protection asked).
static PIECES_ASKED: Mutex<Vec<(usize, usize, u32)>> = Mutex::new(Vec::new());
/// Ranges the kernel wrote lately: (start, end, when).
static KERNEL_RECENT: Mutex<Vec<(usize, usize, Instant)>> = Mutex::new(Vec::new());
/// Our HLE code's checked reads there, per caller: (caller, calls, bytes).
static HLE_READS: Mutex<Vec<(&'static str, u64, u64)>> = Mutex::new(Vec::new());
static STARTED: AtomicBool = AtomicBool::new(false);

/// Starts the census thread if `VICTORY_UMEM_CPU_PROBE=card`.
pub(super) fn start() {
    if !on() || STARTED.swap(true, Relaxed) {
        return;
    }
    std::thread::Builder::new().name("umem-cpu-census".into()).spawn(run).ok();
    tracing::warn!("umem CPU census on (VICTORY_UMEM_CPU_PROBE=card): not a picture or performance run");
}

/// xmem: the title reserved 32-bit graphics memory `[at, at + len)`, asking for console protection `asked`.
pub(crate) fn card_reserved(at: usize, len: usize, asked: u32) {
    if !on() || len < MIN_BYTES {
        return;
    }
    RESERVATIONS.lock().unwrap_or_else(|e| e.into_inner()).push((at, len, asked));
    tracing::info!("umem CPU census: 32-bit graphics reservation {at:#x}+{len:#x} ({} MiB), protection asked {asked:#x}", len >> 20);
    start();
}

/// xmem: the title replaced `[at, at + len)` of a placeholder it split (`MEM_REPLACE_PLACEHOLDER`), asking for console
/// protection `asked`. Logged once a piece, for pieces of the recognised reservations.
pub(crate) fn card_piece(at: usize, len: usize, asked: u32) {
    if !on() {
        return;
    }
    let inside = RESERVATIONS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|&(s, l, _)| s <= at && at + len <= s + l);
    if !inside {
        return;
    }
    let mut pieces = PIECES_ASKED.lock().unwrap_or_else(|e| e.into_inner());
    if pieces.iter().any(|p| p.0 == at && p.1 == len) {
        return;
    }
    pieces.push((at, len, asked));
    let n = pieces.len();
    drop(pieces);
    tracing::info!(
        "umem CPU census: piece {at:#x}+{len:#x} ({:.1} MiB) replaced with protection asked {asked:#x} ({}), {n} pieces so far",
        len as f64 / (1 << 20) as f64,
        protection_name(asked)
    );
}

/// What console protection `asked` says of the CPU's access.
fn protection_name(asked: u32) -> &'static str {
    use super::super::viewspace::{BOTH_CACHED, CPU_CACHED, GPU_ONLY, WRITE_COMBINED, class};
    match class(asked) {
        GPU_ONLY => "GPU only",
        WRITE_COMBINED => "write-combined",
        BOTH_CACHED => "cached, GPU too",
        CPU_CACHED => "cached CPU",
        _ => "no access asked",
    }
}

/// HLE (`umem::cpu_read_ok`): our code reads `[at, at + len)` for `caller`.
pub(crate) fn hle_read(at: usize, len: usize, caller: &'static str) {
    let end = RANGE[1].load(Relaxed);
    if end == 0 || at >= end || at.saturating_add(len) <= RANGE[0].load(Relaxed) {
        return;
    }
    let bytes = (at.saturating_add(len).min(end) - at.max(RANGE[0].load(Relaxed))) as u64;
    let mut v = HLE_READS.lock().unwrap_or_else(|e| e.into_inner());
    match v.iter_mut().find(|e| e.0 == caller) {
        Some(e) => {
            e.1 += 1;
            e.2 += bytes;
        }
        None => v.push((caller, 1, bytes)),
    }
}

/// A view at `[at, at + len)` is about to be mapped or unmapped: its sampled pages get their protection back and
/// leave the window.
pub(crate) fn view_changed(at: usize, len: usize) {
    let end = RANGE[1].load(Relaxed);
    if end == 0 || at >= end || at.saturating_add(len) <= RANGE[0].load(Relaxed) {
        return;
    }
    release(at, len);
}

/// Before the kernel writes `[at, at + len)` there (victory-gpu census.rs).
fn before_kernel(at: usize, len: usize) {
    // Noted first: a window that begins after this leaves the range alone (`arm` reads the list under the state
    // lock), and one armed before gives its pages back here.
    {
        let mut recent = KERNEL_RECENT.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        recent.retain(|r| now.duration_since(r.2) < KERNEL_QUIET);
        if recent.len() < 64 {
            recent.push((at, at.saturating_add(len), now));
        }
    }
    release(at, len);
}

/// Gives the sampled pages in `[at, at + len)` their protection back and drops them from the window.
fn release(at: usize, len: usize) {
    let start = RANGE[0].load(Relaxed);
    let (first, last) = ((at.max(start) - start) / PAGE, (at.saturating_add(len) - start).div_ceil(PAGE));
    let mut s = state();
    let pages: Vec<usize> = s.armed.keys().copied().filter(|p| (first..last).contains(p)).collect();
    for p in pages {
        if let Some(e) = s.armed.remove(&p) {
            restore(start + p * PAGE, &e);
        }
    }
}

/// A sampled page back to its protection, if it is still without access (another may have changed it since).
fn restore(at: usize, e: &Armed) {
    if e.open == 0 && !e.left_open && protection(at) == Some(PAGE_NOACCESS) {
        put_back(at, e.old);
    }
}

/// Gives a page the census holds without access protection `prot`; false if it had access again already. A guard
/// that changed it since the look before (victory-gpu census.rs `guard_over_sample`) keeps its protection: it goes
/// back. Called under the state lock, so a fault on the page in between waits for the page's final protection.
fn put_back(at: usize, prot: u32) -> bool {
    let mut was = 0;
    // SAFETY: a page of the title's view the census took access from.
    if unsafe { VirtualProtect(at as *const _, PAGE, prot, &mut was) } == 0 || was == PAGE_NOACCESS {
        return true;
    }
    let mut ours = 0;
    // SAFETY: as above, back to the guard's protection.
    unsafe { VirtualProtect(at as *const _, PAGE, was, &mut ours) };
    false
}

/// The page protection at `at` now, if committed.
fn protection(at: usize) -> Option<u32> {
    // SAFETY: plain data filled in by the query.
    let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a query into a local.
    let n = unsafe { VirtualQuery(at as *const _, &mut m, size_of::<MEMORY_BASIC_INFORMATION>()) };
    (n != 0 && m.State == windows_sys::Win32::System::Memory::MEM_COMMIT).then_some(m.Protect)
}

/// HLE exit hooks: the last report.
pub(crate) fn at_exit() {
    if on() && RANGE[1].load(Relaxed) != 0 {
        report("final");
    }
}

/// The piece `at` lies in, from piece starts in address order.
fn piece_of(pieces: &[usize], at: usize) -> usize {
    pieces.iter().take(PIECES).rposition(|&s| s <= at).unwrap_or(0)
}

/// Who an instruction at `pc` is, from `modules` (sorted by start); in a system DLL, who its return address `ret` is.
pub(super) fn actor_of(modules: &[(usize, usize, u8)], pc: usize, ret: usize) -> u8 {
    let find = |at: usize| {
        let i = modules.partition_point(|m| m.0 <= at);
        // (Ranges may overlap: a title image the loader also lists. The title's wins.)
        let mut holding = modules[..i].iter().filter(|m| at < m.1);
        let last = holding.clone().last().map_or(OTHER, |m| m.2);
        if holding.any(|m| m.2 == TITLE) { TITLE } else { last }
    };
    match find(pc) {
        SYSTEM => match find(ret) {
            SYSTEM => OTHER,
            a => a,
        },
        a => a,
    }
}

/// The kind of access from exception information word 0.
pub(super) fn kind_of(word: usize) -> usize {
    match word {
        1 => 1,
        8 => 2,
        _ => 0,
    }
}

/// The census's vectored handler.
unsafe extern "system" fn on_fault(info: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the system passes the exception being dispatched.
    let (r, ctx) = unsafe { (&*(*info).ExceptionRecord, &mut *(*info).ContextRecord) };
    if r.ExceptionCode == EXCEPTION_SINGLE_STEP as NTSTATUS {
        return stepped(ctx);
    }
    if r.ExceptionCode != EXCEPTION_ACCESS_VIOLATION as NTSTATUS || r.NumberParameters < 2 {
        return CONTINUE_SEARCH;
    }
    let (word, at) = (r.ExceptionInformation[0], r.ExceptionInformation[1]);
    let (start, end) = (RANGE[0].load(Relaxed), RANGE[1].load(Relaxed));
    if at < start || at >= end {
        return CONTINUE_SEARCH;
    }
    let index = (at - start) / PAGE;
    // SAFETY: the faulting thread's own call.
    let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    let mut s = state();
    if s.stepping.contains(&(thread, index)) {
        // The access runs again with the page open and faults for another reason (a guard): not ours.
        return CONTINUE_SEARCH;
    }
    let Some(mut e) = s.armed.get(&index).copied() else {
        drop(s);
        // A page whose window just ended (its protection came back after this thread faulted): run it again if the
        // page allows it now.
        return if word <= 1 && super::allowed(at, word == 1) { CONTINUE_EXECUTION } else { CONTINUE_SEARCH };
    };
    let page = start + index * PAGE;
    if e.left_open {
        // Open for the rest of the window: a fault here is not the census's.
        drop(s);
        return if word <= 1 && super::allowed(at, word == 1) { CONTINUE_EXECUTION } else { CONTINUE_SEARCH };
    }
    if e.open == 0 {
        if protection(page) != Some(PAGE_NOACCESS) || !put_back(page, e.old) {
            // Someone else changed the page's protection since it was armed: it is theirs now.
            s.armed.remove(&index);
            drop(s);
            return if word <= 1 && super::allowed(at, word == 1) { CONTINUE_EXECUTION } else { CONTINUE_SEARCH };
        }
    } else if !super::allowed(at, word == 1) {
        return CONTINUE_SEARCH;
    }
    let ret = if ctx.Rsp != 0 {
        // SAFETY: the faulting thread's own stack top.
        unsafe { *(ctx.Rsp as *const usize) }
    } else {
        0
    };
    let actor = actor_of(&s.modules, ctx.Rip as usize, ret) as usize;
    let piece = piece_of(&s.pieces, at);
    COUNTS.access[piece][actor.min(4)][kind_of(word)].fetch_add(1, Relaxed);
    if let Some(p) = COUNTS.page.get().and_then(|p| p.get(index)) {
        p[if word == 1 { 2 } else { 1 }].fetch_add(1, Relaxed);
    }
    e.hits += 1;
    if e.hits < CAP && s.stepping.len() < s.stepping.capacity() {
        s.stepping.push((thread, index));
        e.open += 1;
        ctx.EFlags |= TRAP_FLAG;
    } else {
        if !e.left_open {
            COUNTS.windows[piece][2].fetch_add(1, Relaxed);
        }
        e.left_open = true;
    }
    s.armed.insert(index, e);
    CONTINUE_EXECUTION
}

/// A single-step trap: the stepped accesses of this thread are done; their pages are armed again.
fn stepped(ctx: &mut windows_sys::Win32::System::Diagnostics::Debug::CONTEXT) -> i32 {
    // SAFETY: the trapping thread's own call.
    let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    let start = RANGE[0].load(Relaxed);
    let mut s = state();
    let mut mine = false;
    let mut i = 0;
    while i < s.stepping.len() {
        if s.stepping[i].0 != thread {
            i += 1;
            continue;
        }
        mine = true;
        let index = s.stepping.swap_remove(i).1;
        let live = s.live;
        if let Some(e) = s.armed.get_mut(&index) {
            e.open = e.open.saturating_sub(1);
            if e.open == 0 && !e.left_open && live {
                let mut was = 0;
                // SAFETY: a page of the title's view the census samples.
                if unsafe { VirtualProtect((start + index * PAGE) as *const _, PAGE, PAGE_NOACCESS, &mut was) } != 0 && was != PAGE_NOACCESS {
                    // A guard may have changed it while it was open: that protection comes back at the end.
                    e.old = was;
                }
            }
        }
    }
    if !mine {
        return CONTINUE_SEARCH;
    }
    ctx.EFlags &= !TRAP_FLAG;
    CONTINUE_EXECUTION
}

/// Registers the handler once, ahead of the guards' and umem's.
fn install() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        victory_gpu::census::guard_handler_installed();
        use windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler;
        // SAFETY: a handler that acts only on its own pages and its own steps.
        unsafe { AddVectoredExceptionHandler(1, Some(on_fault)) };
    });
}

/// Loaded modules by actor (the title's images, which the loader may list too), sorted by start.
fn modules() -> Vec<(usize, usize, u8)> {
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::ProcessStatus::{K32EnumProcessModules, K32GetModuleBaseNameW, K32GetModuleInformation, MODULEINFO};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut out = vec![];
    for base in crate::runtime::title_images() {
        // SAFETY: the headers of an image the loader mapped.
        let size = unsafe {
            let pe = base + ((base + 0x3c) as *const u32).read_unaligned() as usize;
            ((pe + 24 + 56) as *const u32).read_unaligned() as usize
        };
        out.push((base, base + size, TITLE));
    }
    // SAFETY: plain calls on this process, into locals of the given sizes.
    unsafe {
        let process = GetCurrentProcess();
        let exe = GetModuleHandleW(std::ptr::null()) as usize;
        let mut handles: Vec<HMODULE> = vec![std::ptr::null_mut(); 1024];
        let mut needed = 0u32;
        if K32EnumProcessModules(process, handles.as_mut_ptr(), (handles.len() * size_of::<HMODULE>()) as u32, &mut needed) != 0 {
            handles.truncate(needed as usize / size_of::<HMODULE>());
            for h in handles {
                let mut info: MODULEINFO = std::mem::zeroed();
                if K32GetModuleInformation(process, h, &mut info, size_of::<MODULEINFO>() as u32) == 0 {
                    continue;
                }
                let mut name = [0u16; 260];
                let n = K32GetModuleBaseNameW(process, h, name.as_mut_ptr(), name.len() as u32) as usize;
                let name = String::from_utf16_lossy(&name[..n.min(name.len())]).to_lowercase();
                let base = info.lpBaseOfDll as usize;
                let actor = if base == exe { VICTORY } else { actor_named(&name) };
                out.push((base, base + info.SizeOfImage as usize, actor));
            }
        }
    }
    out.sort_by_key(|m| m.0);
    out
}

/// Who a module is by its file name (lower case).
pub(super) fn actor_named(name: &str) -> u8 {
    const SYSTEM_DLLS: [&str; 7] = ["ntdll.dll", "kernelbase.dll", "kernel32.dll", "ucrtbase.dll", "msvcrt.dll", "vcruntime140", "msvcp140"];
    if name.contains("vkback") || name.contains("umem") {
        VKBACK
    } else if ["nv", "amd", "atiu", "igvk", "igc", "vulkan-1"].iter().any(|p| name.starts_with(p)) {
        DRIVER
    } else if SYSTEM_DLLS.iter().any(|p| name.starts_with(p)) {
        SYSTEM
    } else {
        OTHER
    }
}

/// The census range once the title reserved it: the largest reservation recognised.
fn chosen() -> Option<(usize, usize)> {
    RESERVATIONS.lock().unwrap_or_else(|e| e.into_inner()).iter().max_by_key(|r| r.1).map(|r| (r.0, r.1.min(MAX_PAGES * PAGE)))
}

/// Piece starts in address order inside `[start, start + len)` (the start alone when the title split nothing).
fn piece_starts(start: usize, len: usize) -> Vec<usize> {
    let mut v: Vec<usize> = PIECES_ASKED.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|p| p.0).filter(|&a| a >= start && a < start + len).collect();
    if !v.contains(&start) {
        v.push(start);
    }
    v.sort_unstable();
    v.truncate(PIECES);
    v
}

/// Begins the census over `[start, start + len)`: the counters per page and the handler.
fn begin(start: usize, len: usize) {
    let _ = COUNTS.page.set((0..len / PAGE).map(|_| Default::default()).collect());
    let pieces = piece_starts(start, len);
    victory_gpu::census::set_range(start, start + len, &pieces, before_kernel);
    let m = modules();
    {
        let mut s = state();
        s.pieces = pieces;
        s.modules = m;
    }
    RANGE[0].store(start, Relaxed);
    RANGE[1].store(start + len, Relaxed);
    install();
}

/// Arms up to `PAGES_PER_WINDOW` mapped pages of piece `piece` (pages `[first, end)` of the range), from `cursor` on.
/// Returns the pages armed.
fn arm(start: usize, first: usize, end: usize, cursor: &mut usize, piece: usize) -> usize {
    let n = end - first;
    if n == 0 {
        return 0;
    }
    let mut s = state();
    let now = Instant::now();
    let quiet: Vec<(usize, usize)> = KERNEL_RECENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|r| now.duration_since(r.2) < KERNEL_QUIET)
        .map(|r| (r.0, r.1))
        .collect();
    s.live = true;
    let mut armed = 0;
    let mut tried = 0;
    while armed < PAGES_PER_WINDOW && tried < n.min(PAGES_PER_WINDOW * 4) {
        // A stride prime to most piece sizes walks every page of the piece over the windows.
        let index = first + (*cursor * 7919) % n;
        *cursor += 1;
        tried += 1;
        let at = start + index * PAGE;
        if s.armed.contains_key(&index) || quiet.iter().any(|q| q.0 < at + PAGE && at < q.1) {
            continue;
        }
        let mut old = 0;
        // SAFETY: a page of the title's view; its protection comes back at the window's end.
        if unsafe { VirtualProtect(at as *const _, PAGE, PAGE_NOACCESS, &mut old) } == 0 {
            continue; // not mapped now
        }
        if old == PAGE_NOACCESS || old & 0xff == 0 {
            // Without access already (someone else's): left as it is.
            put_back(at, old);
            continue;
        }
        s.armed.insert(index, Armed { old, ..Default::default() });
        if let Some(p) = COUNTS.page.get().and_then(|p| p.get(index)) {
            p[0].fetch_add(1, Relaxed);
        }
        armed += 1;
    }
    let w = &COUNTS.windows[piece];
    w[0].fetch_add(1, Relaxed);
    w[1].fetch_add(armed as u64, Relaxed);
    armed
}

/// Ends the window: every sampled page gets its protection back.
fn disarm(start: usize, piece: usize, armed: usize, began: Instant) {
    let mut s = state();
    s.live = false;
    let entries: Vec<(usize, Armed)> = s.armed.drain().collect();
    for (index, e) in entries {
        restore(start + index * PAGE, &e);
    }
    drop(s);
    COUNTS.windows[piece][3].fetch_add(armed as u64 * began.elapsed().as_nanos() as u64, Relaxed);
}

fn run() {
    let (start, len) = loop {
        if let Some(r) = chosen() {
            // Time for the title to split and map it.
            std::thread::sleep(Duration::from_secs(2));
            break chosen().unwrap_or(r);
        }
        std::thread::sleep(Duration::from_secs(1));
    };
    begin(start, len);
    let t0 = Instant::now();
    let frames0 = victory_gpu::census::frames();
    let _ = STARTED_AT.set((t0, frames0));
    let mut last = t0;
    let mut turn = 0usize;
    let mut cursors = [0usize; PIECES];
    loop {
        std::thread::sleep(GAP);
        // Pieces the title replaced since, and modules loaded since.
        let pieces = piece_starts(start, len);
        if pieces != state().pieces {
            victory_gpu::census::set_range(start, start + len, &pieces, before_kernel);
            state().pieces = pieces.clone();
        }
        if turn % 25 == 0 {
            let m = modules();
            state().modules = m;
        }
        let piece = turn % pieces.len();
        turn += 1;
        let first = (pieces[piece] - start) / PAGE;
        let end = pieces.get(piece + 1).map_or(len / PAGE, |&p| (p - start) / PAGE);
        let began = Instant::now();
        let armed = arm(start, first, end, &mut cursors[piece], piece);
        std::thread::sleep(WINDOW);
        disarm(start, piece, armed, began);
        if last.elapsed() >= REPORT {
            last = Instant::now();
            report("every 5 s");
        }
    }
}

/// When the census began sampling, and the frame count then.
static STARTED_AT: OnceLock<(Instant, u64)> = OnceLock::new();

/// The report: a block of lines (see the module head).
fn report(when: &str) {
    let (start, end) = (RANGE[0].load(Relaxed), RANGE[1].load(Relaxed));
    let Some(&(t0, frames0)) = STARTED_AT.get() else { return };
    let secs = t0.elapsed().as_secs_f64().max(1e-3);
    let frames = victory_gpu::census::frames().saturating_sub(frames0);
    let fps = frames as f64 / secs;
    let pieces = state().pieces.clone();
    let asked = PIECES_ASKED.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let reserved = RESERVATIONS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|r| r.0 == start).map_or(0, |r| r.2);
    tracing::info!(
        "umem CPU census ({when}): reservation {start:#x}+{:#x} ({} MiB, protection asked {reserved:#x}), {} pieces, {secs:.1} s, {frames} frames ({fps:.2}/s){}",
        end - start,
        (end - start) >> 20,
        pieces.len(),
        if frames == 0 { "; per-frame figures are per second" } else { "" }
    );
    let page = COUNTS.page.get();
    for (i, &p) in pieces.iter().enumerate() {
        let pend = pieces.get(i + 1).copied().unwrap_or(end);
        let bytes = pend - p;
        let prot = asked.iter().find(|a| a.0 == p).map(|a| a.2);
        let w: [u64; 4] = std::array::from_fn(|k| COUNTS.windows[i][k].load(Relaxed));
        let a = &COUNTS.access[i];
        let by = |kind: usize| -> (u64, String) {
            let v: Vec<u64> = (0..5).map(|actor| a[actor][kind].load(Relaxed)).collect();
            (v.iter().sum(), ACTORS.iter().zip(&v).map(|(n, c)| format!("{n} {c}")).collect::<Vec<_>>().join(", "))
        };
        let (reads, read_line) = by(0);
        let (writes, write_line) = by(1);
        let (execs, _) = by(2);
        let (first, last) = ((p - start) / PAGE, (pend - start) / PAGE);
        let (sampled, read_pages) = page.map_or((0, 0), |pg| {
            let r = &pg[first.min(pg.len())..last.min(pg.len())];
            (r.iter().filter(|c| c[0].load(Relaxed) > 0).count(), r.iter().filter(|c| c[1].load(Relaxed) > 0).count())
        });
        // Accesses a page-second sampled, times the piece's pages: accesses a second over the piece.
        let page_secs = w[3] as f64 / 1e9;
        let per_s = if page_secs > 0.0 { reads as f64 / page_secs * (bytes / PAGE) as f64 } else { 0.0 };
        let bytes_s = per_s * ACCESS_BYTES as f64;
        let per_frame = if fps > 0.0 { bytes_s / fps } else { bytes_s };
        let ms = per_frame / VRAM_READ_BYTES_PER_S * 1e3;
        tracing::info!(
            "umem CPU census piece {i} {p:#x}+{bytes:#x} ({:.1} MiB) protection asked {}: windows {} page-windows {} (capped {}); \
             reads {reads} ({read_line}); writes {writes} ({write_line}); execute {execs}; pages read {read_pages} of {sampled} sampled \
             ({} in the piece); CPU read est. {}{:.0} B/frame = {ms:.2} ms/frame at 26 MB/s",
            bytes as f64 / (1 << 20) as f64,
            prot.map_or("? (no replace call seen)".to_owned(), |v| format!("{v:#x} ({})", protection_name(v))),
            w[0],
            w[1],
            w[2],
            bytes / PAGE,
            if w[2] > 0 { ">= " } else { "" },
            per_frame,
        );
    }
    let sites = victory_gpu::census::counts();
    let site_line = victory_gpu::census::SITES
        .iter()
        .zip(sites.iter())
        .map(|(name, per)| {
            let parts: Vec<String> =
                per.iter().enumerate().filter(|(_, c)| c.0 > 0).map(|(k, c)| format!("piece {k}: {} calls {} B", c.0, c.1)).collect();
            format!("{name}: {}", if parts.is_empty() { "none".to_owned() } else { parts.join(", ") })
        })
        .collect::<Vec<_>>()
        .join("; ");
    let hle = HLE_READS.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|e| format!("{}: {} calls {} B", e.0, e.1, e.2)).collect::<Vec<_>>();
    let (guard_ro, guard_rw) = victory_gpu::census::guard_over();
    tracing::info!(
        "umem CPU census ours (no fault through the title's view): {site_line}; HLE checked reads: {}; vkback reads: vk.log \"vkback cpu census\" lines in {start:#x}..{end:#x}; \
         sampled pages the write guards took over (left the window early): made read-only {guard_ro}, given write access {guard_rw}",
        if hle.is_empty() { "none".to_owned() } else { hle.join(", ") }
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READONLY, PAGE_READWRITE, VirtualAlloc, VirtualFree};

    #[test]
    fn faults_are_classified_by_kind_and_module() {
        assert_eq!((kind_of(0), kind_of(1), kind_of(8)), (0, 1, 2));
        let modules = vec![(0x1000, 0x9000, OTHER), (0x1000, 0x2000, TITLE), (0x10000, 0x20000, SYSTEM), (0x30000, 0x40000, VKBACK)];
        let mut sorted = modules.clone();
        sorted.sort_by_key(|m| m.0);
        assert_eq!(actor_of(&sorted, 0x1800, 0), TITLE);
        assert_eq!(actor_of(&sorted, 0x3000, 0), OTHER);
        // memcpy in a system DLL: its caller's module.
        assert_eq!(actor_of(&sorted, 0x10010, 0x30010), VKBACK);
        assert_eq!(actor_of(&sorted, 0x10010, 0x10020), OTHER);
        assert_eq!(actor_of(&sorted, 0x50000, 0), OTHER);
        assert_eq!(actor_named("vkback_unix.dll"), VKBACK);
        assert_eq!(actor_named("nvoglv64.dll"), DRIVER);
        assert_eq!(actor_named("vcruntime140.dll"), SYSTEM);
        assert_eq!(actor_named("xgameruntime.dll"), OTHER);
        assert_eq!(piece_of(&[0x100, 0x200, 0x300], 0x250), 1);
        assert_eq!(piece_of(&[0x100, 0x200, 0x300], 0x50), 0);
    }

    /// On a private mapping: every access in a window is counted (re-armed by the single step after each), from two
    /// threads at once, up to the cap; the page reads and writes as before; the protection comes back at the end.
    #[test]
    fn every_access_is_counted_and_the_page_is_armed_again() {
        const N: usize = 4;
        // SAFETY: a private mapping of the test's, freed at the end.
        let base = unsafe { VirtualAlloc(std::ptr::null(), N * PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as usize;
        assert_ne!(base, 0);
        RESERVATIONS.lock().unwrap().push((base, N * PAGE, 0x404));
        PIECES_ASKED.lock().unwrap().push((base + 2 * PAGE, 2 * PAGE, 0x404));
        begin(base, N * PAGE);
        assert_eq!(state().pieces, vec![base, base + 2 * PAGE]);
        // Page 0 (piece 0) and page 2 (piece 1).
        let mut cursor = 0;
        assert_eq!(arm(base, 0, 1, &mut cursor, 0), 1);
        let mut cursor = 0;
        assert_eq!(arm(base, 2, 3, &mut cursor, 1), 1);
        assert_eq!(protection(base), Some(PAGE_NOACCESS));
        let p0 = base as *mut u64;
        let p2 = (base + 2 * PAGE) as *mut u64;
        // SAFETY: the test's pages; the census's handler opens them for each access.
        unsafe {
            for i in 0..10 {
                p0.add(i).write_volatile(i as u64);
            }
            let mut sum = 0;
            for i in 0..10 {
                sum += p0.add(i).read_volatile();
            }
            assert_eq!(sum, 45);
        }
        // Armed again after each step.
        assert_eq!(protection(base), Some(PAGE_NOACCESS));
        let reader = |n: usize| {
            let at = p2 as usize;
            std::thread::spawn(move || {
                let mut s = 0u64;
                for _ in 0..n {
                    // SAFETY: as above.
                    s += unsafe { (at as *const u64).read_volatile() };
                }
                s
            })
        };
        // Two other threads one after the other: every access counted.
        for _ in 0..2 {
            assert_eq!(reader(20).join().unwrap(), 0);
        }
        let all = |piece: usize, kind: usize| (0..5).map(|a| COUNTS.access[piece][a][kind].load(Relaxed)).sum::<u64>();
        assert_eq!(all(0, 1), 10, "writes on page 0");
        assert_eq!(all(0, 0), 10, "reads on page 0");
        assert_eq!(COUNTS.access[0][VICTORY as usize][0].load(Relaxed), 10, "the test exe is ours");
        assert_eq!(all(1, 0), 40, "reads on page 2");
        let pages = COUNTS.page.get().unwrap();
        assert_eq!((pages[0][1].load(Relaxed), pages[0][2].load(Relaxed)), (10, 10));
        // Four threads at once on one page: all of them stepped and the page armed again after the last step (an
        // access made while another thread's step has the page open goes uncounted).
        let burst: Vec<_> = (0..4).map(|_| reader(10)).collect();
        for t in burst {
            assert_eq!(t.join().unwrap(), 0);
        }
        assert!((41..=u64::from(CAP)).contains(&all(1, 0)), "{}", all(1, 0));
        assert!(state().stepping.is_empty());
        // Past the cap the page stays open for the window.
        // SAFETY: as above.
        unsafe {
            for _ in 0..(2 * CAP) {
                p2.read_volatile();
            }
        }
        assert_eq!(all(1, 0), u64::from(CAP), "capped at 64 a page a window");
        assert_eq!(COUNTS.windows[1][2].load(Relaxed), 1);
        assert_ne!(protection(base + 2 * PAGE), Some(PAGE_NOACCESS));
        disarm(base, 0, 2, Instant::now());
        assert_eq!(protection(base), Some(PAGE_READWRITE));
        assert_eq!(protection(base + 2 * PAGE), Some(PAGE_READWRITE));
        assert!(state().stepping.is_empty());
        // A kernel write gives a sampled page its access back first.
        let mut cursor = 0;
        RANGE[1].store(base + N * PAGE, Relaxed);
        KERNEL_RECENT.lock().unwrap().clear();
        assert_eq!(arm(base, 0, 1, &mut cursor, 0), 1);
        before_kernel(base + 8, 8);
        assert_eq!(protection(base), Some(PAGE_READWRITE));
        assert!(state().armed.is_empty());
        disarm(base, 0, 0, Instant::now());
        // A read-only (guarded) page sampled, then given write access by the guards (watch.rs `unguard`): it stays
        // writable, a write goes through, and the window's end leaves it so.
        KERNEL_RECENT.lock().unwrap().clear();
        let mut was = 0;
        // SAFETY: the test's page.
        unsafe { VirtualProtect(base as *const _, PAGE, PAGE_READONLY, &mut was) };
        assert_eq!(arm(base, 0, 1, &mut cursor, 0), 1);
        // SAFETY: as above, as the guards do.
        unsafe { VirtualProtect(base as *const _, PAGE, PAGE_READWRITE, &mut was) };
        assert_eq!(was, PAGE_NOACCESS);
        assert!(victory_gpu::census::guard_over_sample(base, was, true));
        // SAFETY: the test's page, writable again.
        unsafe { p0.write_volatile(7) };
        disarm(base, 0, 1, Instant::now());
        assert_eq!(protection(base), Some(PAGE_READWRITE));
        RANGE[1].store(0, Relaxed);
        victory_gpu::census::set_range(0, 0, &[], before_kernel);
        // SAFETY: the test's mapping.
        unsafe { VirtualFree(base as *mut _, 0, MEM_RELEASE) };
    }
}
