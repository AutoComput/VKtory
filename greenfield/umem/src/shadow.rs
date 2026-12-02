//! VRAM copies of title pages the GPU only reads.
//!
//! Where title memory is imported host memory (Windows), a shader read of it costs 90 to 200
//! times a read of VRAM (docs/windows-nvidia.md, "Shader reads from imported host memory"). So a
//! caller that keeps a 64 KiB block of title memory read-only for the CPU, at every address it
//! is shown at, and knows that the GPU does not write it, has the block copied to VRAM and bound
//! in the title window in place of its host pages ([`Memory::shadow_promote`]). Before the block
//! is written it is bound back ([`Memory::shadow_demote`]). The host pages hold the block's
//! contents throughout: the copy is equal to them for as long as it is bound, so nothing is
//! copied back, and what reaches the block through its chunk (not the window) reads the same.
//!
//! A block is a chunk's 64 KiB (`BLOCK`), whatever addresses show it. umem lets go of a copy by
//! itself when the block is shown at one more address (that view is not read-only), when the
//! last address showing it goes, and when its chunk range is freed.
//!
//! Order: the binds go through `queue_bind` like every other, so GPU work submitted before reads
//! the block where it was and work after reads it where it is; both hold the same bytes. A copy's
//! slot is used again only once the flush that unbound it ran (`Shadow::resting`).
//!
//! Owned copies ([`Memory::shadow_own`], vkback `VKB_VRAM_COPY=6`): the slabs are VRAM the CPU
//! writes through a mapping, so a block is copied in and made equal to its host pages by the CPU,
//! 64 bytes at a time where they changed (`shadowcarry`), and the GPU may write the copy too.

use crate::{bindable, Memory, State, WIN_SHIFT};
use ash::vk;
use std::collections::{HashMap, VecDeque};

/// The unit copied and bound.
pub(crate) const BLOCK: u64 = 64 << 10;
/// VRAM is taken in pieces of this size.
pub(crate) const SLAB: u64 = 64 << 20;
pub(crate) const SLOTS: u32 = (SLAB / BLOCK) as u32;
/// Blocks copied in one submit (the state lock is held through the copy).
const BATCH: usize = 512;

/// Why a block takes no copy ([`Memory::shadow_why_not`]), by index.
pub const WHY_NOT: [&str; 10] = [
    "copyable",
    "shows a copy",
    "no mapping",
    "a mapping starts inside the block",
    "card memory",
    "mapping smaller than a block",
    "block runs past its mapping",
    "chunk offset not 64 KiB aligned",
    "not bindable",
    "shown at another address not whole or not aligned",
];

/// The mapping that shows a block ([`Memory::shadow_why_not`]): its title address and length, the
/// umem block (allocation) it maps, the chunk's kind, the block's chunk offset, whether the CPU
/// sees it.
#[derive(Clone, Copy, Debug)]
pub struct BlockPlace {
    pub map: usize,
    pub len: u64,
    pub block: u64,
    pub kind: Option<crate::Kind>,
    pub chunk_off: u64,
    pub cpu: bool,
}

/// `UMEM_SHADOW_MB` (tune, read once): the VRAM the copies may take, in MiB. Default 4096 where
/// title memory is host memory (Windows), else 0 (no copies).
pub(crate) fn limit() -> u64 {
    static L: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *L.get_or_init(|| {
        let default = if cfg!(windows) { 4096 } else { 0 };
        std::env::var("UMEM_SHADOW_MB").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default) << 20
    })
}

pub(crate) struct Slab {
    pub(crate) memory: vk::DeviceMemory,
    pub(crate) buffer: vk::Buffer,
    pub(crate) free: Vec<u32>,
    /// Owned slabs: where the CPU writes the slab (mapped once), else 0.
    pub(crate) ptr: usize,
    /// Owned slabs: one hash per 64-byte chunk of each slot (`shadowcarry::PER_BLOCK` a slot).
    pub(crate) hashes: Vec<u32>,
}

