//! What of a shader-visible heap went to vkback.
//!
//! The D3D12 path tells vkback a slot the title wrote from its host heap: `descriptor::mirror`
//! (descriptor.rs, for `Create*View`, `CopyDescriptors*`) and `sync_heaps` (bytes the title copied
//! into a placed heap) hand the slot to `HostHeap::mirror` (host.rs), which sends its words with
//! `record::slot` when they hold a view, and once more when a slot it had made no longer does
//! (so vkback nulls it). Standalone there is no host heap: it is made by the first draw that binds
//! the heap (`Heap::host`), and the standalone binding never asks for it (`draw.rs` `bind`). So
//! until 2026-11-27 every slot only a heap index names stayed unwritten in vkback (the world's
//! culling read its instance buffer, slot 17, as 0: vk44, vk46), creations queued in
//! `Heap::pending` without end, and `sync_heaps` skipped every heap. This is that bookkeeping
//! without a host heap: the words of each slot as `sync_heaps` last saw them (`copied::Copied`),
//! and which slots last went out holding a view. A heap has it from its creation on
//! (`create_heap`).
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// Since the last frame line: slots sent holding a view; slots sent once more because the view
/// they held went (vkback nulls them); slots past the heap's end, not sent.
pub(crate) static SENT: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
const VIEWS: usize = 0;
const NULLED: usize = 1;
const PAST_END: usize = 2;

/// Slots per lock stripe: 1,024 slots (16 `u64` words in `sent`, 8 pages of 32-byte views).
/// Contiguous blocks avoid lockstep collisions across worker chunks and let `sync_heaps`
/// acquire one lock per contiguous block instead of one per slot; being a multiple of 64
/// means each `sent` word belongs exclusively to one stripe.
const STRIPE_SHIFT: u32 = 10;
const STRIPES: usize = 256;

#[repr(align(64))]
struct Stripe(Mutex<()>);

#[inline]
fn stripe(index: u32) -> usize {
    (index as usize >> STRIPE_SHIFT) % STRIPES
}

pub(crate) struct SentSlots {
    count: u32,
    /// The records as `sync_heaps` last saw them ([`super::copied::Copied`]).
    copied: Mutex<Vec<u8>>,
    /// A bit per slot: the words last sent for it held a view. Each `u64` word belongs to one
    /// block stripe (`1 << STRIPE_SHIFT` is a multiple of 64), so its bits are only read and
    /// written under that stripe's lock.
    sent: Vec<AtomicU64>,
    /// Held while a slot's words are read and its loose-read sequence number is reserved: the
    /// title's thread (`mirror`) and `sync_heaps` may inspect one slot at once, and the words read
    /// last must get the highest sequence number.
    locks: Box<[Stripe]>,
    /// Whether `sync_heaps` has read the whole heap once ([`SentSlots::first_look`]).
    looked: AtomicBool,
}

impl SentSlots {
    pub(crate) fn new(count: u32) -> Self {
        SentSlots {
            count,
            copied: Mutex::new(Vec::new()),
            sent: (0..count.div_ceil(64)).map(|_| AtomicU64::new(0)).collect(),
            locks: (0..STRIPES).map(|_| Stripe(Mutex::new(()))).collect(),
            looked: AtomicBool::new(false),
        }
    }

    /// The heap's slots.
    pub(crate) fn count(&self) -> u32 {
        self.count
    }

