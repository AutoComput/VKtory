//! `VICTORY_UMEM=1`: title GPU memory is GPU memory (greenfield, `umem`).
//!
//! The runtime's GPU-attribute allocations get a dma-buf buffer object (GTT, host cached) mapped over
//! the committed range, at the same address. The D3D12 path above reads and writes it through the
//! same CPU pointers as before. The Linux side is `libumem_unix.so` (umem + its own Vulkan device),
//! loaded into the Wine process by path (`VICTORY_UMEM_SO`) through
//! `NtQueryVirtualMemory(MemoryWineLoadUnixLibByName)` and called through ntdll's
//! `__wine_unix_call_dispatcher`.
//!
//! Environment:
//! - On under Wine (`VICTORY_UMEM=1` until 2026-11-29); `VICTORY_UMEM_SO` the path of the .so
//!   (default `/tmp/libumem_unix.so`).
//! - Placement by the title's attributes (umem's kinds; was `UMEM_PLACE=auto`, see [`TITLE_VRAM_MAX`]).
//! - 8 GiB per allocation and 16 GiB in all: what
//!   is not taken stays ordinary memory.
//!
//! Write watching: umem's mappings are not in the kernel's write watch, so victory-gpu is told
//! ([`victory_gpu::title_umem_mapped`]) to guard these ranges like views (read-only blocks and
//! a fault handler) and not to ask `GetWriteWatch`.
//!
//! The physical page pool (always with umem): one umem pool (offset
//! space [`POOL_SPACE`], backed lazily in 64 MiB buffer objects)
//! holds the pages of every `XMemAllocatePhysicalPages` allocation, each at a chunk-aligned range of
//! offsets of its own ([`pool_alloc`]). The sections stay for Wine's bookkeeping: a view the title
//! maps is still a `MapViewOfFile3` view of its section (Wine and the guards keep seeing a mapped
//! view, VirtualProtect works on it), and the pool's pages are mapped over it at once
//! ([`pool_show`]); before Wine unmaps it, umem does ([`pool_hide`]). The section's own (file)
//! pages are never touched. Writes of ours to pages (DirectStorage, the GPU side's writes beside
//! the title's views) go through the pool's window, a reservation of [`POOL_SPACE`] bytes where
//! pool offset `o` is at `window + o` ([`pool_window`]). An allocation's range is released (its
//! buffer objects freed) when the last of its pages is freed and unmapped (its section is dropped);
//! no page is reused before, so new pages read zeros as on sections. The GPU reaches pool pages
//! through umem's title window, where every view is bound at its own address.
//! 16 GiB at most: allocations past it stay on their sections. The title maps
//! nearly all its pages into views at load (7.1 GB within 20 s), and a GTT buffer object is resident from its
//! allocation, so lazy chunks save little: what the pool takes is RAM (sections were resident only where touched).
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// The unix library's call codes and argument block: one definition for both sides (they were copied
/// here by hand until flatimpl renumbered them, 2026-11-29).
#[allow(dead_code)]
mod codes {
    include!("../../../../greenfield/wine/codes.rs");
}
use codes::{
    Call, OP_BUDGET, OP_CARD_PLACE, OP_COMMIT_ATTR, OP_CPU_READ_SLOW, OP_DECOMMIT, OP_INIT, OP_LAST_ERROR, OP_POOL_CREATE, OP_POOL_KIND,
    OP_POOL_RELEASE, OP_POOL_VIEW, OP_STATS, OP_UNVIEW,
};

const MIB: u64 = 1 << 20;

struct Client {
    dispatch: unsafe extern "system" fn(u64, u32, *mut c_void) -> i32,
    funcs: u64,
    max_alloc: u64,
    max_total: u64,
}

static CLIENT: OnceLock<Option<Client>> = OnceLock::new();

/// Per kind (VRAM, GTT cached, GTT write-combined): blocks, bytes.
static BLOCKS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static BYTES: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static ERRORS: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);
static SKIPPED_BYTES: AtomicU64 = AtomicU64::new(0);
static PARTIAL: AtomicU64 = AtomicU64::new(0);

struct Mine {
    block: u64,
    len: usize,
    kind: usize,
}

fn mine() -> MutexGuard<'static, BTreeMap<usize, Mine>> {
    static M: Mutex<BTreeMap<usize, Mine>> = Mutex::new(BTreeMap::new());
    M.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether title GPU memory is umem's: always (vkback renders from it), under Wine and on Windows.