pub(crate) struct Entry {
    pub(crate) slab: u32,
    pub(crate) slot: u32,
    /// The title addresses the copy is bound at.
    pub(crate) at: Vec<usize>,
}

#[derive(Default)]
pub(crate) struct Shadow {
    pub(crate) slabs: Vec<Slab>,
    /// Chunk and chunk offset of a block -> its copy.
    pub(crate) blocks: HashMap<(u32, u64), Entry>,
    /// Slots let go: (the bind flush that unbinds them, slab, slot), in flush order.
    resting: VecDeque<(u64, u32, u32)>,
    /// The VRAM memory type the title window takes (looked for once).
    ty: Option<Option<u32>>,
    cmd: Option<(vk::CommandPool, vk::CommandBuffer, vk::Fence)>,
    /// [`Memory::shadow_own`]: the host-visible VRAM type new slabs take (None: plain slabs).
    pub(crate) owned: Option<u32>,
    /// Carries working on slabs and home views without the state lock (`shadowcarry`): no resting
    /// slot is used again and no buried chunk is freed meanwhile.
    pub(crate) carrying: u32,
}

/// The chunk block shown at title address `a` (a block's start, in a window), if a whole block is.
pub(crate) fn block_at(st: &State, a: usize) -> Option<(u32, u64)> {
    let (&ms, m) = st.maps.range(..=a).next_back()?;
    if a + BLOCK as usize > ms + m.len as usize { return None; }
    let off = m.chunk_off + (a - ms) as u64;
    // Card memory is the only copy of its bytes (`card`): never copied.
    if st.chunks.get(&m.chunk).is_some_and(|c| c.card != 0) { return None; }
    (a as u64 % BLOCK == 0 && off % BLOCK == 0 && bindable(a as u64 >> WIN_SHIFT)).then_some((m.chunk, off))
}

