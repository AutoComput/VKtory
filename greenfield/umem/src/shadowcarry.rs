//! Owned VRAM copies: slabs the CPU writes, kept equal to the host pages 64 bytes at a time.
//!
//! With [`Memory::shadow_own`] the copies' slabs are VRAM of a type the CPU can map
//! (DEVICE_LOCAL | HOST_VISIBLE | HOST_COHERENT). Measured on an RTX 5070 Ti: that type covers the
//! whole VRAM heap, shaders read it at plain VRAM speed, the CPU writes it at ~2.7 GB/s and reads it
//! at ~26 MB/s, so nothing here reads a slab. The slab memory binds into the title window although
//! the window buffer's memoryTypeBits list only the plain VRAM type (out of spec, as the imported
//! host memory umem binds there; it works on that driver).
//!
//! A block's copy is filled by the CPU from its host pages ([`Memory::owned_fill`]), and a table
//! holds one hash per 64-byte chunk of it (`Slab::hashes`, [`PER_BLOCK`] a slot, 4 MiB a slab: 64
//! MiB of RAM per GiB of copies). When the CPU writes a block, [`Memory::shadow_carry`] hashes its
//! chunks again and writes only the chunks whose hash changed into the slab. The GPU may write the
//! copy (unordered views, copies into title memory): what it wrote in a chunk the CPU did not write
//! stays. A chunk both wrote keeps the CPU's bytes.
//!
//! What the host pages do not get: shader stores into an owned copy (through unordered views or by
//! address) stay in VRAM, so the title's CPU reads the older bytes of the host pages there, and a
//! copy that goes (`shadow_drop`: a remap, one more view, a GPU write the CPU reads back) loses
//! them. Copies into title memory reach the host pages too (vkback records them twice,
//! [`Memory::shadow_home`]).

use crate::shadow::{block_at, limit, Slab, BLOCK, SLAB, SLOTS};
use crate::{Memory, State};
use ash::vk;
use std::sync::Mutex;

/// Bytes a hash covers: what a carry sends at least.
pub(crate) const CHUNK: usize = 64;
/// Hashes a block has.
pub(crate) const PER_BLOCK: usize = BLOCK as usize / CHUNK;
/// Blocks a carry takes under one look-up.
const CARRY_BATCH: usize = 64;

/// One carry at a time: a carry's table write-back and its slab writes pair up only if no other
/// carry of the same block runs between them.
static CARRY: Mutex<()> = Mutex::new(());

/// The hash of one 64-byte chunk: multiply-xorshift over its eight words.
#[inline]
pub(crate) fn chunk_hash(w: &[u64; 8]) -> u32 {
    let mut h = 0x9e37_79b9_7f4a_7c15u64;
    for &x in w {
        h = (h ^ x).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        h ^= h >> 31;
    }
    (h ^ (h >> 32)) as u32
}

/// Hashes the chunks of the block at `src` and writes to `dst` every chunk whose hash differs from
/// its entry in `table` (every chunk with `all`), updating `table`. Returns the chunks written.
///
/// # Safety
///
/// `src` names [`BLOCK`] readable bytes and `dst` [`BLOCK`] writable bytes, both 8-byte aligned,
/// not overlapping; `table` has [`PER_BLOCK`] entries.
pub(crate) unsafe fn diff_block(src: *const u8, dst: *mut u8, table: &mut [u32], all: bool) -> u32 {
    let mut sent = 0;
    for (i, t) in table.iter_mut().enumerate().take(PER_BLOCK) {
        let mut w = [0u64; 8];
        // SAFETY: chunk `i` lies in the caller's `src` block; another thread may write it meanwhile
        // (the title's CPU), which a later write report carries again.
        unsafe { std::ptr::copy_nonoverlapping(src.add(i * CHUNK), w.as_mut_ptr().cast::<u8>(), CHUNK) };
        let h = chunk_hash(&w);
        if all || h != *t {
            // SAFETY: chunk `i` lies in the caller's `dst` block. The slab is write-combined: plain
            // stores of whole 64 bytes, never a read.
            unsafe { std::ptr::copy_nonoverlapping(w.as_ptr().cast::<u8>(), dst.add(i * CHUNK), CHUNK) };
            *t = h;
            sent += 1;
        }
    }
    sent
}

/// Makes the slab writes before it visible to the GPU work submitted after it.
fn store_fence() {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: `sfence` has no operands and no preconditions.
    unsafe { std::arch::x86_64::_mm_sfence() };
    #[cfg(not(target_arch = "x86_64"))]
    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
}

/// A block a carry works on without the state lock.
struct Job {
    key: (u32, u64),
    fd: crate::os::Fd,
    dst: usize,
    slab: u32,
    slot: u32,
    table: Vec<u32>,
}

