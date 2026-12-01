//! The list stage of a batch: what of the title's event stream only builds list recordings, split
//! from the renderer so it can run on a thread of its own (vkback-unix `decoder`).
//!
//! The title records its lists on its own threads; their calls and the slot and target records
//! they read arrive interleaved with everything else. Sorting them into per-list recordings
//! (`Rec`s: a copy of each call's arguments and slot reads) touches no backend state, yet it was
//! ~6.5 ms of the renderer's ~48 ms on CPU a present in the settled cell (cpu-perf-1 prof1:
//! `event_inner` without `call_inner`, most of it copies and the allocator). `Decoder` does that
//! part: it keeps the pending slot and target records and the open and closed lists, and hands the
//! renderer a `Decoded` batch: the events it still has to act on, in stream order, each Execute
//! with the slots read before it and its lists' recordings as closed at that point of the stream.
//! The renderer therefore sees exactly the order it saw before; only who builds the recordings
//! changed. A handled batch goes back to the decoder (`reuse`), which frees or reuses its buffers:
//! what one thread allocates the same thread frees.
//!
//! Reference (rule 9): victory-gpu has no such stage, its lists are recorded into host lists on
//! the title's threads (host.rs `HostList`); vkd3d-proton likewise records on the caller's thread.
//! vkback replays the calls at Execute, so the recording is ours to build, and the title's
//! threads already deliver it in parallel.

use super::*;
use std::ops::Range;

/// One event of a batch that the renderer acts on.
pub(super) enum Item {
    /// Handled from the batch's bytes: creations, releases, written title memory, calls that are
    /// not a list's (`at`: the payload).
    Event { kind: u8, seq: u64, at: Range<usize> },
    /// An Execute (`at`: its payload) with the slots read before it (victory-gpu's index slots)
    /// and, per list it names, the recording closed when the Execute came (None: not closed).
    Execute { seq: u64, at: Range<usize>, slots: Vec<SlotRead>, lists: Vec<Option<Arc<Vec<Rec>>>> },
}

/// A batch after the list stage.
pub struct Decoded {
    pub(super) bytes: Vec<u8>,
    pub(super) items: Vec<Item>,
    /// Events, calls, slot-read events, list calls in the batch.
    pub(super) counts: [u64; 4],
    /// The decoder's time for it.
    pub(super) took: std::time::Duration,
}

impl Decoded {
    /// The batch's size as the title sent it.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

/// Slot reads of one call above this many are handed over without a copy (`Decoder::take_slots`).
const BIG_SLOTS: usize = 512;

#[derive(Default)]
pub struct Decoder {
    pending: Vec<SlotRead>,
    pending_targets: Vec<(u64, [u8; TargetRecord::SIZE])>,
    open: HashMap<u64, Vec<Rec>>,
    /// Closed lists' recordings, shared with the Executes that name them (`Item::Execute`) and the
    /// parts of them a queue holds (`Held::Part`): a Reset records into another Vec while those
    /// still read the old one.
    closed: HashMap<u64, Arc<Vec<Rec>>>,
    /// Emptied slot-read buffers of re-recorded lists, for the next calls' records: a fresh
    /// buffer per call and its free at the list's next recording were most of the renderer's
    /// allocator time (perf-2 p16). At most `SLOT_POOL` kept.
    slot_pool: Vec<Vec<SlotRead>>,
    /// Buffers of an Execute's index slots (tens of thousands of reads), for `pending` to fill
    /// again: taken whole, so those reads are not copied. Kept apart from `slot_pool`, whose
    /// buffers stay with a call's record for a frame or longer and must stay small.
    big_pool: Vec<Vec<SlotRead>>,
    /// Emptied recordings whose list was not the next to be reset.
    list_pool: Vec<Vec<Rec>>,
    /// Emptied item lists of handled batches.
    item_pool: Vec<Vec<Item>>,
}

impl Decoder {
    /// A batch's events (kind u8, seq u64, len u32, payload, as in `events.bin`) through the list
    /// stage.
    pub fn decode(&mut self, bytes: Vec<u8>) -> Decoded {
        let t0 = std::time::Instant::now();
        let mut items = self.item_pool.pop().unwrap_or_default();
        let mut counts = [0u64; 4];
        let mut at = 0;
        while bytes.len() - at >= 13 {
            let kind = bytes[at];
            let seq = u64::from_le_bytes(bytes[at + 1..at + 9].try_into().unwrap());
            let len = u32::from_le_bytes(bytes[at + 9..at + 13].try_into().unwrap()) as usize;
            if bytes.len() - at < 13 + len {
                break;
            }
            let range = at + 13..at + 13 + len;
            self.event(kind, seq, &bytes[range.clone()], range, &mut items, &mut counts);
            at += 13 + len;
        }
        Decoded { bytes, items, counts, took: t0.elapsed() }
    }