impl Memory {
    /// A free slot, from a slab there is or a new one within the limit.
    unsafe fn shadow_slot(&self, st: &mut State) -> Option<(u32, u32)> {
        if !st.shadow.resting.is_empty() && st.shadow.carrying == 0 {
            let done = self.flushes_done();
            while st.shadow.resting.front().is_some_and(|r| r.0 <= done) {
                let (_, slab, slot) = st.shadow.resting.pop_front().unwrap();
                st.shadow.slabs[slab as usize].free.push(slot);
            }
        }
        if let Some(i) = st.shadow.slabs.iter().position(|s| !s.free.is_empty()) {
            return Some((i as u32, st.shadow.slabs[i].free.pop().unwrap()));
        }
        if (st.shadow.slabs.len() as u64 + 1) * SLAB > limit() { return None; }
        if let Some(ty) = st.shadow.owned {
            let s = self.owned_slab(ty)?;
            st.shadow.slabs.push(s);
            let n = st.shadow.slabs.len() - 1;
            return Some((n as u32, st.shadow.slabs[n].free.pop().unwrap()));
        }
        let ty = match st.shadow.ty {
            Some(t) => t,
            None => {
                // VRAM the CPU does not see, of a type the title window takes.
                let w = self.window(st, 0).ok()?;
                // SAFETY: the device, the instance and the physical device are live; `w.buffer` is a buffer of this device.
                let bits = unsafe { self.device.get_buffer_memory_requirements(w.buffer) }.memory_type_bits;
                // SAFETY: as above.
                let mp = unsafe { self.instance.get_physical_device_memory_properties(self.pdev) };
                let t = (0..mp.memory_type_count).find(|&i| bits & (1 << i) != 0
                    && mp.memory_types[i as usize].property_flags == vk::MemoryPropertyFlags::DEVICE_LOCAL);
                if t.is_none() { self.log("umem shadow: no VRAM type binds into the title window; no copies"); }
                st.shadow.ty = Some(t);
                t
            }
        }?;
        // SAFETY: the device is live; the memory and the buffer are created here, bound once, and freed on every failure path before anything else sees them.
        let memory = unsafe { self.device.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(SLAB).memory_type_index(ty), None) }.ok()?;
        // SAFETY: as above.
        let buffer = match unsafe { self.device.create_buffer(&vk::BufferCreateInfo::default().size(SLAB)
            .usage(vk::BufferUsageFlags::TRANSFER_DST | vk::BufferUsageFlags::TRANSFER_SRC), None) } {
            Ok(b) => b,
            // SAFETY: `memory` is unbound and unused.
            Err(_) => { unsafe { self.device.free_memory(memory, None) }; return None; }
        };
        // SAFETY: `buffer` and `memory` are fresh and unbound.
        if unsafe { self.device.bind_buffer_memory(buffer, memory, 0) }.is_err() {
            // SAFETY: neither has been used.
            unsafe {
                self.device.destroy_buffer(buffer, None);
                self.device.free_memory(memory, None);
            }
            return None;
        }
        st.shadow.slabs.push(Slab { memory, buffer, free: (1..SLOTS).rev().collect(), ptr: 0, hashes: Vec::new() });
        Some((st.shadow.slabs.len() as u32 - 1, 0))
    }

    /// Copies `jobs` (chunk buffer, chunk offset, slab buffer, slab offset) on the copy queue and waits.
    unsafe fn shadow_copy(&self, st: &mut State, jobs: &[(vk::Buffer, u64, vk::Buffer, u64)]) -> bool {
        let Some((queue, family)) = self.copy_queue else { return false };
        let d = &self.device;
        let (pool, cb, fence) = match st.shadow.cmd {
            Some(c) => c,
            None => {
                // SAFETY: the device is live; the pool, the command buffer and the fence are created here and kept in `st.shadow.cmd`.
                let Ok(pool) = (unsafe { d.create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(family)
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER), None) }) else { return false };
                // SAFETY: `pool` was just created.
                let Ok(cbs) = (unsafe { d.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(1)) }) else { return false };
                // SAFETY: the device is live.
                let Ok(fence) = (unsafe { d.create_fence(&vk::FenceCreateInfo::default(), None) }) else { return false };
                st.shadow.cmd = Some((pool, cbs[0], fence));
                (pool, cbs[0], fence)
            }
        };
        let _ = pool;
        let mut groups: Vec<((vk::Buffer, vk::Buffer), Vec<vk::BufferCopy>)> = Vec::new();
        for &(src, so, dst, to) in jobs {
            let r = vk::BufferCopy { src_offset: so, dst_offset: to, size: BLOCK };
            match groups.iter_mut().find(|g| g.0 == (src, dst)) { Some(g) => g.1.push(r), None => groups.push(((src, dst), vec![r])) }
        }
        let run = || -> ash::prelude::VkResult<()> {
            // SAFETY: `cb`, `fence` and the copy queue belong to this device; the command buffer is idle here (every submit is waited for) and this call alone uses the copy queue.
            unsafe {
                d.begin_command_buffer(cb, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
                for ((src, dst), regions) in &groups { d.cmd_copy_buffer(cb, *src, *dst, regions); }
                d.end_command_buffer(cb)?;
                let cbs = [cb];
                d.queue_submit(queue, &[vk::SubmitInfo::default().command_buffers(&cbs)], fence)?;
            }
            // A copy that takes long is still under way: it writes its slots until the fence
            // signals, so the call waits for that (only an error is a failure, and frees them).
            let began = std::time::Instant::now();
            let mut told = false;
            loop {
                // SAFETY: `fence` belongs to this device and was just submitted with the copy.
                match unsafe { d.wait_for_fences(&[fence], true, 5_000_000_000) } {
                    Ok(()) => break,
                    Err(vk::Result::TIMEOUT) if !told => {
                        told = true;
                        self.log(&format!("umem shadow: a copy of {} blocks is not done after 5 s; waiting for it", jobs.len()));
                    }
                    Err(vk::Result::TIMEOUT) => {}
                    Err(e) => return Err(e),
                }
            }
            if told { self.log(&format!("umem shadow: the copy of {} blocks took {:.1} s", jobs.len(), began.elapsed().as_secs_f64())); }
            // SAFETY: the fence has signalled; nothing else waits for it.
            unsafe { d.reset_fences(&[fence]) }
        };
        match run() {
            Ok(()) => true,
            Err(e) => { self.log(&format!("umem shadow: a copy of {} blocks failed ({e})", jobs.len())); false }
        }
    }

    /// How many more blocks can get a copy under the limit: free and resting slots, and the slots
    /// of the slabs not made yet.
    pub fn shadow_room(&self) -> u64 {
        let st = self.lock_state();
        let slots: u64 = st.shadow.slabs.iter().map(|s| s.free.len() as u64).sum::<u64>() + st.shadow.resting.len() as u64;
        slots + (limit() / SLAB).saturating_sub(st.shadow.slabs.len() as u64) * u64::from(SLOTS)
    }

    /// Lets go of the copy of block `key`: every address it is bound at shows the host pages again.
    pub(crate) fn shadow_drop(&self, st: &mut State, key: (u32, u64)) {
        let Some(e) = st.shadow.blocks.remove(&key) else { return };
        let Some(c) = st.chunks.get_mut(&key.0) else { return };
        c.shadowed -= 1;
        let memory = c.memory;
        for &a in &e.at {
            if self.queue_bind(st, a, BLOCK, memory, key.1).is_err() {
                self.log(&format!("umem shadow: the host pages of {a:#x} not bound back"));
            }
        }
        st.shadow.resting.push_back((self.next_flush(st), e.slab, e.slot));
        st.stats.shadow_dropped += 1;
        st.stats.shadow_blocks = st.shadow.blocks.len() as u64;
    }

    /// The chunk range `[off, off + len)` of chunk `id` changes hands or gets one more view.
    pub(crate) fn shadow_drop_range(&self, st: &mut State, id: u32, off: u64, len: u64) {
        if st.chunks.get(&id).is_none_or(|c| c.shadowed == 0) { return; }
        let mut o = off / BLOCK * BLOCK;
        while o < off.saturating_add(len) {
            self.shadow_drop(st, (id, o));
            let Some(n) = o.checked_add(BLOCK) else { break };
            o = n;
        }
    }

    /// The view of chunk range `[off, off + len)` at title address `at` goes (its unbind is the caller's).
    pub(crate) fn shadow_unview(&self, st: &mut State, id: u32, off: u64, len: u64, at: usize) {
        if st.chunks.get(&id).is_none_or(|c| c.shadowed == 0) { return; }
        let mut o = off / BLOCK * BLOCK;
        while o < off + len {
            let a = (at as u64 + o).wrapping_sub(off) as usize;
            let last = st.shadow.blocks.get_mut(&(id, o)).is_some_and(|e| {
                e.at.retain(|&x| x != a);
                e.at.is_empty()
            });
            if last { self.shadow_drop(st, (id, o)); }
            o += BLOCK;
        }
    }

    /// Copies the whole 64 KiB blocks of the title ranges `ranges` (start, length) to VRAM and binds
    /// the copies where the blocks are shown. The caller holds every view of them read-only for the
    /// CPU and calls [`Self::shadow_demote`] before one is written (or, with owned copies,
    /// [`Self::shadow_carry`] after), and knows the GPU does not write them (owned copies: has not
    /// written them while their host pages were bound; it may write the copies). Returns the blocks
    /// copied by this call (0: the limit is reached, nothing fits, or the blocks have their copies).
    pub fn shadow_promote(&self, ranges: &[(usize, u64)]) -> u64 {
        self.promote(ranges, false)
    }

    /// [`Self::shadow_promote`] for blocks the GPU may have written while their host pages were
    /// bound (owned copies, vkback `VKB_VRAM_COPY=6`): the GPU work submitted so far is waited for
    /// before the blocks are copied (`owned_fill`). The GPU may write the copies afterwards.
    pub fn shadow_promote_gpu_written(&self, ranges: &[(usize, u64)]) -> u64 {
        self.promote(ranges, true)
    }

    /// `gpu`: wait for the reader's work before an owned copy is filled (`owned_fill`).
    fn promote(&self, ranges: &[(usize, u64)], gpu: bool) -> u64 {
        if limit() == 0 || self.copy_queue.is_none() || crate::binds::lazy_unbind_on() { return 0; }
        let _after = self.send_after();
        let mut st = self.lock_state();
        // Waiting: what is queued goes first, so the binds made here are not flushed while the
        // lock is held (no range of theirs is pending twice, and they stay under `MAX_PENDING`).
        if gpu { self.flush_binds(&mut st); }
        let batch = if gpu { BATCH / 2 } else { BATCH };
        let mut jobs: Vec<((u32, u64), u32, u32)> = Vec::new();
        'all: for &(start, len) in ranges {
            let mut a = (start as u64).next_multiple_of(BLOCK) as usize;
            while a as u64 + BLOCK <= start as u64 + len {
                if let Some(key) = block_at(&st, a) {
                    if !st.shadow.blocks.contains_key(&key) && !jobs.iter().any(|j| j.0 == key) {
                        if jobs.len() == batch { break 'all; }
                        let Some((slab, slot)) = (unsafe { self.shadow_slot(&mut st) }) else { break 'all };
                        jobs.push((key, slab, slot));
                    }
                }
                a += BLOCK as usize;
            }
        }
        if jobs.is_empty() { return 0; }
        // Owned slabs are filled by the CPU, the others by a GPU copy.
        let (owned, plain): (Vec<_>, Vec<_>) = jobs.iter().partition(|j| st.shadow.slabs[j.1 as usize].ptr != 0);
        let copies: Vec<_> = plain.iter().map(|&&((chunk, off), slab, slot)|
            (st.chunks[&chunk].buffer, off, st.shadow.slabs[slab as usize].buffer, u64::from(slot) * BLOCK)).collect();
        let mut waited = None;
        // SAFETY: the chunk buffers and the slab buffers are live while the state lock is held.
        let filled = (copies.is_empty() || unsafe { self.shadow_copy(&mut st, &copies) })
            && (owned.is_empty() || { waited = self.owned_fill(&mut st, &owned, gpu); waited.is_some() });
        if !filled {
            for &(_, slab, slot) in &jobs { st.shadow.slabs[slab as usize].free.push(slot); }
            return 0;
        }
        // Every address each block is shown at: all of them get the copy, or none.
        let mut at: HashMap<(u32, u64), Option<Vec<usize>>> = jobs.iter().map(|j| (j.0, Some(Vec::new()))).collect();
        let chunks: std::collections::HashSet<u32> = jobs.iter().map(|j| j.0 .0).collect();
        for (&ms, m) in st.maps.iter() {
            if !chunks.contains(&m.chunk) { continue; }
            let mut o = m.chunk_off / BLOCK * BLOCK;
            while o < m.chunk_off + m.len {
                if let Some(v) = at.get_mut(&(m.chunk, o)) {
                    let whole = o >= m.chunk_off && o + BLOCK <= m.chunk_off + m.len;
                    let a = ms as u64 + (o.wrapping_sub(m.chunk_off));
                    if !whole || a % BLOCK != 0 {
                        *v = None;
                    } else if bindable(a >> WIN_SHIFT) {
                        if let Some(v) = v { v.push(a as usize); }
                    }
                }
                o += BLOCK;
            }
        }
        let mut done = 0;
        let mut bound_owned = Vec::new();
        for (key, slab, slot) in jobs {
            let addrs = at.remove(&key).flatten().filter(|v| !v.is_empty());
            let memory = st.shadow.slabs[slab as usize].memory;
            let bound = addrs.filter(|v| v.iter().all(|&a| self.queue_bind(&mut st, a, BLOCK, memory, u64::from(slot) * BLOCK).is_ok()));
            match bound {
                Some(v) => {
                    if st.shadow.slabs[slab as usize].ptr != 0 { bound_owned.push((key, slab, slot)); }
                    st.shadow.blocks.insert(key, Entry { slab, slot, at: v });
                    st.chunks.get_mut(&key.0).unwrap().shadowed += 1;
                    done += 1;
                }
                None => {
                    let n = self.next_flush(&st);
                    st.shadow.resting.push_back((n, slab, slot));
                }
            }
        }
        if gpu && !bound_owned.is_empty() { self.owned_settle(&mut st, &bound_owned, waited.unwrap_or(0)); }
        st.stats.shadow_copied += done;
        st.stats.shadow_blocks = st.shadow.blocks.len() as u64;
        done
    }

    /// The blocks the title ranges `ranges` touch are about to be written: their copies go, the host
    /// pages are bound back. Returns the copies let go.
    pub fn shadow_demote(&self, ranges: &[(usize, u64)]) -> u64 {
        let _after = self.send_after();
        let mut st = self.lock_state();
        if st.shadow.blocks.is_empty() { return 0; }
        let before = st.shadow.blocks.len();
        for &(start, len) in ranges {
            let mut a = (start as u64 / BLOCK * BLOCK) as usize;
            while (a as u64) < start as u64 + len {
                let key = st.maps.range(..=a).next_back().filter(|(&ms, m)| a < ms + m.len as usize)
                    .map(|(&ms, m)| (m.chunk, (m.chunk_off + (a - ms) as u64) / BLOCK * BLOCK));
                if let Some(key) = key { self.shadow_drop(&mut st, key); }
                a += BLOCK as usize;
            }
        }
        st.stats.shadow_blocks = st.shadow.blocks.len() as u64;
        (before - st.shadow.blocks.len()) as u64
    }

    /// Of the 64 KiB blocks of title addresses that `[start, start + len)` touches and that a window
    /// shows: how many show a VRAM copy now, and how many there are (the rest show the chunk's own
    /// memory). Read only (vkback's `VKB_OP_MEM` listing).
    pub fn shadow_count(&self, start: usize, len: u64) -> (u64, u64) {
        let st = self.lock_state();
        let (mut copied, mut blocks) = (0u64, 0u64);
        let mut a = (start as u64 / BLOCK * BLOCK) as usize;
        while (a as u64) < start as u64 + len.max(1) {
            let key = st.maps.range(..=a).next_back().filter(|(&ms, m)| a < ms + m.len as usize)
                .map(|(&ms, m)| (m.chunk, (m.chunk_off + (a - ms) as u64) / BLOCK * BLOCK));
            if let Some(key) = key {
                blocks += 1;
                if st.shadow.blocks.get(&key).is_some_and(|e| e.at.contains(&a)) { copied += 1; }
            }
            a += BLOCK as usize;
        }
        (copied, blocks)
    }

    /// For each title address of `addrs`, the 64 KiB block it lies in: why it takes no copy now (an
    /// index into [`WHY_NOT`], 0 when [`Memory::shadow_promote`] would copy it), and the mapping
    /// that shows it. The same tests as `block_at` and the promote's check of every address the
    /// block is shown at, in that order. Read only (vkback's `VKB_OP_MEM` and `VKB_VC_REFUSED`).
    pub fn shadow_why_not(&self, addrs: &[usize]) -> Vec<(u8, Option<BlockPlace>)> {
        let st = self.lock_state();
        let mut out = Vec::with_capacity(addrs.len());
        // Blocks that pass the tests at their own address: (index into `out`, chunk block).
        let mut shown: Vec<(usize, (u32, u64))> = Vec::new();
        for &a in addrs {
            let a = a / BLOCK as usize * BLOCK as usize;
            let Some((&ms, m)) = st.maps.range(..=a).next_back().filter(|(&ms, m)| a < ms + m.len as usize) else {
                let inside = st.maps.range(a..a + BLOCK as usize).next().is_some();
                out.push((if inside { 3 } else { 2 }, None));
                continue;
            };
            let off = m.chunk_off + (a - ms) as u64;
            let chunk = st.chunks.get(&m.chunk);
            let place = BlockPlace { map: ms, len: m.len, block: m.block, kind: chunk.map(|c| c.kind), chunk_off: off, cpu: m.cpu };
            let why = if chunk.is_some_and(|c| c.card != 0) {
                4
            } else if a + BLOCK as usize > ms + m.len as usize {
                if m.len < BLOCK { 5 } else { 6 }
            } else if !off.is_multiple_of(BLOCK) {
                7
            } else if !bindable(a as u64 >> WIN_SHIFT) {
                8
            } else if st.shadow.blocks.get(&(m.chunk, off)).is_some_and(|e| e.at.contains(&a)) {
                1
            } else {
                shown.push((out.len(), (m.chunk, off)));
                0
            };
            out.push((why, Some(place)));
        }
        if !shown.is_empty() {
            // Every address the chunk block is shown at must show it whole and block-aligned.
            let mut bad: HashMap<(u32, u64), bool> = shown.iter().map(|s| (s.1, false)).collect();
            let chunks: std::collections::HashSet<u32> = shown.iter().map(|s| s.1 .0).collect();
            for (&ms, m) in st.maps.iter() {
                if !chunks.contains(&m.chunk) { continue; }
                let mut o = m.chunk_off / BLOCK * BLOCK;
                while o < m.chunk_off + m.len {
                    if let Some(b) = bad.get_mut(&(m.chunk, o)) {
                        let whole = o >= m.chunk_off && o + BLOCK <= m.chunk_off + m.len;
                        let a = ms as u64 + o.wrapping_sub(m.chunk_off);
                        *b |= !whole || !a.is_multiple_of(BLOCK);
                    }
                    o += BLOCK;
                }
            }
            for (i, key) in shown {
                if bad[&key] { out[i].0 = 9; }
            }
        }
        out
    }

    /// Each 64 KiB block of title addresses in `[start, start + len)` that a window shows, in address order:
    /// (title address, backing block (`backing_of` / 64 KiB, the same for every view of the pages), whether
    /// it can take a copy here (a whole block of a chunk, bindable, not card memory), whether it shows one
    /// now). One pass under the state lock; read only (vkback's `VKB_GPU_VIEW_COVER`).
    pub fn shadow_cover(&self, start: usize, len: u64) -> Vec<(u64, u64, bool, bool)> {
        let end = start.saturating_add(len as usize);
        let st = self.lock_state();
        let first = st.maps.range(..=start).next_back().map_or(start, |(&ms, _)| ms);
        let mut out = Vec::new();
        for (&ms, m) in st.maps.range(first..end) {
            let stop = end.min(ms + m.len as usize);
            let mut a = ms.max(start).next_multiple_of(BLOCK as usize);
            while a < stop {
                let key = (m.chunk, (m.chunk_off + (a - ms) as u64) / BLOCK * BLOCK);
                let copied = st.shadow.blocks.get(&key).is_some_and(|e| e.at.contains(&a));
                let back = self.backing_of(a).map_or(u64::MAX, |(b, _)| b / BLOCK);
                out.push((a as u64, back, block_at(&st, a).is_some(), copied));
                a += BLOCK as usize;
            }
        }
        out
    }

    /// The CPU wrote the blocks the title ranges `ranges` touch, through any of their addresses: the
    /// copies those blocks have are made equal to the host pages again. The call returns once they
    /// are, so GPU work submitted after it reads what the host pages held when it was made. A write
    /// that comes while it runs must be told again (the caller guards the blocks before it calls).
    /// A block whose copy cannot be made equal loses it. Returns the copies made equal.
    ///
    /// At most `BATCH` blocks go in one copy, and the state lock is let go between copies: a
    /// copy is the chunk block's bytes into its own slot, whatever addresses show it, and each
    /// copy looks its blocks up again under the lock, so a block whose copy another thread let go
    /// meanwhile (a remapping, a freed chunk) is left out, and a slot it let go rests until a bind
    /// flush (`Shadow::resting`), so no other block has it yet.
    pub fn shadow_refresh(&self, ranges: &[(usize, u64)]) -> u64 {
        // Before the state lock: its drop sends binds and takes that lock itself.
        let _after = self.send_after();
        let mut keys = self.copied_keys(ranges);
        keys.sort_unstable();
        keys.dedup();
        self.refresh_keys(&keys)
    }

    /// [`Self::shadow_refresh`] of the blocks `keys` (chunk, chunk offset), by GPU copies.
    pub(crate) fn refresh_keys(&self, keys: &[(u32, u64)]) -> u64 {
        let mut done = 0;
        for part in keys.chunks(BATCH) {
            let mut st = self.lock_state();
            let part: Vec<(u32, u64)> = part.iter().copied()
                .filter(|k| st.shadow.blocks.contains_key(k) && st.chunks.contains_key(&k.0)).collect();
            if part.is_empty() { continue; }
            let copies: Vec<_> = part.iter().map(|k| {
                let e = &st.shadow.blocks[k];
                (st.chunks[&k.0].buffer, k.1, st.shadow.slabs[e.slab as usize].buffer, u64::from(e.slot) * BLOCK)
            }).collect();
            // SAFETY: the chunk buffers and the slab buffers are live while the state lock is held.
            if unsafe { self.shadow_copy(&mut st, &copies) } {
                done += part.len() as u64;
                continue;
            }
            for key in part { self.shadow_drop(&mut st, key); }
            st.stats.shadow_blocks = st.shadow.blocks.len() as u64;
        }
        done
    }

    /// The blocks (chunk, chunk offset) the title ranges `ranges` touch that have a copy.
    pub(crate) fn copied_keys(&self, ranges: &[(usize, u64)]) -> Vec<(u32, u64)> {
        let mut keys: Vec<(u32, u64)> = Vec::new();
        let st = self.lock_state();
        if st.shadow.blocks.is_empty() { return keys; }
        for &(start, len) in ranges {
            let mut a = (start as u64 / BLOCK * BLOCK) as usize;
            while (a as u64) < start as u64 + len {
                let key = st.maps.range(..=a).next_back().filter(|(&ms, m)| a < ms + m.len as usize)
                    .map(|(&ms, m)| (m.chunk, (m.chunk_off + (a - ms) as u64) / BLOCK * BLOCK));
                if let Some(key) = key.filter(|k| st.shadow.blocks.contains_key(k)) { keys.push(key); }
                a += BLOCK as usize;
            }
        }
        keys
    }

    /// Teardown (the device is idle).
    pub(crate) unsafe fn shadow_destroy(&self, st: &mut State) {
        if let Some((pool, _, fence)) = st.shadow.cmd.take() {
            // SAFETY: the device is idle, so nothing uses the fence or the pool.
            unsafe {
                self.device.destroy_fence(fence, None);
                self.device.destroy_command_pool(pool, None);
            }
        }
        for s in st.shadow.slabs.drain(..) {
            // SAFETY: the device is idle, so nothing uses the slab.
            unsafe {
                self.device.destroy_buffer(s.buffer, None);
                self.device.free_memory(s.memory, None);
            }
        }
        st.shadow.blocks.clear();
    }
}
