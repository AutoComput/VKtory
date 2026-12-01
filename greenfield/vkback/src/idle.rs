//! The textures no slot names (`VulkanBackend::unnamed`): since when and from which frame, with a
//! queue by age for each memory, so the idle sweep (`residency.rs` `let_go`) walks the oldest entries
//! of the memory it frees and stops once it freed enough, instead of collecting and sorting every
//! unnamed texture at each present and skipping those in the other memory (17 s of renderer time in
//! a 6-minute session with ~35k textures in GTT: docs/learnings/tex-letgo.md, "The sweep's own cost").
//!
//! Entries are entered at `Instant::now()`, so a queue in entry order is a queue by age. Removing an
//! entry, or entering it again, leaves its old queue entry stale (its number is not the id's current
//! one); a walk drops stale entries when it reaches them, and a queue is compacted once it holds more
//! than twice the live entries plus 4,096. Entering and removing cost a push and a map change.
//!
//! An entry is filed under the memory its image was in when it was entered (`Mem`). Every image of a
//! texture goes in through `image_made` (residency.rs), which enters it again, so the memory is the
//! image's own. The sweep still checks the image's memory at each visit, as before; a texture without
//! an image is filed as VRAM (the VRAM sweep drops it at its visit, as any sweep did before).

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

/// Which memory an unnamed texture's image is in, for the sweep that frees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mem {
    Vram = 0,
    Gtt = 1,
}

/// The unnamed textures: id -> (since, frame, memory, number of its queue entry), and per memory the
/// queue of (number, since, id) in entry order (numbers grow along a queue).
#[derive(Default)]
pub(crate) struct Unnamed {
    by_id: HashMap<u64, (Instant, u64, Mem, u64)>,
    queues: [VecDeque<(u64, Instant, u64)>; 2],
    next: u64,
}

