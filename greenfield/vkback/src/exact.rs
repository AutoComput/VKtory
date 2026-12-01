//! Buffer views that do not start on 4 bytes: each gets a copy of its title bytes ("home") in one
//! persistent buffer, refreshed before the first op of each sync epoch that reads it.
//!
//! Why a copy: a console buffer descriptor's base is a byte address (RDNA V# `base_address`, 48
//! bits, no alignment), and the title puts 16-bit data at addresses ending in 2 (the world's mesh
//! shaders, e.g. f607be37, read a 16-bit value per 4 bytes from such a view through its raw twin).
//! The translator lowers those reads to dword loads from the view's base, so the base must be the
//! exact byte. A Vulkan storage-buffer descriptor cannot start there (minStorageBufferOffsetAlignment),
//! a copy of the bytes from that address on can. Learnings: d3d12-path-gaps.md (the D3D12 path nulls
//! such raw twins instead, `move_raw` fails on vkd3d-proton's descriptors).
//!
//! The descriptors of a slot point at its view's home from the slot write on and never move, so ops
//! recorded earlier into the same command buffer (direct descriptors are written at once) still
//! read the copy made right before them. A home goes back to the free list only once the timeline
//! passes the batch that may still read it.
use crate::fx::HashMap;
use std::collections::BTreeMap;

/// Which view a home stands for: the descriptors it gets, and whether what an op writes into it
/// goes back into title memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ExactKind {
    Shader,
    Unordered,
    Constant,
}

/// A view's title bytes: where they begin and how many.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Key {
    pub addr: u64,
    pub len: u64,
    pub kind: ExactKind,
}

/// Size of the buffer the homes live in.
pub(crate) const SIZE: u64 = 256 << 20;
/// The largest view that gets a home (the world's largest seen: a 288 KB index view).
pub(crate) const MOST: u64 = SIZE / 4;

impl Key {
    /// Bytes the copy takes in the descriptor (whole dwords).
    pub(crate) fn bytes(&self) -> u64 {
        self.len.next_multiple_of(4)
    }

    /// Bytes the home takes: the copy, for an unordered view also a snapshot of it beside it (what
    /// the op changed is written back, `exact_write_back`).
    pub(crate) fn span(&self) -> u64 {
        let one = self.bytes().next_multiple_of(256);
        if self.kind == ExactKind::Unordered { 2 * one } else { one }
    }
}

struct Home {
    off: u64,
    refs: u32,
    due: bool,
    /// The sync epoch it was last copied in (`take_due`).
    copied: u64,
}

/// The homes, the slots that show them, and the ones read since the last op.
#[derive(Default)]
pub(crate) struct Homes {
    started: bool,
    free: BTreeMap<u64, u64>,
    homes: HashMap<Key, Home>,
    slots: HashMap<u32, Key>,
    due: Vec<Key>,
    /// Homes let go: (serial the timeline must pass, offset, span).
    later: Vec<(u64, u64, u64)>,
}

impl Homes {
    /// Slot `index` shows `key` from now on: the offset of its home, `None` when it gets none (too
    /// large, or no room). What the slot showed before is let go (`detach`).
    pub(crate) fn attach(&mut self, index: u32, key: Key, serial: u64) -> Option<u64> {
        self.detach(index, serial);
        if !self.started {
            self.started = true;
            self.free.insert(0, SIZE);
        }
        if let Some(h) = self.homes.get_mut(&key) {
            h.refs += 1;
            self.slots.insert(index, key);
            return Some(h.off);
        }
        if key.len == 0 || key.len > MOST {
            return None;
        }
        let off = crate::arena::take(&mut self.free, key.span(), 256)?;
        self.homes.insert(key, Home { off, refs: 1, due: false, copied: u64::MAX });
        self.slots.insert(index, key);
        Some(off)
    }

