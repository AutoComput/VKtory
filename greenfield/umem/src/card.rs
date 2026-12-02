//! Card chunks: CPU-mappable VRAM (DEVICE_LOCAL | HOST_VISIBLE | HOST_COHERENT, the whole VRAM heap on an
//! RTX 5070 Ti with Resizable BAR) that is the only copy of a range of title memory. The driver's CPU mapping
//! of the memory lies at the title's own address, and the memory is bound into the title window at that
//! address, so the title's CPU and the GPU write the same bytes: no guard, no copy, no carry.
//!
//! Placement ([`Memory::card_place`]): the caller hands over a range that is one placeholder of its own. The
//! placeholder is released, every other free region big enough for the mapping is reserved, the memory is
//! allocated (the driver chooses the mapping's address at `vkAllocateMemory`; measured on driver 621.40: it
//! probes random addresses between 1 and 3 TB, then falls back to the lowest free region that fits, which the
//! reservations leave to the released placeholder alone; that search spins the calling thread 15-30 s), the
//! reservations go, and the mapping is checked to be exactly at the range. Allocations of 10 MiB and less come
//! from a driver arena whose address does not move: they cannot be placed. Any failure puts the placeholder
//! back and the caller keeps its own memory there.
//!
//! What the rest of umem does with a card chunk: its mapping is a GPU-only one in the bookkeeping (nothing of
//! umem's is mapped for the CPU there; the driver's mapping is), of kind VRAM, so `cpu_read_ok` refuses it and
//! counts the read. No copy is made of it (`shadow::block_at`), and no view, commit or unview may touch its
//! range ([`refuse`]). It lives until the process ends.
//!
//! Measured CPU rates of that memory: writes 2.7 GB/s (write-combined), reads 26 MB/s. CPU stores to it are
//! made visible to GPU work submitted after them by an `sfence` on the storing thread (the PE side's
//! submission hand-over).
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, Release}};

use ash::vk;

use crate::{BlockState, Error, Kind, Memory, Result};

/// Card ranges at most.
const MAX: usize = 8;
/// Card ranges: start and end, published in order (`COUNT` last), never removed.
static RANGES: [AtomicU64; 2 * MAX] = [const { AtomicU64::new(0) }; 2 * MAX];
static COUNT: AtomicUsize = AtomicUsize::new(0);

/// The card ranges placed so far: (start, end).
pub fn ranges() -> Vec<(u64, u64)> {
    let n = COUNT.load(Acquire).min(MAX);
    (0..n).map(|i| (RANGES[2 * i].load(Relaxed), RANGES[2 * i + 1].load(Relaxed))).collect()
}

/// Whether any byte of `[at, at + len)` is card memory. Lock-free.
#[inline]
pub fn overlaps(at: u64, len: u64) -> bool {
    let n = COUNT.load(Acquire);
    if n == 0 {
        return false;
    }
    let end = at.saturating_add(len.max(1));
    (0..n.min(MAX)).any(|i| RANGES[2 * i].load(Relaxed) < end && at < RANGES[2 * i + 1].load(Relaxed))
}

/// The parts of `[at, at + len)` that are not card memory, in order.
pub fn outside(at: u64, len: u64) -> Vec<(u64, u64)> {
    if !overlaps(at, len) {
        return vec![(at, len)];
    }
    let mut r = ranges();
    r.sort_unstable();
    let (mut s, end) = (at, at.saturating_add(len));
    let mut out = Vec::new();
    for (cs, ce) in r {
        if ce <= s || cs >= end {
            continue;
        }
        if cs > s {
            out.push((s, cs - s));
        }
        s = s.max(ce);
    }
    if s < end {
        out.push((s, end - s));
    }
    out
}

