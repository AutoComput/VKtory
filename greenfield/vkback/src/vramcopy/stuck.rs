//! `VKB_VC_STUCK=1` (debug, off by default): why blocks stay watched without being armed
//! ([`super::carry`]). Each `vram copies:` line gets the guard requests with a report sent and the
//! blocks they armed since the start, and the blocks still waiting for their report after
//! [`super::STUCK`]: how many are not mapped now, by 4 GiB of title address, and the first few;
//! and the copied and armed blocks by 4 GiB, with how many of them the GPU writes ([`super::owned`]).
//! The PE side's half is its `vkback guard reports:` line (victory-gpu `watch::live`).

use super::{PAGE, Policy, St, STUCK};
use crate::fx::HashSet;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Instant;

/// `VKB_VC_STUCK=1`.
pub(crate) fn stuck_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::envc!("VKB_VC_STUCK").is_ok_and(|v| v.trim() == "1"))
}

impl Policy {
    pub(super) fn stuck_line(&self, now: Instant, backing: &dyn Fn(u64) -> Option<(u64, u64)>) -> String {
        let mut stuck: Vec<u64> = self.blocks.iter().filter_map(|(&b, st)| match st {
            St::Watching(t, _) if now.duration_since(*t) > STUCK => Some(b),
            _ => None,
        }).collect();
        stuck.sort_unstable();
        let unmapped = stuck.iter().filter(|&&b| backing(b * PAGE).is_none()).count();
        let mut by_4g: BTreeMap<u64, u64> = BTreeMap::new();
        for &b in &stuck {
            *by_4g.entry(b * PAGE >> 32).or_default() += 1;
        }
        let mut line = format!("; stuck: guard requests with a report {} blocks, armed by a report {}; waiting over {} s {} (not mapped now {unmapped}), by 4 GiB:", self.asked, self.arms, STUCK.as_secs(), stuck.len());
        for (g, n) in by_4g {
            let _ = write!(line, " {:#x} {n}", g << 32);
        }
        line += ", first:";
        for &b in stuck.iter().take(8) {
            let _ = write!(line, " {:#x}", b * PAGE);
        }
        // What holds the copy budget and what waits for it: copied and armed blocks by 4 GiB of
        // title address, as (all, of them GPU-written candidates of [`super::owned`], backing
        // blocks not counted at a lower address before: umem holds one copy per backing block).
        let mut held: BTreeMap<u64, [[u64; 3]; 2]> = BTreeMap::new();
        let mut backs: HashSet<u64> = HashSet::default();
        let mut sorted: Vec<(u64, St)> = self.blocks.iter().map(|(&b, &st)| (b, st)).collect();
        sorted.sort_unstable_by_key(|e| e.0);
        for (b, st) in sorted {
            let i = match st {
                St::Copied(_) => 0,
                St::Armed(_) => 1,
                _ => continue,
            };
            let own = backing(b * PAGE).is_none_or(|(x, _)| backs.insert(x / PAGE));
            let e = &mut held.entry(b * PAGE >> 32).or_default()[i];
            e[0] += 1;
            e[1] += u64::from(self.gpu_owned.contains(&b));
            e[2] += u64::from(own);
        }
        line += "; copied / armed (of them GPU-written, own backing) by 4 GiB:";
        for (g, [c, a]) in held {
            let _ = write!(line, " {:#x} {} ({}, {}) / {} ({}, {})", g << 32, c[0], c[1], c[2], a[0], a[1], a[2]);
        }
        line
    }
}