impl Unnamed {
    pub(crate) fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.by_id.len()
    }

    /// `id` is unnamed from `at` (frame `frame`), its image in `mem`; replaces an earlier entry. `at` is
    /// never before an earlier entry's (the callers pass `Instant::now()`): the queue order is the age order.
    pub(crate) fn insert(&mut self, id: u64, at: Instant, frame: u64, mem: Mem) {
        let n = self.next;
        self.next += 1;
        self.by_id.insert(id, (at, frame, mem, n));
        let q = &mut self.queues[mem as usize];
        assert!(q.back().is_none_or(|b| b.1 <= at), "unnamed texture {id:#x} entered before an earlier entry's time");
        q.push_back((n, at, id));
        if q.len() > 2 * self.by_id.len() + 4096 {
            // A walk's cursor is a number, not a position: it stays good across this.
            let by_id = &self.by_id;
            q.retain(|&(n, _, id)| by_id.get(&id).is_some_and(|e| e.3 == n));
        }
    }

    /// Whether `id` was unnamed. Its queue entry goes stale (dropped when a walk reaches it).
    pub(crate) fn remove(&mut self, id: u64) -> bool {
        self.by_id.remove(&id).is_some()
    }

    /// A copy read `id`: idle from `at` (frame `frame`) on, if it is unnamed.
    pub(crate) fn touch(&mut self, id: u64, at: Instant, frame: u64) {
        if let Some(&(_, _, mem, _)) = self.by_id.get(&id) {
            self.insert(id, at, frame, mem);
        }
    }

    /// The oldest live entry in `mem` after the one numbered `after` (None: from the start) unnamed at
    /// `cut` or earlier: (number, id, frame). Drops the stale entries at the front of the queue.
    pub(crate) fn next_idle(&mut self, mem: Mem, after: Option<u64>, cut: Instant) -> Option<(u64, u64, u64)> {
        let (by_id, q) = (&self.by_id, &mut self.queues[mem as usize]);
        let live = |&(n, _, id): &(u64, Instant, u64)| by_id.get(&id).is_some_and(|e| e.3 == n);
        while q.front().is_some_and(|f| !live(f)) {
            q.pop_front();
        }
        let from = after.map_or(0, |a| q.partition_point(|e| e.0 <= a));
        q.range(from..).take_while(|e| e.1 <= cut).find(|e| live(e)).map(|e| (e.0, e.2, by_id[&e.2].1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// The walk of `let_go` before the queues: every entry idle long enough, sorted by (since, id),
    /// those of the other memory skipped. The queues must give the same ids in the same order.
    fn sorted_scan(all: &HashMap<u64, (Instant, Mem)>, mem: Mem, cut: Instant) -> Vec<u64> {
        let mut v: Vec<(Instant, u64)> = all.iter().filter(|e| e.1.1 == mem && e.1.0 <= cut).map(|(&id, e)| (e.0, id)).collect();
        v.sort_unstable();
        v.into_iter().map(|e| e.1).collect()
    }

    fn walk(u: &mut Unnamed, mem: Mem, cut: Instant) -> Vec<u64> {
        let mut out = vec![];
        let mut after = None;
        while let Some((n, id, _)) = u.next_idle(mem, after, cut) {
            out.push(id);
            after = Some(n);
        }
        out
    }

    /// Entered, entered again, touched and removed in time order (as the call sites do): the walk
    /// gives what the sort over the live entries gave, for both memories and several cuts, also
    /// across compactions.
    #[test]
    fn walks_the_idle_entries_of_one_memory_oldest_first() {
        let t0 = Instant::now();
        let mut u = Unnamed::default();
        let mut all: HashMap<u64, (Instant, Mem)> = HashMap::new();
        let mut t = 0u64;
        for step in 0..30_000u64 {
            let id = (step * 7919) % 900;
            let at = t0 + Duration::from_micros(t);
            t += 1 + step % 3;
            match step % 5 {
                0 | 1 => {
                    let mem = if (step / 5) % 3 == 0 { Mem::Gtt } else { Mem::Vram };
                    u.insert(id, at, step, mem);
                    all.insert(id, (at, mem));
                }
                2 => {
                    u.touch(id, at, step);
                    if let Some(e) = all.get_mut(&id) {
                        e.0 = at;
                    }
                }
                _ => {
                    assert_eq!(u.remove(id), all.remove(&id).is_some());
                }
            }
            if step % 997 == 0 {
                for frac in [0u64, 3, 7, 10] {
                    let cut = t0 + Duration::from_micros(t * frac / 10);
                    for mem in [Mem::Vram, Mem::Gtt] {
                        assert_eq!(walk(&mut u, mem, cut), sorted_scan(&all, mem, cut), "step {step}, cut {frac}/10, {mem:?}");
                    }
                }
            }
        }
        assert_eq!(u.len(), all.len());
        // The stale entries are bounded (compaction), whatever the churn.
        assert!(u.queues.iter().all(|q| q.len() <= 2 * all.len() + 4096 + 1), "queues {} + {}", u.queues[0].len(), u.queues[1].len());
    }

    #[test]
    fn entered_again_in_the_other_memory_moves_and_touch_keeps_the_memory() {
        let t0 = Instant::now();
        let s = |n| t0 + Duration::from_millis(n);
        let mut u = Unnamed::default();
        u.insert(1, s(0), 5, Mem::Vram);
        u.insert(2, s(1), 5, Mem::Gtt);
        // Entered again (its image made again, now in GTT): one entry, in the new memory.
        u.insert(1, s(2), 6, Mem::Gtt);
        assert_eq!(u.len(), 2);
        assert_eq!(walk(&mut u, Mem::Vram, s(100)), Vec::<u64>::new());
        assert_eq!(walk(&mut u, Mem::Gtt, s(100)), vec![2, 1]);
        assert_eq!(u.next_idle(Mem::Gtt, None, s(100)).map(|e| (e.1, e.2)), Some((2, 5)));
        // A copy read 2: idle from now on, in the same memory.
        u.touch(2, s(10), 9);
        assert_eq!(walk(&mut u, Mem::Gtt, s(5)), vec![1]);
        assert_eq!(walk(&mut u, Mem::Gtt, s(100)), vec![1, 2]);
        // Not unnamed: nothing to touch.
        u.touch(3, s(11), 9);
        assert_eq!(u.len(), 2);
        assert!(u.remove(2));
        assert!(!u.remove(2));
        assert!(u.remove(1));
        assert!(u.is_empty());
        assert_eq!(walk(&mut u, Mem::Gtt, s(100)), Vec::<u64>::new());
    }

    /// The sweep removes entries while it walks: the cursor goes on after the removed one.
    #[test]
    fn removing_the_visited_entry_keeps_the_walk_going() {
        let t0 = Instant::now();
        let mut u = Unnamed::default();
        for id in 0..10u64 {
            u.insert(id, t0 + Duration::from_millis(id), id, Mem::Vram);
        }
        let cut = t0 + Duration::from_secs(1);
        let (mut after, mut seen) = (None, vec![]);
        while let Some((n, id, _)) = u.next_idle(Mem::Vram, after, cut) {
            seen.push(id);
            if id % 2 == 0 {
                u.remove(id);
            }
            after = Some(n);
        }
        assert_eq!(seen, (0..10).collect::<Vec<_>>());
        assert_eq!(walk(&mut u, Mem::Vram, cut), vec![1, 3, 5, 7, 9]);
    }
}