/// Refuses an operation on a range that holds card memory (a view, commit or unview there would replace the
/// only copy of those bytes): rule 32, loud.
pub(crate) fn refuse(at: usize, len: u64) -> Result<()> {
    if overlaps(at as u64, len) {
        crate::loud::fail("umem: a mapping operation over card memory (refused; the card chunk stays)", || format!("{at:#x}+{len:#x}"));
        return Err(Error::Invalid("range holds card memory"));
    }
    Ok(())
}

fn publish(at: u64, end: u64) -> bool {
    let i = COUNT.load(Acquire);
    if i >= MAX {
        return false;
    }
    RANGES[2 * i].store(at, Relaxed);
    RANGES[2 * i + 1].store(end, Relaxed);
    COUNT.store(i + 1, Release);
    true
}

/// A placed card chunk.
pub struct Placed {
    /// Milliseconds `vkAllocateMemory` took (the driver's search for a place).
    pub alloc_ms: f64,
    /// The memory type.
    pub ty: u32,
}

impl Memory {
    /// The memory type of card chunks: host-visible, coherent, not cached VRAM of the largest VRAM heap.
    fn card_type(&self) -> Option<u32> {
        let want = vk::MemoryPropertyFlags::DEVICE_LOCAL | vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        // SAFETY: the instance and the physical device are live.
        let mp = unsafe { self.instance.get_physical_device_memory_properties(self.pdev) };
        (0..mp.memory_type_count)
            .filter(|&i| {
                let t = mp.memory_types[i as usize];
                t.property_flags.contains(want)
                    && !t.property_flags.contains(vk::MemoryPropertyFlags::HOST_CACHED)
                    && mp.memory_heaps[t.heap_index as usize].flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL)
            })
            .max_by_key(|&i| mp.memory_heaps[mp.memory_types[i as usize].heap_index as usize].size)
    }

    /// Places a card chunk at `[at, at + len)`, which must be one placeholder of the caller's (a whole one:
    /// cut out of a bigger one first). On success the range is the driver's mapping of card memory, zeroed,
    /// bound into the title window at `at`, and in [`ranges`]. On failure the range is a placeholder again
    /// (the error says what failed); if even that fails the error says so too, and the range is free address
    /// space.
    pub fn card_place(&self, at: usize, len: u64) -> Result<Placed> {
        Self::check_range(at, len)?;
        if len % (64 << 10) != 0 || at % (64 << 10) != 0 {
            return Err(Error::Invalid("card chunks are whole 64 KiB pages"));
        }
        if overlaps(at as u64, len) {
            return Err(Error::Invalid("card memory there already"));
        }
        let ty = self.card_type().ok_or(Error::NoMemoryType(Kind::Vram))?;
        let t0 = std::time::Instant::now();
        // SAFETY: the caller hands over `[at, at + len)` as its own placeholder.
        let memory = unsafe { steer::allocate_at(&self.device, at, len, ty) }?;
        let alloc_ms = t0.elapsed().as_secs_f64() * 1e3;
        let undo = |e: Error| {
            // SAFETY: the memory is this call's and unused; freeing it unmaps it.
            unsafe { self.device.free_memory(memory, None) };
            // SAFETY: the range was the caller's placeholder before this call.
            match unsafe { steer::placeholder_again(at, len) } {
                Ok(()) => e,
                Err(p) => Error::Setup(format!("{e}; and the placeholder could not be made again: {p}")),
            }
        };
        // SAFETY: the memory is host-visible and not mapped yet.
        let ptr = match unsafe { self.device.map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty()) } {
            Ok(p) => p as usize,
            Err(e) => return Err(undo(e.into())),
        };
        if ptr != at {
            return Err(undo(Error::Setup(format!("the driver mapped the card memory at {ptr:#x}, not at {at:#x} (allocate took {alloc_ms:.0} ms)"))));
        }
        // SAFETY: `len` bytes of the mapping just made; write-combined, so plain stores and a store fence.
        unsafe { std::ptr::write_bytes(at as *mut u8, 0, len as usize) };
        store_fence();
        let buffer = match self.card_buffer(memory, len) {
            Ok(b) => b,
            Err(e) => return Err(undo(e)),
        };
        // SAFETY: the buffer was made with SHADER_DEVICE_ADDRESS over the memory, which has the address flag.
        let da = unsafe { self.device.get_buffer_device_address(&vk::BufferDeviceAddressInfo::default().buffer(buffer)) };
        let _send = self.send_after();
        let mut st = self.lock_state();
        let raw = crate::RawChunk { memory, buffer, fd: 0 as crate::os::Fd, device_address: da };
        let chunk = self.enter_chunk(&mut st, Kind::Vram, len, true, raw);
        if let Some(c) = st.chunks.get_mut(&chunk) {
            c.card = at;
            let _ = c.free.alloc(len, crate::lookup::PAGE);
        }
        self.used[Kind::Vram.index()].fetch_add(len, Relaxed);
        let block = st.next_block;
        st.next_block += 1;
        st.blocks.insert(block, BlockState { kind: Kind::Vram, extents: vec![crate::ExtentState { block_off: 0, len, chunk, chunk_off: 0 }], mappings: Default::default() });
        // Bound for the GPU; the CPU mapping is the driver's (nothing of umem's is mapped there). The memory
        // stays the range's whatever happens here: the placeholder is gone.
        if let Err(e) = self.insert_mapping(&mut st, at, len, block, chunk, 0, true, false) {
            crate::loud::fail("umem card: the card memory is mapped but its binding failed (the GPU does not see it)", || format!("{at:#x}+{len:#x}: {e}"));
        }
        drop(st);
        if !publish(at as u64, at as u64 + len) {
            crate::loud::fail("umem: more card ranges than the registry holds (this one is not told to vkback)", || format!("{at:#x}+{len:#x}"));
        }
        self.log(&format!("umem card: {at:#x}+{len:#x} ({} MiB) is CPU-mappable VRAM (memory type {ty}) mapped at its own address, bound into the title window; allocate took {alloc_ms:.0} ms", len >> 20));
        Ok(Placed { alloc_ms, ty })
    }

    /// A buffer over the whole card memory (the chunk's own buffer, as every chunk has).
    fn card_buffer(&self, memory: vk::DeviceMemory, len: u64) -> Result<vk::Buffer> {
        use vk::BufferUsageFlags as U;
        // SAFETY: the device is live.
        let buffer = unsafe {
            self.device.create_buffer(&vk::BufferCreateInfo::default().size(len)
                .usage(U::TRANSFER_SRC | U::TRANSFER_DST | U::SHADER_DEVICE_ADDRESS | U::STORAGE_BUFFER | U::UNIFORM_BUFFER
                    | U::VERTEX_BUFFER | U::INDEX_BUFFER | U::INDIRECT_BUFFER | U::STORAGE_TEXEL_BUFFER | U::UNIFORM_TEXEL_BUFFER), None)
        }?;
        // SAFETY: `buffer` is fresh and unbound; the memory is the card chunk's.
        if let Err(e) = unsafe { self.device.bind_buffer_memory(buffer, memory, 0) } {
            // SAFETY: never used.
            unsafe { self.device.destroy_buffer(buffer, None) };
            return Err(e.into());
        }
        Ok(buffer)
    }

    /// Reads `out.len()` bytes of card memory at `at` through its CPU mapping (`read_backing` for a card
    /// chunk): 26 MB/s. `card` is the chunk's CPU address, `off` the offset of `at` in it.
    pub(crate) fn card_read(card: usize, off: u64, out: &mut [u8]) {
        // SAFETY: the chunk's mapping holds `off + out.len()` bytes (the caller found them in one mapping).
        unsafe { std::ptr::copy_nonoverlapping((card + off as usize) as *const u8, out.as_mut_ptr(), out.len()) };
    }
}