    /// Slot `index` shows no home any more; a home no slot shows goes back once the timeline passes
    /// `serial` (the batch that may still read it).
    pub(crate) fn detach(&mut self, index: u32, serial: u64) {
        let Some(key) = self.slots.remove(&index) else { return };
        let Some(h) = self.homes.get_mut(&key) else { return };
        h.refs -= 1;
        if h.refs == 0 {
            let off = h.off;
            self.homes.remove(&key);
            self.due.retain(|k| *k != key);
            self.later.push((serial, off, key.span()));
        }
    }

    /// Slot `index` is read by the op being recorded: its home is copied before that op.
    pub(crate) fn read(&mut self, index: u32) {
        let Some(key) = self.slots.get(&index) else { return };
        if let Some(h) = self.homes.get_mut(key)
            && !h.due
        {
            h.due = true;
            self.due.push(*key);
        }
    }

    /// The view slot `index` shows a home of, and the home's offset.
    pub(crate) fn home_of(&self, index: u32) -> Option<(Key, u64)> {
        let key = self.slots.get(&index)?;
        Some((*key, self.homes.get(key)?.off))
    }

    pub(crate) fn any_due(&self) -> bool {
        !self.due.is_empty()
    }

    /// The homes read since the last call that were not copied in sync epoch `epoch` yet, with
    /// their offsets; they count as copied in it from now on. Within an epoch (no barrier between
    /// two ops) an op is not promised what an earlier one wrote (D3D12's and the console's
    /// contract: a UAV barrier orders them), so one copy per epoch reads what the op may rely on.
    pub(crate) fn take_due(&mut self, epoch: u64) -> Vec<(Key, u64)> {
        let due = std::mem::take(&mut self.due);
        due.into_iter()
            .filter_map(|k| {
                let h = self.homes.get_mut(&k)?;
                h.due = false;
                if h.copied == epoch {
                    return None;
                }
                h.copied = epoch;
                Some((k, h.off))
            })
            .collect()
    }

    /// A list starts: every home is copied again at its next read. The title may have written the
    /// bytes from the CPU between lists without a barrier the epochs see (the D3D12 path refreshes
    /// its copies per list, shadow.rs:5875-5877).
    pub(crate) fn stale_all(&mut self) {
        for h in self.homes.values_mut() {
            h.copied = u64::MAX;
        }
    }

    /// The timeline passed `done`: homes let go before it are free again.
    pub(crate) fn retire(&mut self, done: u64) {
        if !self.later.iter().any(|l| l.0 <= done) {
            return;
        }
        // In place, so `later` keeps its capacity (as `VulkanBackend::retire`'s list).
        let passed: Vec<_> = self.later.extract_if(.., |l| l.0 <= done).collect();
        for (_, off, span) in passed {
            crate::arena::give(&mut self.free, off, span);
        }
    }