pub(crate) fn enabled() -> bool {
    true
}


fn client() -> Option<&'static Client> {
    CLIENT.get_or_init(|| if enabled() { load() } else { None }).as_ref()
}

/// The VRAM title memory may hold before umem spills it to GTT write-combined (umem `Config::vram_limit`,
/// passed at init), so vkback's image arena keeps its room under its line (residency.rs `over_line` counts all
/// VRAM use). Owner: placement (row 5a). Placement by attribute plus this cap was the A/B arm b3
/// (`UMEM_PLACE=auto UMEM_VRAM_MAX_MB=1024 VICTORY_UMEM_POOL_PLACE=space`); before, every kind was forced to GTT
/// cached (`UMEM_PLACE=gtt`, set here when unset, for the D3D12 path's CPU reads, gone since f24af8d79). Made
/// the default and the switches removed in the merge of test-1129b (rule 28): GPU 52.6 -> 44.9 ms per present
/// with 0 refusals (placement b0/b3), boat drive 17.4 -> 20.1 fps and first cutscene 13.8 -> 16.8 fps
/// (stream-spikes n1 against a1/a2), gates PASS, every agent run of the test-1129b chain on it (their logs:
/// UMEM_PLACE=auto, placed by space; memory-placement.md, stream-spikes.md). Which half (0x2404 heaps to GTT-WC, write-combined pool chunks to
/// VRAM) gives the gain is not separated. Removal: when one VRAM budget covers title memory and the arena
/// together (row 5 item 4, memory-placement.md design step 2 item 4).
///
/// 3 GiB, not the 1 GiB it was (prison30, 2026-11-29): the title's whole write-combined set is the 0x2404 heaps
/// (2,199 MB) plus the write-combined pool allocation (768 MB), both made at boot and the same in every scene
/// (umem line `gtt-wc 1 blocks 2199 MB` in prison and boat runs). At 1 GiB the heaps spilled to GTT
/// write-combined and the GPU read them over PCIe. Prison cell, A/B on one build: GPU busy 44.8/43.9/43.5 ->
/// 38.3/38.3 ms a present, frame median 52.9/51.6/50.9 -> 49.7/49.7 ms; card VRAM peak 12.1-12.2 -> 12.7-12.9 GB
/// (vkback's line spilled ~250 MB of textures to GTT, vram-3). Pool chunks shown first through other spaces stay
/// GTT: with every pool chunk in VRAM the boot never reached the world (title and HLE CPU reads through the
/// cached views, prison30 b1). learnings memory-placement.md "prison30".
/// 3.5 GiB since the merge of main adaa22bf0: XMemAllocDefault's write-combined memory types are umem's too
/// (a38e5551b), and the set grew to 3,031 MB (umem chunk vram 3031/16 in prison and boat runs, spills 0), 41 MB under
/// 3 GiB; the extra half GiB is room for that set to grow, not used in the measured scenes.
const TITLE_VRAM_MAX: u64 = 3584 * MIB;

fn load() -> Option<Client> {
    let so = std::env::var("VICTORY_UMEM_SO").unwrap_or_default();
    // SAFETY: the calls below go through the library's own dispatcher and table.
    unsafe {
        let (dispatch, funcs) = match victory_gpu::unixgate::load("/tmp/libumem_unix.so") {
            Ok(l) => l,
            Err(e) => {
                tracing::warn!(error = %e, "umem: the renderer library did not load");
                return None;
            }
        };
        let c = Client {
            dispatch,
            funcs,
            // The limits every run set (`VICTORY_UMEM_MAX_ALLOC_MB` / `_MAX_TOTAL_MB`, removed).
            max_alloc: 8192 * MIB,
            max_total: 16384 * MIB,
        };
        let mut init = Call::default();
        // umem binds every title byte into sparse windows at `title address + bias` (its only mode since flatimpl;
        // umem `BIAS_REQUEST`), so a range of title addresses is one GPU range whatever buffer objects back it, and
        // shaders read title memory by address through the title window. Without it a buffer view over two buffer
        // objects was cut where the first ends (vk39: 1.26M views over 4 MiB cut); it cost nothing (vk51 16.3 fps
        // against vk34 16.0 fps, geometry.md, round 4).
        init.a[1] = TITLE_VRAM_MAX;
        let st = victory_gpu::unixgate::dispatch(c.dispatch, c.funcs, OP_INIT, (&raw mut init).cast());
        if st != 0 || init.ret != 0 {
            tracing::warn!(status = st, ret = init.ret, error = %last_error(&c), "umem: init failed");
            return None;
        }
        tracing::info!(%so, capture_replay = init.o[1], device_bias = %format!("{:#x}", init.o[0]), "umem: on (title GPU memory placed by umem by its attributes, VRAM title memory at most {} MiB)", TITLE_VRAM_MAX / MIB);
        std::thread::Builder::new().name("umem-summary".into()).spawn(summary).ok();
        super::cpuprobe::start();
        Some(c)
    }
}