/// Makes the stores before it (write-combined ones included) visible before what follows.
pub fn store_fence() {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: `sfence` has no operands and no preconditions.
    unsafe {
        std::arch::x86_64::_mm_sfence()
    };
    #[cfg(not(target_arch = "x86_64"))]
    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
}

#[cfg(windows)]
mod steer {
    use std::ffi::c_void;

    use ash::vk;
    use windows_sys::Win32::System::Memory::{
        MEMORY_BASIC_INFORMATION, MEM_FREE, MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_RESERVE, MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS,
        VirtualAlloc, VirtualAlloc2, VirtualFree, VirtualQuery,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    use crate::{Error, Result};

    const GRAIN: usize = 64 << 10;
    /// `MEM_COALESCE_PLACEHOLDERS` (not in windows-sys).
    const MEM_COALESCE_PLACEHOLDERS: u32 = 1;
    /// The top of the user address space looked at.
    const TOP: usize = 0x7fff_ffff_0000;

    fn query(at: usize) -> MEMORY_BASIC_INFORMATION {
        // SAFETY: plain data, filled by the query.
        let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a query into a local of the right size.
        unsafe { VirtualQuery(at as *const c_void, &mut m, size_of::<MEMORY_BASIC_INFORMATION>()) };
        m
    }

    fn os(what: &str, at: usize, len: usize) -> Error {
        Error::Setup(format!("{what} at {at:#x}+{len:#x}: {}", std::io::Error::last_os_error()))
    }

    /// Reserves every free region of the address space that could take `len` bytes, except `[at, at + len)`
    /// (the parts of the region holding it beside it are reserved whatever their size). Returns the
    /// reservations.
    fn hold_all_but(at: usize, len: usize) -> Vec<usize> {
        let mut held = Vec::new();
        let mut p = GRAIN;
        while p < TOP {
            let m = query(p);
            let (base, size) = (m.BaseAddress as usize, m.RegionSize);
            if size == 0 {
                break;
            }
            if m.State == MEM_FREE {
                let (s, e) = (base.next_multiple_of(GRAIN), (base + size).min(TOP) / GRAIN * GRAIN);
                let pieces: Vec<(usize, usize)> = if s <= at && at + len <= e {
                    vec![(s, at), (at + len, e)]
                } else if e > s && e - s >= len {
                    vec![(s, e)]
                } else {
                    vec![]
                };
                for (a, b) in pieces.into_iter().filter(|(a, b)| b > a) {
                    // SAFETY: free address space, reserved without access and released again by the caller.
                    let r = unsafe { VirtualAlloc(a as *const c_void, b - a, MEM_RESERVE, PAGE_NOACCESS) };
                    if !r.is_null() {
                        held.push(r as usize);
                    }
                }
            }
            p = base + size;
        }
        held
    }

    /// Allocates `len` bytes of memory type `ty` with its CPU mapping at `at`, which is a whole placeholder
    /// of the caller's: released, the mapping steered into it (see the module head). On failure the
    /// placeholder is there again (or the error says it is not).
    ///
    /// # Safety
    ///
    /// `[at, at + len)` must be one placeholder the caller owns and nothing uses during the call.
    pub(super) unsafe fn allocate_at(device: &ash::Device, at: usize, len: u64, ty: u32) -> Result<vk::DeviceMemory> {
        let n = len as usize;
        // Several whole placeholders (pieces split apart) joined into one first (fails harmlessly when the
        // range is not exactly whole placeholders).
        // SAFETY: the caller's placeholders.
        unsafe { VirtualFree(at as *mut c_void, n, MEM_RELEASE | MEM_COALESCE_PLACEHOLDERS) };
        let m = query(at);
        if m.BaseAddress as usize != at || m.RegionSize < n || m.State != MEM_RESERVE {
            return Err(Error::Setup(format!("{at:#x}+{n:#x} is not a placeholder (state {:#x}, region {:#x}+{:#x})", m.State, m.BaseAddress as usize, m.RegionSize)));
        }
        // Cut out of a bigger placeholder (fails harmlessly when it is the whole of one), then released.
        // SAFETY: the caller's placeholder.
        unsafe { VirtualFree(at as *mut c_void, n, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) };
        let m = query(at);
        if m.AllocationBase as usize != at || m.RegionSize != n {
            return Err(Error::Setup(format!("{at:#x}+{n:#x}: the placeholder is not that range alone (allocation {:#x}, region {:#x})", m.AllocationBase as usize, m.RegionSize)));
        }
        // SAFETY: as above: the placeholder that is exactly the range.
        if unsafe { VirtualFree(at as *mut c_void, 0, MEM_RELEASE) } == 0 {
            return Err(os("releasing the placeholder", at, n));
        }
        let held = hold_all_but(at, n);
        let mut flags = vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        // SAFETY: the device is live; the memory is the caller's until freed.
        let memory = unsafe { device.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(len).memory_type_index(ty).push_next(&mut flags), None) };
        for h in held {
            // SAFETY: our own reservations, made above.
            unsafe { VirtualFree(h as *mut c_void, 0, MEM_RELEASE) };
        }
        match memory {
            Ok(m) => Ok(m),
            Err(e) => {
                // SAFETY: the range was the caller's placeholder.
                let again = unsafe { placeholder_again(at, len) };
                Err(match again {
                    Ok(()) => e.into(),
                    Err(p) => Error::Setup(format!("vkAllocateMemory: {e}; and the placeholder could not be made again: {p}")),
                })
            }
        }
    }