    /// Homes let go at serial `from` wait for `to` instead (`VulkanBackend::defer_unsubmitted_retirements`).
    pub(crate) fn defer_serial(&mut self, from: u64, to: u64) {
        crate::submit::defer_serials(self.later.iter_mut().map(|l| &mut l.0), from, to);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Homes held and their bytes (diagnostics).
    pub(crate) fn usage(&self) -> (usize, u64) {
        (self.homes.len(), self.homes.keys().map(Key::span).sum())
    }
}

use crate::VulkanBackend;
use ash::vk;

impl VulkanBackend {
    /// Slot `index` shows a buffer view that does not start on 4 bytes (`write_buffer`; the caller
    /// nulled the slot first): its descriptors, and its raw twin's, point at the view's home, which
    /// is copied before the next op (`exact_copy_due`). An unordered view's home is written back
    /// after each op (`exact_write_back`). Over no title memory, too large or without room: null.
    pub(crate) fn exact_view(&mut self, index: u32, key: Key) {
        if key.len == 0 {
            // A view of 0 bytes: every access is out of range on the console (reads 0), as the null descriptor.
            self.note("buffer view of 0 bytes (null)", || format!("{:#x} {:?} view, slot {index}", key.addr, key.kind));
            return;
        }
        if self.tm.as_ref().and_then(|t| t.locate(key.addr)).is_none() {
            // Stale words (0x9, 0xd00000007 ...): no title memory there.
            if key.addr < 0x10000 {
                // The null page (never mapped, here or on the console): the title's own null or stale
                // view (a null base plus a first element, 0x7 / 0x9; constant and shader views alike,
                // loud-fail n4 2026-11-29). The D3D12 path finds no copy there and nulls it too
                // (linux/avatarmanz victory-gpu descriptor/host.rs `View::Constant` shadow::find ->
                // None): a note (rule 5), not a rule-32 error.
                self.note("buffer view in the null page (null)", || format!("{:#x} len {} {:?} view, slot {index}", key.addr, key.len, key.kind));
            } else {
                let tl = umem::timeline::hole("buffer view not on 4 bytes over no title memory", key.addr);
                self.fail("buffer view not on 4 bytes over no title memory (null)", || format!("{:#x} len {} {:?} view, slot {index} {tl}", key.addr, key.len, key.kind));
            }
            return;
        }
        if self.exact_buf.is_none() {
            let usage = vk::BufferUsageFlags::STORAGE_BUFFER
                | vk::BufferUsageFlags::UNIFORM_BUFFER
                | vk::BufferUsageFlags::UNIFORM_TEXEL_BUFFER
                | vk::BufferUsageFlags::STORAGE_TEXEL_BUFFER
                | vk::BufferUsageFlags::TRANSFER_DST
                | vk::BufferUsageFlags::TRANSFER_SRC;
            match self.d.buffer(SIZE, usage, false) {
                Ok(b) => self.exact_buf = Some(b),
                Err(e) => {
                    self.fail("buffer view not on 4 bytes: no buffer for copies (null)", || e);
                    return;
                }
            }
        }
        let Some(off) = self.exact.attach(index, key, self.serial + 1) else {
            self.fail("buffer view not on 4 bytes without room for a copy (null)", || format!("{:#x} len {}", key.addr, key.len));
            return;
        };
        let at = self.exact_buf.as_ref().map_or(0, |b| b.addr) + off;
        self.note(
            match key.kind {
                ExactKind::Shader => "buffer view not on 4 bytes (own copy, shader view)",
                ExactKind::Unordered => "buffer view not on 4 bytes (own copy, unordered: copied back)",
                ExactKind::Constant => "buffer view not on 4 bytes (own copy, constants)",
            },
            || format!("{:#x} len {}", key.addr, key.len),
        );
        // The bindings `write_buffer` gives each kind, and its raw twin's (`write_twin`).
        let writes: &[(u32, u32)] = match key.kind {
            ExactKind::Shader => &[(4, index), (4, index + crate::RAW_TWIN)],
            ExactKind::Unordered => &[(5, index), (4, index), (4, index + crate::RAW_TWIN), (5, index + crate::RAW_TWIN)],
            ExactKind::Constant => &[(6, index), (4, index + crate::RAW_TWIN)],
        };
        for &(b, i) in writes {
            let blob = self.buf_blob(b, at, key.bytes(), vk::Format::UNDEFINED);
            self.queue_desc(b, i, &blob);
        }
        self.exact.read(index);
    }

    /// A typed view of slot `index` that shows a home (`exact_view`): its texel buffer descriptor,
    /// on the home as well.
    pub(crate) fn exact_texel(&mut self, index: u32, srv: bool, format: u32) {
        let Some((key, off)) = self.exact.home_of(index) else { return };
        let Some((vf, _)) = crate::fmt::dxgi(format, false) else { return };
        let at = self.exact_buf.as_ref().map_or(0, |b| b.addr) + off;
        let binding = if srv { 2 } else { 3 };
        let blob = self.buf_blob(binding, at, key.len, vf);
        self.queue_desc(binding, index, &blob);
    }