    fn event(&mut self, kind: u8, seq: u64, payload: &[u8], at: Range<usize>, items: &mut Vec<Item>, counts: &mut [u64; 4]) {
        counts[0] += 1;
        if kind == vicrec::event::SLOTS {
            self.pending.reserve(payload.len() / 20);
            for c in payload.chunks_exact(20) {
                let w = |i: usize| u32::from_le_bytes(c[8 + i * 4..12 + i * 4].try_into().unwrap());
                self.pending.push(SlotRead { addr: u64::from_le_bytes(c[..8].try_into().unwrap()), words: [w(0), w(1), w(2)] });
            }
            counts[2] += (payload.len() / 20) as u64;
            return;
        }
        if kind == vicrec::event::WRITTEN {
            items.push(Item::Event { kind, seq, at });
            return;
        }
        match (Event { kind, seq, payload }).parse() {
            Parsed::Gone(id) => {
                // (Its recordings go with it; the renderer does the rest.)
                if let Some(v) = self.open.remove(&id) {
                    self.spare(v);
                }
                if let Some(v) = self.closed.remove(&id) {
                    self.spent(v);
                }
                items.push(Item::Event { kind, seq, at });
            }
            Parsed::Memory { addr, data } if data.len() == 12 => {
                counts[2] += 1;
                let w = |i: usize| u32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap());
                self.pending.push(SlotRead { addr, words: [w(0), w(1), w(2)] });
            }
            // A target record as the list call after it read it (victory-gpu `record::target`).
            Parsed::Memory { addr, data } if data.len() == TargetRecord::SIZE => {
                self.pending_targets.push((addr, data.try_into().unwrap()));
            }
            Parsed::Call { entry, this, args } => {
                counts[1] += 1;
                if entry < 100 {
                    self.list_call(seq, entry, this, args, counts);
                    return;
                }
                // Not a list's call: the records read before it are not a list's either. Only an
                // Execute's are used (the slots victory-gpu brought its host heaps up to date with).
                self.pending_targets.clear();
                if entry == Entry::Execute as u16 {
                    let lists = match decode::decode_call(entry, this, args) {
                        Ok(decode::CallRec { call: Call::Execute { lists }, .. }) => lists.iter().map(|l| self.closed.get(l).cloned()).collect(),
                        _ => Vec::new(),
                    };
                    let slots = self.take_slots();
                    items.push(Item::Execute { seq, at, slots, lists });
                } else {
                    self.pending.clear();
                    items.push(Item::Event { kind, seq, at });
                }
            }
            Parsed::Create { .. } => items.push(Item::Event { kind, seq, at }),
            _ => {}
        }
    }

    /// A list's call: into its open recording, with the slot and target records read before it.
    fn list_call(&mut self, seq: u64, entry: u16, this: u64, args: &[u8], counts: &mut [u64; 4]) {
        let Some(e) = Entry::from_u16(entry) else {
            self.pending.clear();
            self.pending_targets.clear();
            return;
        };
        let slots = self.take_slots();
        let targets = if self.pending_targets.is_empty() { Vec::new() } else { let v = self.pending_targets.clone(); self.pending_targets.clear(); v };
        let rec = Rec { seq, entry, this, args: Args::new(args), slots, targets };
        match e {
            Entry::ListReset => {
                // The list's previous recording is gone with the reset (D3D12: a list is
                // executed only closed, and Reset begins a new recording), so its buffers
                // are reused rather than freed once the new one closes. One an Execute or a
                // held part still reads comes back later (`reuse`); a spare one is taken then.
                let mut v = self.closed.remove(&this).and_then(|old| Arc::try_unwrap(old).ok()).map(|old| self.recycle(old)).or_else(|| self.list_pool.pop()).unwrap_or_default();
                v.push(rec);
                if let Some(stale) = self.open.insert(this, v) {
                    self.spare(stale);
                }
            }
            Entry::ListClose => {
                let mut v = self.open.remove(&this).unwrap_or_default();
                v.push(rec);
                self.closed.insert(this, Arc::new(v));
            }
            // (Their work comes as the plain call they make, recorded after them. Not so DispatchX,
            // which victory-gpu runs itself, with its flags.)
            Entry::ListResetX | Entry::CopyResourceX | Entry::CopyTextureRegionX => self.give_back(rec),
            _ => match self.open.get_mut(&this) {
                Some(v) => v.push(rec),
                None => self.give_back(rec),
            },
        }
        counts[3] += 1;
    }