    /// Makes `[at, at + len)` a placeholder again (after a failed placement), tried for a while: another
    /// thread's allocation may sit there for a moment.
    ///
    /// # Safety
    ///
    /// The range must be the caller's (it was its placeholder).
    pub(super) unsafe fn placeholder_again(at: usize, len: u64) -> std::result::Result<(), String> {
        for _ in 0..200 {
            // SAFETY: reserves free address space; fails while anything holds part of it.
            let p = unsafe {
                VirtualAlloc2(GetCurrentProcess(), at as *const c_void, len as usize, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, std::ptr::null_mut(), 0)
            };
            if p as usize == at {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let m = query(at);
        Err(format!("{at:#x}+{len:#x} taken (allocation {:#x}, state {:#x}, type {:#x})", m.AllocationBase as usize, m.State, m.Type))
    }
}

#[cfg(not(windows))]
mod steer {
    use ash::vk;

    use crate::{Error, Result};

    /// Card chunks are placed on Windows only (the driver's mapping steered into a released placeholder).
    ///
    /// # Safety
    ///
    /// None needed: it does nothing.
    pub(super) unsafe fn allocate_at(_: &ash::Device, _: usize, _: u64, _: u32) -> Result<vk::DeviceMemory> {
        Err(Error::Setup("card chunks are placed on Windows only".into()))
    }

    /// # Safety
    ///
    /// None needed: it does nothing.
    pub(super) unsafe fn placeholder_again(_: usize, _: u64) -> std::result::Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_outside_card_ranges() {
        assert!(publish(0x10_0000, 0x20_0000));
        assert!(overlaps(0x1f_ffff, 1));
        assert!(!overlaps(0x20_0000, 0x1000));
        assert_eq!(outside(0x8_0000, 0x10_0000), vec![(0x8_0000, 0x8_0000)]);
        assert_eq!(outside(0x18_0000, 0x10_0000), vec![(0x20_0000, 0x8_0000)]);
        assert_eq!(outside(0x8_0000, 0x20_0000), vec![(0x8_0000, 0x8_0000), (0x20_0000, 0x8_0000)]);
        assert!(outside(0x12_0000, 0x1000).is_empty());
        assert_eq!(outside(0x30_0000, 0x1000), vec![(0x30_0000, 0x1000)]);
    }
}
