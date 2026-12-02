//! `VKB_VC_PRIORITY=<start>-<end>[,<start>-<end>...]` (ab, hex title addresses, read once; with
//! [`super::carry`]): the armed blocks in those ranges are copied before every other, and when umem
//! has no room for them, copies of other blocks the GPU does not write are let go to make it
//! (umem `shadow_demote`; their host pages hold the same bytes) and watched again late. A priority
//! block left out of a copy stays armed. Owner vkback; reason: the copy budget is full from the
//! load on, and the structure builder's memory waits armed behind it; this measures what the
//! builder costs with its memory in VRAM. Remove once a policy that orders the budget replaces it.

use super::{Policy, Shadows, St, HEAT_MAX, PAGE};
use std::sync::OnceLock;
use std::time::Instant;

fn ranges() -> &'static [(u64, u64)] {
    static R: OnceLock<Vec<(u64, u64)>> = OnceLock::new();
    R.get_or_init(|| {
        let hex = |s: &str| u64::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok();
        crate::envc!("VKB_VC_PRIORITY")
            .ok()
            .map(|v| v.split(',').filter_map(|r| r.split_once('-')).filter_map(|(a, b)| Some((hex(a)?, hex(b)?))).collect())
            .unwrap_or_default()
    })
}

pub(crate) fn on() -> bool {
    !ranges().is_empty()
}

/// Whether block `b` (title address / 64 KiB) lies in a priority range.
pub(crate) fn first(b: u64) -> bool {
    let a = b * PAGE;
    ranges().iter().any(|&(s, e)| a >= s && a < e)
}

impl Policy {
    /// The priority blocks of the armed queue go to its front, in their order.
    pub(crate) fn priority_front(&mut self) {
        let (p, r): (Vec<u64>, Vec<u64>) = self.armed.drain(..).partition(|&b| first(b));
        self.armed.extend(p);
        self.armed.extend(r);
    }

    /// Room in umem for the priority blocks of `take`: copies of blocks out of the priority ranges
    /// that the GPU does not write are let go until there is.
    pub(crate) fn priority_room(&mut self, m: &dyn Shadows, take: &[(u64, u8)], now: Instant) {
        let need = take.iter().filter(|t| first(t.0)).count() as u64;
        let room = m.room();
        if need <= room {
            return;
        }
        let short = (need - room) as usize;
        let victims: Vec<u64> = self
            .blocks
            .iter()
            .filter(|(b, s)| matches!(s, St::Copied(_)) && !first(**b) && !self.gpu_owned.contains(b) && !self.wet.contains_key(b))
            .map(|(&b, _)| b)
            .take(short)
            .collect();
        let ranges: Vec<(usize, u64)> = victims.iter().map(|&b| ((b * PAGE) as usize, PAGE)).collect();
        m.demote(&ranges);
        for b in victims {
            self.cool(b, HEAT_MAX, now, 3);
            self.priority_let_go += 1;
        }
    }
}