    /// The records last seen, held ([`super::sync_heaps`]).
    pub(crate) fn copied_begin(&self, step: usize) -> super::copied::Copied<'_> {
        super::copied::Copied::of(&self.copied, self.count, step)
    }

    /// True once: the first `sync_heaps` of a placed heap reads all of it, not only what the
    /// write watch says was written since the heap was made. The title may have put records
    /// into that memory before it made the heap there, and the console's GPU reads what is in
    /// memory. (The D3D12 path has the same gap: its host heap replays only the creations
    /// queued before it was made.) One pass over the heap: 14 ms for 1.2M slots (vkback's own
    /// whole-heap read, vk47).
    pub(crate) fn first_look(&self) -> bool {
        !self.looked.swap(true, Relaxed)
    }

    /// Slot `index`, at `handle`, to vkback as `HostHeap::mirror` sends it (host.rs, the
    /// `crate::vklive::on() && tag == VIEW_TAG` send, and the one for a made slot that no longer
    /// shows a view): its words when they hold a view; once more when the last words sent held
    /// one and these do not. Empty slots never sent stay out (most of a written page).
    pub(crate) fn send(&self, index: u32, handle: u64) {
        if index >= self.count {
            Self::note_past_end(index, self.count, 1);
            return;
        }
        let _held = self.locks[stripe(index)].0.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the handle is a descriptor slot in title memory, at least 16 bytes.
        let words = unsafe { (handle as *const [u32; 3]).read_unaligned() };
        if let Some(nulled) = self.note(index, words[0] == super::VIEW_TAG) {
            SENT[if nulled { NULLED } else { VIEWS }].fetch_add(1, Relaxed);
            crate::record::slot(handle, words);
        }
    }

    /// Batch version of [`SentSlots::send`] for [`super::sync_heaps`]: acquires one stripe lock
    /// and reserves one contiguous range of loose-read sequence numbers per block run, pushing the
    /// emitted `(handle, seq, words)` entries into `out`.
    pub(crate) fn send_batch(&self, indices: &[u32], start: u64, step: u64, out: &mut Vec<crate::record::Loose>) {
        let mut views = 0u64;
        let mut nulled = 0u64;
        let mut past_end = 0u64;
        let mut first_past_end = None;
        let mut i = 0;
        while i < indices.len() {
            let index = indices[i];
            if index >= self.count {
                first_past_end.get_or_insert(index);
                past_end += 1;
                i += 1;
                continue;
            }
            let s = stripe(index);
            let mut end = i + 1;
            while end < indices.len() && indices[end] < self.count && stripe(indices[end]) == s {
                end += 1;
            }
            let held = self.locks[s].0.lock().unwrap_or_else(|e| e.into_inner());
            let out_start = out.len();
            out.reserve(end - i);
            for &idx in &indices[i..end] {
                let handle = start + u64::from(idx) * step;
                // SAFETY: the handle is a descriptor slot in title memory, at least 16 bytes.
                let words = unsafe { (handle as *const [u32; 3]).read_unaligned() };
                if let Some(is_null) = self.note(idx, words[0] == super::VIEW_TAG) {
                    if is_null {
                        nulled += 1;
                    } else {
                        views += 1;
                    }
                    out.push((handle, 0, words));
                }
            }
            let added = out.len() - out_start;
            if added > 0 {
                // Sequence numbers must be reserved while holding the stripe lock so concurrent
                // `send` calls on the same slot stay strictly ordered by read time.
                let base = crate::record::reserve_loose_seq(added as u64);
                for (k, entry) in out[out_start..].iter_mut().enumerate() {
                    entry.1 = base + k as u64;
                }
            }
            drop(held);
            i = end;
        }
        if views > 0 {
            SENT[VIEWS].fetch_add(views, Relaxed);
        }
        if nulled > 0 {
            SENT[NULLED].fetch_add(nulled, Relaxed);
        }
        if let Some(idx) = first_past_end {
            Self::note_past_end(idx, self.count, past_end);
        }
    }

    fn note_past_end(index: u32, count: u32, n: u64) {
        if SENT[PAST_END].fetch_add(n, Relaxed) == 0 {
            tracing::warn!(index, count, "standalone: a slot past its heap's end is not sent to vkback (counted)");
        }
    }

    /// Notes what slot `index` holds now (a view or not): whether to send it, and if so whether
    /// it is sent to null a view sent before. Callers hold the slot's stripe lock, which gives
    /// exclusive access to its `sent` word.
    fn note(&self, index: u32, view: bool) -> Option<bool> {
        let bit = 1u64 << (index % 64);
        let word = &self.sent[index as usize / 64];
        let cur = word.load(Relaxed);
        let was = cur & bit != 0;
        if view != was {
            word.store(cur ^ bit, Relaxed);
        }
        (view || was).then_some(!view)
    }
}