    /// Before an op (`pre_op`): the homes of the slots read for it are copied from title memory,
    /// after everything recorded before, unless copied in this sync epoch already (an earlier op of
    /// the same list may write those bytes behind a barrier: vk24, copied once per command buffer,
    /// every vertex of mesh b7a81f5b read index 0). vk31, once per op: 101,279 copies of
    /// 288 KB in about three world minutes.
    pub(crate) fn exact_copy_due(&mut self, cb: vk::CommandBuffer) {
        if !self.exact.any_due() {
            return;
        }
        // Precise sync: one copy per epoch (`Homes::take_due`); otherwise every op is its own.
        let epoch = if self.precise { self.sync_stats.epochs } else { u64::MAX - 1 - (self.draws + self.dispatches) };
        let due = self.exact.take_due(epoch);
        if due.is_empty() {
            return;
        }
        let Some((dst, base)) = self.exact_buf.as_ref().map(|b| (b.buf, b.addr)) else { return };
        self.end_pass(cb);
        self.barrier_all(cb);
        for (key, off) in due {
            let Some(loc) = self.tm.as_ref().and_then(|t| t.locate_span(key.addr, key.len)) else {
                let tl = umem::timeline::hole("buffer view not on 4 bytes: title memory gone before its copy", key.addr);
                self.fail("buffer view not on 4 bytes: title memory gone before its copy (stale copy read)", || format!("{:#x} {tl}", key.addr));
                continue;
            };
            let len = key.len.min(loc.remaining);
            let snap = key.span() / 2;
            if len < key.bytes() {
                // The view runs past its backing block (or ends off 4 bytes): the bytes after the
                // copy read 0, as reads past a view's end on the D3D12 path (pipeline/host.rs
                // robustness), not a previous home's bytes.
                if len < key.len {
                    let tl = umem::timeline::hole("buffer view not on 4 bytes past its title memory", key.addr + len);
                    self.fail("buffer view not on 4 bytes past its title memory (tail reads 0)", || format!("{:#x} len {} of {} {tl}", key.addr, len, key.len));
                }
                // Only the tail from the dword the copy ends in; the copy below (after a barrier)
                // writes that dword's leading bytes again.
                let from = len & !3;
                unsafe {
                    self.vk.cmd_fill_buffer(cb, dst, off + from, key.bytes() - from, 0);
                    if key.kind == ExactKind::Unordered {
                        self.vk.cmd_fill_buffer(cb, dst, off + snap + from, key.bytes() - from, 0);
                    }
                }
                self.barrier_all(cb);
            }
            unsafe {
                self.vk.cmd_copy_buffer(cb, loc.buffer, dst, &[vk::BufferCopy { src_offset: loc.offset, dst_offset: off, size: len }]);
                if key.kind == ExactKind::Unordered {
                    self.vk.cmd_copy_buffer(cb, loc.buffer, dst, &[vk::BufferCopy { src_offset: loc.offset, dst_offset: off + snap, size: len }]);
                }
            }
            if key.kind == ExactKind::Unordered {
                self.exact_back.push((base + off, base + off + snap, loc.device_address, len));
            }
            self.exact_copies += 1;
        }
        self.barrier_all(cb);
    }