    /// The slot reads pending, for the call that read them. A few are copied into a recycled
    /// buffer (`slot_pool`), so `pending` keeps its capacity; many (an Execute's index slots) are
    /// handed over as they are and `pending` goes on in a buffer of that size (`big_pool`).
    fn take_slots(&mut self) -> Vec<SlotRead> {
        if self.pending.is_empty() {
            return Vec::new();
        }
        if self.pending.len() > BIG_SLOTS {
            let next = self.big_pool.pop().unwrap_or_default();
            return std::mem::replace(&mut self.pending, next);
        }
        let mut v = self.slot_pool.pop().unwrap_or_default();
        v.extend_from_slice(&self.pending);
        self.pending.clear();
        v
    }

    /// A slot-read buffer no record needs any more.
    fn keep_slots(&mut self, mut v: Vec<SlotRead>) {
        const SLOT_POOL: usize = 1 << 16;
        const BIG_POOL: usize = 64;
        v.clear();
        if v.capacity() > BIG_SLOTS {
            if self.big_pool.len() < BIG_POOL {
                self.big_pool.push(v);
            }
        } else if v.capacity() > 0 && self.slot_pool.len() < SLOT_POOL {
            self.slot_pool.push(v);
        }
    }

    /// A record that goes into no recording: its buffers stay.
    fn give_back(&mut self, r: Rec) {
        self.keep_slots(r.slots);
    }

    /// Empties a list's records, keeping their slot-read buffers; returns the empty list.
    fn recycle(&mut self, mut old: Vec<Rec>) -> Vec<Rec> {
        for r in old.drain(..) {
            self.keep_slots(r.slots);
        }
        old
    }

    /// A recording nothing records into any more: emptied and kept for a later list.
    fn spare(&mut self, v: Vec<Rec>) {
        const LIST_POOL: usize = 1024;
        let v = self.recycle(v);
        if v.capacity() > 0 && self.list_pool.len() < LIST_POOL {
            self.list_pool.push(v);
        }
    }

    /// A closed recording one holder is done with: reused if that was the last.
    fn spent(&mut self, v: Arc<Vec<Rec>>) {
        if let Ok(v) = Arc::try_unwrap(v) {
            self.spare(v);
        }
    }