/// With the frame line: what went to vkback per frame over `frames`.
pub(crate) fn line(frames: f64) {
    let [views, nulled, past] = [0, 1, 2].map(|i| SENT[i].swap(0, Relaxed));
    if views + nulled + past == 0 {
        return;
    }
    tracing::info!(
        "standalone: heap slots sent to vkback per frame: {:.0} holding a view, {:.1} nulled (their view went); {} past a heap's end not sent",
        views as f64 / frames,
        nulled as f64 / frames,
        past
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_are_sent_and_a_slot_that_lost_its_view_once_more() {
        let s = SentSlots::new(130);
        // Never sent and empty: stays out.
        assert_eq!(s.note(129, false), None);
        // A view: sent, every time it is written.
        assert_eq!(s.note(129, true), Some(false));
        assert_eq!(s.note(129, true), Some(false));
        // Its view went: sent once to null it, then left out.
        assert_eq!(s.note(129, false), Some(true));
        assert_eq!(s.note(129, false), None);
        // Neighbours in the same word are their own.
        assert_eq!(s.note(128, false), None);
    }

    #[test]
    fn the_first_look_is_whole_once() {
        let s = SentSlots::new(4);
        assert!(s.first_look());
        assert!(!s.first_look());
    }

    #[test]
    fn send_batch_groups_stripes_tracks_transitions_and_skips_past_end() {
        let count = 1100u32;
        let s = SentSlots::new(count);
        let step = 32u64;
        let mut mem = vec![[0u32; 8]; count as usize];
        let tag = crate::descriptor::VIEW_TAG;
        // Span two stripes (stripe boundary at 1024).
        mem[5] = [tag, 10, 1, 0, 0, 0, 0, 0];
        mem[6] = [0, 0, 0, 0, 0, 0, 0, 0];
        mem[1025] = [tag, 20, 2, 0, 0, 0, 0, 0];
        let start = mem.as_ptr() as u64;

        let mut out = Vec::new();
        s.send_batch(&[5, 6, 1025, 1105], start, step, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!((out[0].0, out[0].2), (start + 5 * step, [tag, 10, 1]));
        assert_eq!((out[1].0, out[1].2), (start + 1025 * step, [tag, 20, 2]));
        assert!(out[0].1 < out[1].1);

        // Clear slot 5 (was a view -> sent once to null it); slot 6 remains empty -> skipped.
        mem[5] = [0u32; 8];
        out.clear();
        s.send_batch(&[5, 6], start, step, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].0, out[0].2), (start + 5 * step, [0, 0, 0]));

        // Slot 5 stays empty -> not sent again.
        out.clear();
        s.send_batch(&[5], start, step, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn concurrent_send_and_send_batch_order_latest_read() {
        let count = 64u32;
        let s = std::sync::Arc::new(SentSlots::new(count));
        let step = 32u64;
        let mut mem = vec![[crate::descriptor::VIEW_TAG, 1, 1, 0, 0, 0, 0, 0]; count as usize];
        let start = mem.as_mut_ptr() as u64;
        let addr_ptr = start as usize;
        let s2 = s.clone();
        let t = std::thread::spawn(move || {
            for k in 0..200u32 {
                s2.send(k % count, addr_ptr as u64 + u64::from(k % count) * step);
            }
        });
        let indices: Vec<u32> = (0..count).collect();
        let mut out = Vec::new();
        for _ in 0..50 {
            out.clear();
            s.send_batch(&indices, start, step, &mut out);
            assert_eq!(out.len(), count as usize);
            assert!(out.windows(2).all(|w| w[0].1 < w[1].1));
        }
        t.join().unwrap();
    }
}