    /// After an op (`sync_op`): what it wrote into homes of unordered views goes back into title
    /// memory, byte by byte where the copy differs from its snapshot (shaders/writeback.comp): the
    /// console writes those bytes in place. shortcut: a byte the op wrote with the value it already
    /// had is not written back (the same as a write that did not happen, unless another view wrote
    /// that byte in between).
    pub(crate) fn exact_write_back(&mut self) {
        if self.exact_back.is_empty() {
            return;
        }
        let Some(cb) = self.cb else { return };
        let todo = std::mem::take(&mut self.exact_back);
        self.end_pass(cb);
        self.barrier_all(cb);
        // The bind cache does not know about this compute pipeline (as for rect lists).
        self.bound.1[1] = vk::Pipeline::null();
        self.bound.2[1] = vk::PipelineLayout::null();
        unsafe { self.vk.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, self.writeback.0) };
        for (copy, snap, title, len) in todo {
            let mut pc = [0u8; 28];
            pc[..8].copy_from_slice(&copy.to_le_bytes());
            pc[8..16].copy_from_slice(&snap.to_le_bytes());
            pc[16..24].copy_from_slice(&title.to_le_bytes());
            pc[24..28].copy_from_slice(&(len as u32).to_le_bytes());
            unsafe {
                self.vk.cmd_push_constants(cb, self.writeback.1, vk::ShaderStageFlags::COMPUTE, 0, &pc);
                self.vk.cmd_dispatch(cb, len.div_ceil(64).clamp(1, 65_535) as u32, 1, 1);
            }
            self.exact_backs += 1;
        }
        self.barrier_all(cb);
        self.need_barrier = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(addr: u64, len: u64) -> Key {
        Key { addr, len, kind: ExactKind::Shader }
    }

    #[test]
    fn slots_of_one_view_share_its_home_and_it_moves_never() {
        let mut h = Homes::default();
        let a = h.attach(1, key(0x14fd1dd2, 294_914), 1).unwrap();
        assert_eq!(h.attach(2, key(0x14fd1dd2, 294_914), 1), Some(a));
        let b = h.attach(3, key(0x1002, 6), 1).unwrap();
        assert_ne!(a, b);
        assert_eq!(b % 256, 0);
        // Slot 1 lets go; slot 2 still shows it.
        h.detach(1, 5);
        h.retire(10);
        assert_eq!(h.attach(4, key(0x14fd1dd2, 294_914), 10), Some(a));
    }

    #[test]
    fn a_home_let_go_waits_for_the_timeline() {
        let mut h = Homes::default();
        let a = h.attach(1, key(0x2, MOST), 1).unwrap();
        let _ = h.attach(2, key(0x6, MOST), 1).unwrap();
        let _ = h.attach(3, key(0xa, MOST), 1).unwrap();
        let _ = h.attach(4, key(0xe, MOST - 1024), 1).unwrap();
        // Full: slot 1 shows another view, its old home waits for serial 7.
        assert_eq!(h.attach(1, key(0x12, MOST), 7), None);
        h.retire(6);
        assert_eq!(h.attach(5, key(0x16, MOST), 6), None);
        h.retire(7);
        assert_eq!(h.attach(5, key(0x16, MOST), 7), Some(a));
    }

    #[test]
    fn reads_are_copied_once_per_op_and_not_after_the_slot_lets_go() {
        let mut h = Homes::default();
        let a = h.attach(1, key(0x2, 100), 1).unwrap();
        let _ = h.attach(2, key(0x2, 100), 1);
        h.read(1);
        h.read(2);
        h.read(9);
        assert_eq!(h.take_due(7), vec![(key(0x2, 100), a)]);
        assert!(!h.any_due());
        // Read again in the same epoch: no second copy; in the next one: copied.
        h.read(1);
        assert!(h.take_due(7).is_empty());
        h.read(2);
        assert_eq!(h.take_due(8), vec![(key(0x2, 100), a)]);
        h.read(1);
        h.detach(1, 2);
        h.detach(2, 2);
        assert!(h.take_due(9).is_empty());
        assert!(h.is_empty());
    }

    #[test]
    fn an_unordered_home_holds_a_snapshot_too() {
        let k = Key { addr: 0x2, len: 300, kind: ExactKind::Unordered };
        assert_eq!(k.bytes(), 300);
        assert_eq!(k.span(), 1024);
        assert_eq!(key(0x2, 301).bytes(), 304);
        assert_eq!(key(0x2, 0).span(), 0);
    }

    #[test]
    fn empty_and_too_large_views_get_no_home() {
        let mut h = Homes::default();
        assert_eq!(h.attach(1, key(0x2, 0), 1), None);
        assert_eq!(h.attach(1, key(0x2, MOST + 1), 1), None);
        assert!(h.is_empty());
    }
}