    /// Takes a batch the renderer has handled: its buffers are reused or freed here, on the thread
    /// that made them.
    pub fn reuse(&mut self, d: Decoded) {
        const ITEM_POOL: usize = 64;
        let mut items = d.items;
        for i in items.drain(..) {
            if let Item::Execute { slots, lists, .. } = i {
                self.keep_slots(slots);
                for l in lists.into_iter().flatten() {
                    self.spent(l);
                }
            }
        }
        if self.item_pool.len() < ITEM_POOL {
            self.item_pool.push(items);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(out: &mut Vec<u8>, kind: u8, seq: u64, payload: &[u8]) {
        out.push(kind);
        out.extend_from_slice(&seq.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(payload);
    }

    fn call(out: &mut Vec<u8>, seq: u64, entry: u16, this: u64, args: &[u8]) {
        let mut p = entry.to_le_bytes().to_vec();
        p.extend_from_slice(&this.to_le_bytes());
        p.extend_from_slice(args);
        ev(out, vicrec::event::CALL, seq, &p);
    }

    fn slots(out: &mut Vec<u8>, seq: u64, n: u64) {
        let mut p = vec![];
        for i in 0..n {
            p.extend_from_slice(&(0x1000 + 32 * i).to_le_bytes());
            for w in [i as u32, 7, 9] {
                p.extend_from_slice(&w.to_le_bytes());
            }
        }
        ev(out, vicrec::event::SLOTS, seq, &p);
    }

    fn execute(out: &mut Vec<u8>, seq: u64, queue: u64, lists: &[u64]) {
        let mut a = (lists.len() as u32).to_le_bytes().to_vec();
        a.extend_from_slice(&(8 * lists.len() as u32).to_le_bytes());
        for l in lists {
            a.extend_from_slice(&l.to_le_bytes());
        }
        call(out, seq, Entry::Execute as u16, queue, &a);
    }

    /// Two lists recorded interleaved (as the title's threads deliver them), then an Execute of
    /// both and of one never closed: the renderer gets the Execute with each list's calls in the
    /// list's own order, each call with the slot reads that came before it, and the slots read
    /// before the Execute itself; a list call makes no item.
    #[test]
    fn an_execute_brings_its_lists_as_closed_and_its_own_slots() {
        let (a, b, never) = (0xA0u64, 0xB0u64, 0xC0u64);
        let mut s = vec![];
        call(&mut s, 1, Entry::ListReset as u16, a, &[0; 16]);
        call(&mut s, 2, Entry::ListReset as u16, b, &[0; 16]);
        slots(&mut s, 3, 2);
        call(&mut s, 4, Entry::Draw as u16, a, &[1; 16]);
        call(&mut s, 5, Entry::Draw as u16, b, &[2; 16]);
        slots(&mut s, 6, 3);
        call(&mut s, 7, Entry::Draw as u16, b, &[3; 16]);
        call(&mut s, 8, Entry::ListClose as u16, b, &[]);
        call(&mut s, 9, Entry::ListClose as u16, a, &[]);
        slots(&mut s, 10, 5);
        execute(&mut s, 11, 0x900, &[a, never, b]);
        call(&mut s, 12, Entry::Signal as u16, 0x900, &[0; 16]);
        let mut dec = Decoder::default();
        let d = dec.decode(s);
        assert_eq!(d.items.len(), 2);
        let Item::Execute { seq, slots, lists, at } = &d.items[0] else { panic!("the first item is the Execute") };
        assert_eq!((*seq, slots.len()), (11, 5));
        assert!(matches!(decode::decode_call(Entry::Execute as u16, 0x900, &d.bytes[at.clone()][10..]).unwrap().call, Call::Execute { lists } if lists == [a, never, b]));
        let seqs = |i: usize| lists[i].as_ref().map(|l| l.iter().map(|r| (r.seq, r.slots.len())).collect::<Vec<_>>());
        assert_eq!(seqs(0), Some(vec![(1, 0), (4, 2), (9, 0)]));
        assert_eq!(seqs(1), None);
        assert_eq!(seqs(2), Some(vec![(2, 0), (5, 0), (7, 3), (8, 0)]));
        assert!(matches!(&d.items[1], Item::Event { seq: 12, .. }));
        // Events, calls, slot reads, list calls.
        assert_eq!(d.counts, [12, 9, 10, 7]);
    }

    /// A list reset while an Execute still holds its last recording records into another buffer:
    /// the Execute's copy is not changed under the renderer, and a list executed twice without a
    /// new recording comes with the same one. A released list is no longer executable.
    #[test]
    fn a_reset_leaves_the_recording_an_execute_holds() {
        let a = 0xA0u64;
        let mut s = vec![];
        call(&mut s, 1, Entry::ListReset as u16, a, &[0; 16]);
        call(&mut s, 2, Entry::Draw as u16, a, &[1; 16]);
        call(&mut s, 3, Entry::ListClose as u16, a, &[]);
        execute(&mut s, 4, 0x900, &[a]);
        execute(&mut s, 5, 0x900, &[a]);
        call(&mut s, 6, Entry::ListReset as u16, a, &[0; 16]);
        call(&mut s, 7, Entry::ListClose as u16, a, &[]);
        execute(&mut s, 8, 0x900, &[a]);
        ev(&mut s, vicrec::event::GONE, 9, &a.to_le_bytes());
        execute(&mut s, 10, 0x900, &[a]);
        let mut dec = Decoder::default();
        let d = dec.decode(s);
        let lens: Vec<Option<usize>> = d.items.iter().filter_map(|i| match i {
            Item::Execute { lists, .. } => Some(lists[0].as_ref().map(|l| l.len())),
            _ => None,
        }).collect();
        assert_eq!(lens, vec![Some(3), Some(3), Some(2), None]);
        let (Item::Execute { lists: l0, .. }, Item::Execute { lists: l1, .. }) = (&d.items[0], &d.items[1]) else { panic!() };
        assert!(Arc::ptr_eq(l0[0].as_ref().unwrap(), l1[0].as_ref().unwrap()));
        // The handled batch's buffers come back and are used again.
        dec.reuse(d);
        assert_eq!(dec.list_pool.len(), 2);
        assert_eq!(dec.item_pool.len(), 1);
    }

    /// Many slot reads before an Execute are handed over, not copied; a few are copied and
    /// `pending` keeps its buffer. Slots read before a call that is no list's and no Execute are
    /// not the next call's.
    #[test]
    fn slot_reads_go_to_the_call_after_them() {
        let mut s = vec![];
        slots(&mut s, 1, BIG_SLOTS as u64 + 1);
        execute(&mut s, 2, 0x900, &[]);
        slots(&mut s, 3, 4);
        call(&mut s, 4, Entry::Signal as u16, 0x900, &[0; 16]);
        execute(&mut s, 5, 0x900, &[]);
        let mut dec = Decoder::default();
        let d = dec.decode(s);
        let n: Vec<usize> = d.items.iter().filter_map(|i| match i {
            Item::Execute { slots, .. } => Some(slots.len()),
            _ => None,
        }).collect();
        assert_eq!(n, vec![BIG_SLOTS + 1, 0]);
        dec.reuse(d);
        assert_eq!(dec.big_pool.len(), 1);
    }
}