impl Memory {
    /// Owned copies from now on (vkback `VKB_VRAM_COPY=6`): slabs are made of host-visible VRAM and
    /// mapped, a copy is filled by the CPU and carried 64 bytes at a time ([`Self::shadow_carry`]).
    /// Makes the first such slab at once. False (said in the log): no such type, or the slab could
    /// not be made; slabs stay plain VRAM.
    pub fn shadow_own(&self) -> bool {
        if limit() == 0 || self.copy_queue.is_none() || crate::binds::lazy_unbind_on() { return false; }
        let mut st = self.lock_state();
        if st.shadow.owned.is_some() { return true; }
        let want = vk::MemoryPropertyFlags::DEVICE_LOCAL | vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
        // SAFETY: the instance and the physical device are live.
        let mp = unsafe { self.instance.get_physical_device_memory_properties(self.pdev) };
        // The largest VRAM heap's type, not a cached one (the CPU only writes these slabs).
        let ty = (0..mp.memory_type_count).filter(|&i| {
            let t = mp.memory_types[i as usize];
            t.property_flags.contains(want) && !t.property_flags.contains(vk::MemoryPropertyFlags::HOST_CACHED)
                && mp.memory_heaps[t.heap_index as usize].flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL)
        }).max_by_key(|&i| mp.memory_heaps[mp.memory_types[i as usize].heap_index as usize].size);
        let made = ty.and_then(|t| self.owned_slab(t).map(|s| (t, s)));
        match made {
            Some((t, s)) => {
                st.shadow.slabs.push(s);
                st.shadow.owned = Some(t);
                self.log(&format!("umem shadow: owned copies in host-visible VRAM (memory type {t})"));
                true
            }
            None => {
                self.log(&format!("umem shadow: no owned copies ({}): VKB_VRAM_COPY=6 runs as 2",
                    if ty.is_none() { "no host-visible VRAM type" } else { "its slab could not be made" }));
                false
            }
        }
    }

    /// A mapped slab of memory type `ty`, every slot free, hashes zero.
    pub(crate) fn owned_slab(&self, ty: u32) -> Option<Slab> {
        // SAFETY: the device is live; the memory and the buffer are created here, bound and mapped once, and freed on every failure path before anything else sees them.
        let memory = unsafe { self.device.allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(SLAB).memory_type_index(ty), None) }.ok()?;
        // SAFETY: as above.
        let buffer = unsafe { self.device.create_buffer(&vk::BufferCreateInfo::default().size(SLAB)
            .usage(vk::BufferUsageFlags::TRANSFER_DST | vk::BufferUsageFlags::TRANSFER_SRC), None) }.ok();
        let ptr = buffer.and_then(|b| {
            // SAFETY: `b` and `memory` are fresh and unbound.
            unsafe { self.device.bind_buffer_memory(b, memory, 0) }.ok()?;
            // SAFETY: the memory is host-visible and not mapped yet.
            unsafe { self.device.map_memory(memory, 0, SLAB, vk::MemoryMapFlags::empty()) }.ok()
        });
        let (Some(buffer), Some(ptr)) = (buffer, ptr) else {
            if let Some(b) = buffer {
                // SAFETY: never used by any command.
                unsafe { self.device.destroy_buffer(b, None) };
            }
            // SAFETY: unused by any command; freeing unmaps it.
            unsafe { self.device.free_memory(memory, None) };
            self.log("umem shadow: a host-visible VRAM slab could not be made");
            return None;
        };
        Some(Slab { memory, buffer, free: (0..SLOTS).rev().collect(), ptr: ptr as usize, hashes: vec![0; SLOTS as usize * PER_BLOCK] })
    }

    /// Fills the owned copies `jobs` (block, slab, slot) from their host pages by the CPU and sets
    /// their hashes. `gpu`: the GPU may have written the blocks through their host pages, so the
    /// reader's work submitted so far is waited for first (under the state lock: the binds of
    /// these blocks are queued after it, `shadow_promote_gpu_written`). Returns the reader value
    /// waited for (0 without `gpu`), None when the wait or a read failed.
    pub(crate) fn owned_fill(&self, st: &mut State, jobs: &[&((u32, u64), u32, u32)], gpu: bool) -> Option<u64> {
        // Waiting with the state lock held: the work waited for is submitted, and a submission
        // waits only for bind flushes that are on the sparse queue (`bind_wait` sends before it
        // returns), whose own waits are earlier reader values. None needs this lock.
        let waited = if gpu { self.reader_wait(20)? } else { 0 };
        for &&((chunk, off), slab, slot) in jobs {
            let fd = st.chunks.get(&chunk)?.fd;
            let s = &mut st.shadow.slabs[slab as usize];
            let dst = (s.ptr + slot as usize * BLOCK as usize) as *mut u8;
            let table = &mut s.hashes[slot as usize * PER_BLOCK..][..PER_BLOCK];
            // SAFETY: the home view of a live chunk and the slot's mapped bytes, BLOCK each and
            // BLOCK-aligned; the slot belongs to this call (taken under the state lock).
            if !unsafe { crate::os::peek(fd, off, BLOCK as usize, |p| { diff_block(p, dst, table, true); }) } { return None; }
        }
        store_fence();
        Some(waited)
    }

    /// After the binds of the owned copies `bound` (just filled, reader value `waited`) are queued:
    /// work submitted since the wait passed `bind_wait` before they were queued, so it read and
    /// wrote their host pages after the fill. It is waited for and the copies are filled again.
    /// The binds' flush is not prepared meanwhile: it needs the state lock, which is held, and the
    /// queued binds make every new submission take it (`bind_wait`). A submission that took its
    /// flush number before the binds were queued but has not published its value yet is not seen
    /// (binds themselves are ordered the same way).
    pub(crate) fn owned_settle(&self, st: &mut State, bound: &[((u32, u64), u32, u32)], mut waited: u64) {
        let refs: Vec<&((u32, u64), u32, u32)> = bound.iter().collect();
        for _ in 0..4 {
            if self.reader_value() == waited { return; }
            match self.owned_fill(st, &refs, true) {
                Some(v) => waited = v,
                None => break,
            }
        }
        self.log("umem shadow: reader work kept coming while GPU-written blocks were copied; they may hold older bytes");
    }

    /// The CPU wrote the blocks the title ranges `ranges` touch: their owned copies get the 64-byte
    /// chunks whose hash changed, written by the CPU into the mapped slab, no GPU work and no wait
    /// (plain copies are made equal by [`Self::shadow_refresh`]'s GPU copy). Returns (blocks that
    /// got chunks, chunks, bytes). GPU work submitted after the call reads the new bytes (a store
    /// fence ends it; the mapping is coherent).
    ///
    /// The state lock is held only to look blocks up and to put their hashes back. Between, the
    /// call writes slots and reads home views without it, which is safe because, while
    /// `Shadow::carrying` is set, a slot let go meanwhile rests (`Shadow::resting` is not taken
    /// from, so no other block gets it) and a chunk buried meanwhile keeps its home view (`reap`
    /// waits); slabs go only at teardown. A block let go or copied again into another slot
    /// meanwhile keeps the hashes it has there (its entry is checked before they are put back).
    pub fn shadow_carry(&self, ranges: &[(usize, u64)]) -> (u64, u64, u64) {
        let _one = crate::lockwait::lock(&CARRY).unwrap_or_else(|e| e.into_inner());
        // Before the state lock: its drop sends binds and takes that lock itself.
        let _after = self.send_after();
        let mut keys = self.copied_keys(ranges);
        keys.sort_unstable();
        keys.dedup();
        let (mut blocks, mut chunks) = (0u64, 0u64);
        let mut plain = Vec::new();
        for part in keys.chunks(CARRY_BATCH) {
            let mut jobs = Vec::new();
            {
                let mut st = self.lock_state();
                for &key in part {
                    let (Some(e), Some(c)) = (st.shadow.blocks.get(&key), st.chunks.get(&key.0)) else { continue };
                    let s = &st.shadow.slabs[e.slab as usize];
                    if s.ptr == 0 {
                        plain.push(key);
                        continue;
                    }
                    let i = e.slot as usize * PER_BLOCK;
                    jobs.push(Job { key, fd: c.fd, dst: s.ptr + e.slot as usize * BLOCK as usize, slab: e.slab, slot: e.slot, table: s.hashes[i..i + PER_BLOCK].to_vec() });
                }
                if jobs.is_empty() { continue; }
                st.shadow.carrying += 1;
            }
            let mut lost = Vec::new();
            for j in &mut jobs {
                let mut n = 0;
                let (dst, table) = (j.dst as *mut u8, &mut j.table);
                // SAFETY: the home view and the slot stay while `carrying` is set (above).
                if unsafe { crate::os::peek(j.fd, j.key.1, BLOCK as usize, |p| n = diff_block(p, dst, table, false)) } {
                    blocks += u64::from(n != 0);
                    chunks += u64::from(n);
                } else {
                    lost.push(j.key);
                }
            }
            store_fence();
            let mut st = self.lock_state();
            st.shadow.carrying -= 1;
            for j in jobs {
                if st.shadow.blocks.get(&j.key).is_some_and(|e| (e.slab, e.slot) == (j.slab, j.slot)) {
                    let i = j.slot as usize * PER_BLOCK;
                    st.shadow.slabs[j.slab as usize].hashes[i..i + PER_BLOCK].copy_from_slice(&j.table);
                }
            }
            // A copy that cannot be made equal goes.
            for key in lost { self.shadow_drop(&mut st, key); }
            st.stats.shadow_blocks = st.shadow.blocks.len() as u64;
        }
        if !plain.is_empty() { self.refresh_keys(&plain); }
        (blocks, chunks, chunks * CHUNK as u64)
    }

    /// Where the title range `[start, start + len)` reaches its host pages through the chunks'
    /// own buffers, for the pieces of it that show a VRAM copy: (chunk buffer, offset in it, offset
    /// from `start`, bytes). A GPU copy into title memory goes through the window into the copy;
    /// recording it again into these pieces gives the host pages the same bytes, for the CPU.
    /// The hashes of those blocks then differ from the host pages until the next carry, which
    /// sends the same bytes again (harmless).
    pub fn shadow_home(&self, start: usize, len: u64) -> Vec<(vk::Buffer, u64, u64, u64)> {
        let st = self.lock_state();
        let mut out = Vec::new();
        if st.shadow.blocks.is_empty() { return out; }
        let end = start as u64 + len;
        let mut a = start as u64 / BLOCK * BLOCK;
        while a < end {
            let shown = block_at(&st, a as usize).filter(|k| st.shadow.blocks.get(k).is_some_and(|e| e.at.contains(&(a as usize))));
            if let Some((chunk, off)) = shown {
                let (s, e) = (a.max(start as u64), (a + BLOCK).min(end));
                out.push((st.chunks[&chunk].buffer, off + (s - a), s - start as u64, e - s));
            }
            a += BLOCK;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 8-byte aligned block buffers.
    fn block(v: u64) -> Vec<u64> {
        (0..BLOCK / 8).map(|i| v ^ i).collect()
    }

    fn diff(src: &[u64], dst: &mut [u64], table: &mut [u32], all: bool) -> u32 {
        // SAFETY: both buffers hold BLOCK bytes; the table PER_BLOCK entries.
        unsafe { diff_block(src.as_ptr().cast(), dst.as_mut_ptr().cast(), table, all) }
    }

    #[test]
    fn chunks_that_differ_hash_differently() {
        let a = [1u64, 2, 3, 4, 5, 6, 7, 8];
        let mut b = a;
        assert_eq!(chunk_hash(&a), chunk_hash(&b));
        for i in 0..8 {
            b = a;
            b[i] ^= 1 << (i * 7);
            assert_ne!(chunk_hash(&a), chunk_hash(&b), "word {i}");
        }
        assert_ne!(chunk_hash(&[0; 8]), chunk_hash(&[0, 0, 0, 0, 0, 0, 0, 1]));
    }

    #[test]
    fn a_fill_sends_every_chunk_and_an_unchanged_block_sends_nothing() {
        let src = block(0x1234);
        let mut dst = vec![0u64; BLOCK as usize / 8];
        let mut table = vec![0u32; PER_BLOCK];
        assert_eq!(diff(&src, &mut dst, &mut table, true), PER_BLOCK as u32);
        assert_eq!(src, dst);
        assert_eq!(diff(&src, &mut dst, &mut table, false), 0, "nothing changed");
    }

    #[test]
    fn only_changed_chunks_are_sent_and_gpu_written_neighbours_stay() {
        let mut src = block(0x55);
        let mut dst = vec![0u64; BLOCK as usize / 8];
        let mut table = vec![0u32; PER_BLOCK];
        diff(&src, &mut dst, &mut table, true);
        // The GPU writes chunk 10 of the copy; the CPU writes one word of chunk 11 of the host block.
        dst[10 * 8..11 * 8].fill(0xdead);
        src[11 * 8 + 3] = 0xbeef;
        assert_eq!(diff(&src, &mut dst, &mut table, false), 1, "one chunk: 64 bytes");
        assert_eq!(dst[11 * 8 + 3], 0xbeef);
        assert!(dst[10 * 8..11 * 8].iter().all(|&w| w == 0xdead), "the GPU's chunk stays");
        // Two chunks far apart.
        src[0] ^= 1;
        src[PER_BLOCK * 8 - 1] ^= 1;
        assert_eq!(diff(&src, &mut dst, &mut table, false), 2);
        assert_eq!(dst[0], src[0]);
        assert_eq!(dst[PER_BLOCK * 8 - 1], src[PER_BLOCK * 8 - 1]);
    }
}