/// The checked entry point for CPU reads of title memory by our own code (HLE): false when part
/// of `[at, at + len)` is VRAM or write-combined GTT (0.02-0.16 GB/s for the CPU), which the
/// caller should not read in place. Such reads are counted per caller, with a warning once per
/// caller per 5 s: "CPU read of VRAM: X MB by <caller>". True without umem (or with a unix
/// library that cannot tell: umem-unix).
pub(crate) fn cpu_read_ok(at: usize, len: usize, caller: &'static str) -> bool {
    super::cpuprobe::hle_read(at, len, caller);
    let Some(Some(c)) = CLIENT.get() else { return true };
    if call(c, OP_CPU_READ_SLOW, &[at as u64, len as u64]).ret != 1 {
        return true;
    }
    static SLOW: Mutex<Vec<(&'static str, u64, Option<std::time::Instant>)>> = Mutex::new(Vec::new());
    let mut v = SLOW.lock().unwrap_or_else(|e| e.into_inner());
    let i = v.iter().position(|e| e.0 == caller).unwrap_or_else(|| {
        v.push((caller, 0, None));
        v.len() - 1
    });
    let e = &mut v[i];
    e.1 += len as u64;
    let now = std::time::Instant::now();
    if e.2.is_none_or(|t| now.duration_since(t).as_secs() >= 5) {
        tracing::warn!("CPU read of VRAM: {:.1} MB by {caller} (VRAM/write-combined GTT reads at 0.02-0.16 GB/s)", e.1 as f64 / MIB as f64);
        e.1 = 0;
        e.2 = Some(now);
    }
    false
}

fn call(c: &Client, op: u32, a: &[u64]) -> Call {
    let mut call = Call::default();
    call.a[..a.len()].copy_from_slice(a);
    // SAFETY: the dispatcher of ntdll with the table the library exported; `call` outlives it.
    let st = unsafe { victory_gpu::unixgate::dispatch(c.dispatch, c.funcs, op, (&raw mut call).cast()) };
    if st != 0 {
        call.ret = -0x1000_0000 - i64::from(st);
    }
    call
}

fn last_error(c: &Client) -> String {
    let mut buf = [0u8; 256];
    call(c, OP_LAST_ERROR, &[buf.as_mut_ptr() as u64, 256]);
    String::from_utf8_lossy(&buf[..buf.iter().position(|&b| b == 0).unwrap_or(0)]).into_owned()
}

fn summary() {
    loop {
        std::thread::sleep(std::time::Duration::from_secs(5));
        let Some(Some(c)) = CLIENT.get() else { return };
        let s = call(c, OP_STATS, &[]);
        let kinds = ["vram", "gtt", "gtt-wc"];
        let per: Vec<String> = (0..3).map(|k| format!("{} {} blocks {} MB", kinds[k], BLOCKS[k].load(Ordering::Relaxed), BYTES[k].load(Ordering::Relaxed) / MIB)).collect();
        tracing::info!(
            "umem: {} | spills {} chunks {} (freed {}) | not taken {} ({} MB) partial decommits {} | errors {}",
            per.join(", "),
            s.o[0],
            s.o[1],
            s.o[2],
            SKIPPED.load(Ordering::Relaxed),
            SKIPPED_BYTES.load(Ordering::Relaxed) / MIB,
            PARTIAL.load(Ordering::Relaxed),
            ERRORS.load(Ordering::Relaxed),
        );
        if let Some(l) = super::memoutside::line() {
            tracing::info!("{l}");
        }
        if let Some(l) = super::xmem::card_line() {
            tracing::info!("{l}");
        }
        if let Some(p) = POOL.get().and_then(Option::as_ref) {
            // What umem holds in use beyond our commits is the pool's backing (window included).
            let used: u64 = (0..3).map(|k| call(c, OP_BUDGET, &[k]).o[3]).sum();
            let commits: u64 = BYTES.iter().map(|b| b.load(Ordering::Relaxed)).sum();
            tracing::info!(
                "umem pool: {} allocations {} MB, backed {} MB | views shown {} hidden {} | window pages {} | pool errors {}",
                p.allocations.load(Ordering::Relaxed),
                p.allocated.load(Ordering::Relaxed) / MIB,
                used.saturating_sub(commits) / MIB,
                POOL_SHOWN.load(Ordering::Relaxed),
                POOL_HIDDEN.load(Ordering::Relaxed),
                POOL_WINDOWED.load(Ordering::Relaxed),
                POOL_ERRORS.load(Ordering::Relaxed),
            );
            // Placement census (row 5a): MB of pool pages per set of view-space classes they were shown in.
            tracing::info!(
                "umem pool pages by view space (cached CPU views over VRAM/WC chunks {} MB): {}",
                POOL_CPU_OVER_SLOW.load(Ordering::Relaxed) >> 20,
                super::viewspace::line()
            );
        }
    }
}

/// Blocks and bytes umem holds now (xmem's `umem_backs_gpu_allocations` test; removed with the summaries in
/// f24af8d79 while the test still called it, so victory-hle's tests did not build).
#[cfg(test)]
pub(crate) fn totals() -> (u64, u64) {
    (BLOCKS.iter().map(|b| b.load(Ordering::Relaxed)).sum(), BYTES.iter().map(|b| b.load(Ordering::Relaxed)).sum())
}

/// The title's allocation `[at, at + len)` is committed (read-write when `readwrite`, else with the
/// host protection `host`): put a buffer object under it if its attributes say GPU memory.
/// Returns whether umem took it.
pub(crate) fn commit_range(attributes: u32, host: u32, readwrite: bool, at: usize, len: usize) -> bool {
    let Some(c) = client() else { return false };
    let len64 = len as u64;
    if len < 64 << 10 || !at.is_multiple_of(4096) || !len.is_multiple_of(4096) {
        return false;
    }
    // CPU-only attributes are not ours (the call tells: ret 1), but test the sizes first.
    let total: u64 = BYTES.iter().map(|b| b.load(Ordering::Relaxed)).sum();
    if len64 > c.max_alloc || total + len64 > c.max_total {
        SKIPPED.fetch_add(1, Ordering::Relaxed);
        SKIPPED_BYTES.fetch_add(len64, Ordering::Relaxed);
        tracing::warn!(at = format_args!("{at:#x}"), mb = len64 / MIB, total_mb = total / MIB, "umem: allocation left ordinary (over the limits)");
        // The GPU can't see memory left ordinary (shaders read 0 there by address): rule 32.
        crate::loud::fail("umem: title allocation left ordinary, over our limits (GPU can't see it)", || format!("at {at:#x} len {len:#x} attributes {attributes:#x} total {total:#x}, limits {:#x}/{:#x}", c.max_alloc, c.max_total));
        return false;
    }
    let prot = if readwrite {
        2
    } else {
        match host {
            0 | 1 => 0, // PAGE_NOACCESS
            2 => 1,     // PAGE_READONLY
            _ => 2,
        }
    };
    let r = call(c, OP_COMMIT_ATTR, &[u64::from(attributes), at as u64, len64, prot]);
    match r.ret {
        0 => {
            let kind = (r.o[1] as usize).min(2);
            BLOCKS[kind].fetch_add(1, Ordering::Relaxed);
            BYTES[kind].fetch_add(len64, Ordering::Relaxed);
            mine().insert(at, Mine { block: r.o[0], len, kind });
            victory_gpu::title_umem_mapped(at, len, true);
            // What the guards knew of the range is stale.
            victory_gpu::title_memory_remapped(at, len);
            true
        }
        1 => {
            super::memoutside::cpu_only(at, len);
            false
        }
        e => {
            ERRORS.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(at = format_args!("{at:#x}"), mb = len64 / MIB, ret = e, error = %last_error(c), "umem: commit failed, the allocation stays ordinary");
            false
        }
    }
}

/// A remap of the title's failed after the old pages were taken away: `[at, at + len)` is left
/// without pages (those of it mapped before the failure are mapped). Counted (`memoutside`) and
/// told to umem's timeline (`OP_UNVIEW` a2 bit 0; it unviews nothing).
pub(crate) fn remap_failed(at: usize, len: usize) {
    super::memoutside::remap_failed(len);
    let Some(Some(c)) = CLIENT.get() else { return };
    call(c, OP_UNVIEW, &[at as u64, len as u64, 1]);
}

/// Whether `at` lies in a block umem committed for the title (`commit_range`): the GPU sees it.
pub(crate) fn backs(at: usize) -> bool {
    mine().range(..=at).next_back().is_some_and(|(&s, b)| at < s + b.len)
}

/// The title frees (`release`) or decommits `[at, at + len)` (len 0: from `at` to the end of its
/// allocation). Called before Wine does it: a release gives the buffer object back, a decommit of
/// part of one only drops the mapping of that part.
/// Memory of ours the title's lists hand out and its shaders read at the same address
/// (`victory_gpu`'s upload arenas, committed read-write by the caller): GPU memory like the
/// title's cached GPU allocations (attributes 0x2004: GTT, host cached; the CPU writes it and the
/// card reads it). False: it stays ordinary memory.
pub(crate) fn commit_upload(at: usize, len: usize) -> bool {
    /// `XMemVirtualAlloc` attributes of cached GPU memory (`umem::Kind::from_xbox_attributes`).
    const GPU_CACHED: u32 = 0x2004;
    /// PAGE_READWRITE.
    const READWRITE: u32 = 4;
    commit_range(GPU_CACHED, READWRITE, true, at, len)
}

pub(crate) fn free_range(at: usize, len: usize, release: bool) {
    let Some(Some(c)) = CLIENT.get() else { return };
    let mut m = mine();
    if release {
        if let Some(b) = m.remove(&at) {
            drop(m);
            // Told first: after the release the address may be other memory's.
            victory_gpu::title_memory_unmapping(at, b.len);
            victory_gpu::title_umem_mapped(at, b.len, false);
            let r = call(c, OP_DECOMMIT, &[b.block]);
            if r.ret != 0 {
                ERRORS.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(at = format_args!("{at:#x}"), ret = r.ret, error = %last_error(c), "umem: decommit failed");
            }
            BLOCKS[b.kind].fetch_sub(1, Ordering::Relaxed);
            BYTES[b.kind].fetch_sub(b.len as u64, Ordering::Relaxed);
        }
        return;
    }
    // A decommit inside a block: the mapping of that part goes (Wine puts anonymous memory there).
    let hit = m.range(..=at).next_back().map(|(&s, b)| (s, b.len)).filter(|&(s, l)| at < s + l);
    if let Some((s, blen)) = hit {
        let end = if len == 0 { s + blen } else { (at + len).min(s + blen) };
        if len != 0 && at + len > s + blen {
            // Only the first block's part is unviewed; later blocks in the range stay mapped (rule 32).
            crate::loud::fail("umem: partial decommit past the end of its block (rest of the range not unviewed)", || format!("at {at:#x} len {len:#x}, block {s:#x}+{blen:#x}"));
        }
        drop(m);
        PARTIAL.fetch_add(1, Ordering::Relaxed);
        let r = call(c, OP_UNVIEW, &[at as u64, (end - at) as u64]);
        if r.ret != 0 {
            ERRORS.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Pool offsets (bytes) the page pool spans; its window reserves as much address space.
const POOL_SPACE: u64 = 64 << 30;

struct PagePool {
    id: u64,
    chunk: u64,
    window: usize,
    max: u64,
    /// Free ranges of offsets: start -> bytes.
    free: Mutex<BTreeMap<u64, u64>>,
    allocated: AtomicU64,
    allocations: AtomicU64,
}

static POOL: OnceLock<Option<PagePool>> = OnceLock::new();
static POOL_SHOWN: AtomicU64 = AtomicU64::new(0);
static POOL_HIDDEN: AtomicU64 = AtomicU64::new(0);
static POOL_WINDOWED: AtomicU64 = AtomicU64::new(0);
static POOL_ERRORS: AtomicU64 = AtomicU64::new(0);
/// Bytes of cached CPU views shown over pool chunks in VRAM or GTT write-combined (`pool_place_by_space`).
static POOL_CPU_OVER_SLOW: AtomicU64 = AtomicU64::new(0);

/// Whether the page pool is umem's: whenever umem is (`VICTORY_UMEM_POOL=1` was set by every run,
/// removed).
pub(crate) fn pool_enabled() -> bool {
    enabled()
}

fn page_pool() -> Option<&'static PagePool> {
    POOL.get_or_init(|| if pool_enabled() { client().and_then(create_pool) } else { None }).as_ref()
}

fn create_pool(c: &Client) -> Option<PagePool> {
    // 64 MiB, not the 4 it was: every buffer object of the device is in every submission's list
    // (RADV's global list, on with descriptor buffers), and the kernel walks it in each
    // vkQueueSubmit. The title's pool is three allocations (6,236 + 712 + 188 MB), so 4 MiB chunks
    // were 1,782 buffer objects and a submission cost 2.4 ms in the world (1.3 ms at the menu,
    // with nothing to draw), ~24 ms a present on the submission thread; with 64 MiB chunks (120)
    // it is 0.37 ms, ~5 ms a present, for 72 MB more held (cpu-perf-1 l3 against c1, 2026-11-28).
    // It also takes the pool far from the copy numbers' limit (4,095 chunks, audit U1).
    // 64 MiB chunks (cpu-perf-1 measured them; `VICTORY_UMEM_POOL_CHUNK_MB`, never set, removed).
    let chunk = 64 * MIB;
    // GTT cached; chunks first shown through a write-combined space go to VRAM ([`pool_show`]).
    // (`VICTORY_UMEM_POOL_KIND=vram|gttwc`, never used by a measured run, removed with the placement
    // switches, [`TITLE_VRAM_MAX`].)
    let kind = 1;
    let r = call(c, OP_POOL_CREATE, &[kind, POOL_SPACE, chunk]);
    if r.ret != 0 {
        tracing::warn!(ret = r.ret, error = %last_error(c), "umem: no page pool, the pages stay on sections");
        return None;
    }
    let window = reserve_window(POOL_SPACE as usize)?;
    tracing::info!(chunk_mb = chunk / MIB, window = format_args!("{window:#x}"), "umem: the page pool is umem's");
    Some(PagePool {
        id: r.o[0],
        chunk,
        window,
        // The limit every run set (`VICTORY_UMEM_POOL_MAX_MB`, removed).
        max: 16384 * MIB,
        free: Mutex::new(BTreeMap::from([(0, POOL_SPACE)])),
        allocated: AtomicU64::new(0),
        allocations: AtomicU64::new(0),
    })
}

/// Address space of ours for the pool's window, above the title's 40 bits where the host allows.
fn reserve_window(len: usize) -> Option<usize> {
    use windows_sys::Win32::System::Memory::{
        MEM_ADDRESS_REQUIREMENTS, MEM_EXTENDED_PARAMETER, MEM_RESERVE, MEM_RESERVE_PLACEHOLDER, MemExtendedParameterAddressRequirements,
        PAGE_NOACCESS, VirtualAlloc2,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut requirements = MEM_ADDRESS_REQUIREMENTS {
        LowestStartingAddress: (1usize << 41) as *mut c_void,
        HighestEndingAddress: 0x7fef_ffff_ffff_usize as *mut c_void,
        Alignment: 0,
    };
    let mut parameter = MEM_EXTENDED_PARAMETER::default();
    parameter.Anonymous1._bitfield = MemExtendedParameterAddressRequirements as u64;
    parameter.Anonymous2.Pointer = (&raw mut requirements).cast();
    // Under Wine umem maps over a plain reservation. On Windows a view can only take the place of
    // (part of) a placeholder, so the window is one.
    let kind = if super::xmem::on_wine() { MEM_RESERVE } else { MEM_RESERVE | MEM_RESERVE_PLACEHOLDER };
    // SAFETY: a plain reservation; the parameter outlives the call.
    let mut at = unsafe { VirtualAlloc2(GetCurrentProcess(), std::ptr::null(), len, kind, PAGE_NOACCESS, &mut parameter, 1) } as usize;
    if at == 0 {
        tracing::info!(error = %std::io::Error::last_os_error(), "umem: the pool's window not above 2^41, anywhere then");
        // SAFETY: as above.
        at = unsafe { VirtualAlloc2(GetCurrentProcess(), std::ptr::null(), len, kind, PAGE_NOACCESS, std::ptr::null_mut(), 0) } as usize;
    }
    if at == 0 {
        tracing::warn!(error = %std::io::Error::last_os_error(), "umem: no address space for the page pool's window");
        return None;
    }
    Some(at)
}

/// Pool offsets for an allocation of `bytes` of pages: a range of whole chunks no other
/// allocation has. `None`: the allocation stays on its section (no pool, over the limit, full).
pub(crate) fn pool_alloc(bytes: usize) -> Option<u64> {
    let p = page_pool()?;
    let len = (bytes as u64).div_ceil(p.chunk) * p.chunk;
    let mut free = p.free.lock().unwrap_or_else(|e| e.into_inner());
    if p.allocated.load(Ordering::Relaxed) + len > p.max {
        tracing::warn!(
            mb = len / MIB,
            allocated_mb = p.allocated.load(Ordering::Relaxed) / MIB,
            "umem: physical pages left on a section (over VICTORY_UMEM_POOL_MAX_MB)"
        );
        return None;
    }
    let Some((&start, &have)) = free.iter().find(|&(_, &have)| have >= len) else {
        tracing::warn!(mb = len / MIB, "umem: physical pages left on a section (no pool offsets left)");
        return None;
    };
    free.remove(&start);
    if have > len {
        free.insert(start + len, have - len);
    }
    p.allocated.fetch_add(len, Ordering::Relaxed);
    super::viewspace::allocated(start, len);
    let n = p.allocations.fetch_add(1, Ordering::Relaxed) + 1;
    if n <= 64 {
        tracing::info!(mb = len / MIB, offset_mb = start / MIB, allocations = n, "umem: physical pages in the pool");
    }
    Some(start)
}

/// The allocation at pool offset `start` (`bytes` of pages) is gone: no page of it is the title's
/// nor mapped where the title sees it. Its buffer objects go (the window's views of them too) and
/// its offsets are free again.
pub(crate) fn pool_free(start: u64, bytes: usize) {
    let (Some(p), Some(Some(c))) = (POOL.get().and_then(Option::as_ref), CLIENT.get()) else { return };
    let len = (bytes as u64).div_ceil(p.chunk) * p.chunk;
    let r = call(c, OP_POOL_RELEASE, &[p.id, start, len]);
    if r.ret != 0 {
        POOL_ERRORS.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(ret = r.ret, error = %last_error(c), "umem: pool release failed (the offsets stay taken)");
        return;
    }
    let mut free = p.free.lock().unwrap_or_else(|e| e.into_inner());
    p.allocated.fetch_sub(len, Ordering::Relaxed);
    p.allocations.fetch_sub(1, Ordering::Relaxed);
    let (mut s, mut l) = (start, len);
    if let Some((&ps, &pl)) = free.range(..s).next_back()
        && ps + pl == s
    {
        free.remove(&ps);
        (s, l) = (ps, pl + l);
    }
    if let Some(nl) = free.remove(&(start + len)) {
        l += nl;
    }
    free.insert(s, l);
}

/// Pool bytes `[offset, offset + len)` shown at `at`, over what is mapped there. False if umem
/// refused.
pub(crate) fn pool_show(offset: u64, len: usize, at: usize) -> bool {
    pool_view(offset, len, at, false, false)
}

/// [`pool_show`] for the GPU alone: umem binds the pages at `at` and maps nothing for the CPU (a view in
/// one of the title's GPU-only spaces, xmem `gpu_only_space`).
pub(crate) fn pool_show_gpu_only(offset: u64, len: usize, at: usize) -> bool {
    pool_view(offset, len, at, false, true)
}

/// [`pool_show`]; `own`: `at` is in our window ([`pool_window`]), never a title address, so umem does
/// not take a view there past the title window for a rule-32 error (umem `host_range`).
fn pool_view(offset: u64, len: usize, at: usize, own: bool, gpu_only: bool) -> bool {
    let (Some(p), Some(Some(c))) = (POOL.get().and_then(Option::as_ref), CLIENT.get()) else { return false };
    let class = super::viewspace::class_at(at);
    // Placed by space (was `VICTORY_UMEM_POOL_PLACE=space`, row 5a; the default since the merge of test-1129b,
    // [`TITLE_VRAM_MAX`] says why): a chunk first shown through a write-combined space is backed in VRAM
    // (spilling to GTT write-combined); every other chunk keeps the pool's kind. Why write-combined only: on x86 a page is not
    // mapped write-combined and cached at once (the console's CPU is x86 too), so a page the title shows
    // write-combined has no cached CPU view, and the title does not read it (uncached reads are slow there too).
    // A GPU-only view proves nothing: the census (placement b1) found 5.0 of the 6.2 GB pool allocation shown
    // GPU-only AND through the cached CPU spaces (0x4, 0x2004), and the 768 MB allocation shown only write-combined.
    let want = if class & super::viewspace::WRITE_COMBINED != 0 { 1 } else { 0 };
    let flags = u64::from(own) | if gpu_only { codes::POOL_VIEW_GPU_ONLY } else { 0 };
    let r = call(c, OP_POOL_VIEW, &[p.id, offset, len as u64, at as u64, want, flags]);
    if r.ret == 0 && class & (super::viewspace::CPU_CACHED | super::viewspace::BOTH_CACHED) != 0 {
        // A cached CPU view over a chunk in VRAM or write-combined GTT: the title's CPU reads there are
        // 0.02-0.16 GB/s. Counted and logged in the summary (rule 5).
        let k = call(c, OP_POOL_KIND, &[p.id, offset]).ret;
        if k == 0 || k == 2 {
            POOL_CPU_OVER_SLOW.fetch_add(len as u64, Ordering::Relaxed);
        }
    }
    if r.ret != 0 {
        POOL_ERRORS.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(at = format_args!("{at:#x}"), offset, len, ret = r.ret, error = %last_error(c), "umem: pool view failed");
        return false;
    }
    POOL_SHOWN.fetch_add(1, Ordering::Relaxed);
    true
}

/// `[at, at + len)` shows pool pages no more (before Wine unmaps the view there): an
/// inaccessible reservation, as Wine leaves it.
pub(crate) fn pool_hide(at: usize, len: usize) {
    let Some(Some(c)) = CLIENT.get() else { return };
    let r = call(c, OP_UNVIEW, &[at as u64, len as u64]);
    if r.ret != 0 {
        POOL_ERRORS.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(at = format_args!("{at:#x}"), len, ret = r.ret, error = %last_error(c), "umem: pool unview failed");
    }
    POOL_HIDDEN.fetch_add(1, Ordering::Relaxed);
}

/// Card memory at `[at, at + len)` (`VICTORY_CARD_PART`, xmem/cardpart.rs), which is one placeholder of
/// ours handed to umem: Ok((milliseconds the driver's allocation took, memory type)), or why not (the range is
/// a placeholder again unless the text says otherwise).
pub(crate) fn card_place(at: usize, len: usize) -> Result<(u64, u64), String> {
    let Some(c) = client() else { return Err("umem is not on".into()) };
    let r = call(c, OP_CARD_PLACE, &[at as u64, len as u64]);
    if r.ret != 0 {
        return Err(format!("{} (ret {})", last_error(c), r.ret));
    }
    Ok((r.o[0], r.o[1]))
}

/// Whether pool offset `offset` is backed by umem (`OP_POOL_KIND`): an unbacked page was never shown nor
/// written, and reads zeros.
pub(crate) fn pool_backed(offset: u64) -> bool {
    let (Some(p), Some(Some(c))) = (POOL.get().and_then(Option::as_ref), CLIENT.get()) else { return true };
    call(c, OP_POOL_KIND, &[p.id, offset]).ret >= 0
}

/// Where our own writes reach pool bytes `[offset, offset + len)` (offset 64 KiB aligned): the
/// window, which shows them from now on. `missing(page)` says whether the window does not show
/// the 64 KiB page yet (page numbers count from pool offset 0), `mark(page)` that it does now.
/// `None` if umem refused.
pub(crate) fn pool_window(offset: u64, len: usize, missing: impl Fn(u64) -> bool, mark: impl Fn(u64)) -> Option<usize> {
    const PAGE: u64 = 64 << 10;
    let p = POOL.get().and_then(Option::as_ref)?;
    let (first, end) = (offset / PAGE, (offset + len as u64).div_ceil(PAGE));
    let mut page = first;
    while page < end {
        if !missing(page) {
            page += 1;
            continue;
        }
        let run = (page..end).take_while(|&q| missing(q)).count() as u64;
        if run == 0 {
            continue; // shown by another thread meanwhile
        }
        if !pool_view(page * PAGE, (run * PAGE) as usize, p.window + (page * PAGE) as usize, true, false) {
            return None;
        }
        POOL_WINDOWED.fetch_add(run, Ordering::Relaxed);
        super::viewspace::windowed(page, run);
        for q in page..page + run {
            mark(q);
        }
        page += run;
    }
    Some(p.window + offset as usize)
}

