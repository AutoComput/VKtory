//! The title's GPU-only views (its view spaces of console protection 0x800, which umem maps with
//! `pool_view_gpu_only`): pool pages shown there are memory the title's CPU never reaches through
//! that address, read by the GPU at addresses its programs compute (pointers read out of memory),
//! which no resource or view names to the policy.
//!
//! - `VKB_GPU_VIEW_READS=1` (ab, off by default): every block shown there is a read candidate as it
//!   is shown ([`super::Policy::reads`]: watched, guarded, copied once its guard is up). CPU writes
//!   through the pages' other views reach the copy as for any candidate (the guard covers every
//!   view of the pages). What the GPU writes there through computed addresses stays in the copy.
//! - `VKB_GPU_VIEW_COVER=1` (debug, off by default): every [`EVERY`] a vk.log line per stretch of
//!   those spaces (`vram cover:`): the blocks shown, how many show a VRAM copy (by address and by
//!   pool block), and the policy's state for the rest.

use super::{Policy, St};
use crate::fx::HashSet;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Spaces are kept as the 64 MiB stretches they were shown in.
const GRANULE: u64 = 64 << 20;
const EVERY: Duration = Duration::from_secs(10);
const PAGE: u64 = crate::texwatch::PAGE;

#[derive(Default)]
struct Views {
    granules: BTreeSet<u64>,
    /// [`reads_on`]: shown since the last tick.
    fresh: Vec<(u64, u64)>,
    calls: u64,
    bytes: u64,
    first: Option<Instant>,
    last_line: Option<Instant>,
}

static VIEWS: Mutex<Views> = Mutex::new(Views { granules: BTreeSet::new(), fresh: Vec::new(), calls: 0, bytes: 0, first: None, last_line: None });

fn views() -> std::sync::MutexGuard<'static, Views> {
    VIEWS.lock().unwrap_or_else(|e| e.into_inner())
}

/// `VKB_GPU_VIEW_READS=1`.
pub(crate) fn reads_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::envc!("VKB_GPU_VIEW_READS").is_ok_and(|v| v.trim() == "1"))
}

/// `VKB_GPU_VIEW_COVER=1`.
fn cover_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::envc!("VKB_GPU_VIEW_COVER").is_ok_and(|v| v.trim() == "1"))
}

/// Pool bytes are shown at `[at, at + len)` for the GPU only (vkback-unix, `OP_POOL_VIEW` with
/// `POOL_VIEW_GPU_ONLY`), after umem mapped them.
pub fn shown(at: u64, len: u64) {
    if len == 0 || !(reads_on() || cover_on()) {
        return;
    }
    let mut v = views();
    v.first.get_or_insert_with(Instant::now);
    v.granules.extend(at / GRANULE..(at + len).div_ceil(GRANULE));
    v.calls += 1;
    v.bytes += len;
    if reads_on() {
        v.fresh.push((at, len));
    }
}

/// The stretches of the spaces shown so far, merged.
fn stretches(granules: &BTreeSet<u64>) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = Vec::new();
    for &g in granules {
        match out.last_mut() {
            Some(l) if l.1 == g * GRANULE => l.1 += GRANULE,
            _ => out.push((g * GRANULE, (g + 1) * GRANULE)),
        }
    }
    out
}

/// A stretch's counts.
#[derive(Default)]
struct Cover {
    shown: u64,
    copied: u64,
    pool: HashSet<u64>,
    pool_copied: HashSet<u64>,
    not_copyable: u64,
    /// Of the blocks without a copy: watching, armed, copied (umem let go), written lately, GPU
    /// written (by `WHY`), pages GPU-written at another address, held at another address, unknown.
    watching: u64,
    armed: u64,
    stale: u64,
    hot: u64,
    wet: [u64; super::WHYS],
    wet_pages: u64,
    elsewhere: u64,
    unknown: u64,
}

impl Policy {
    fn cover_one(&self, c: &mut Cover, a: u64, back: u64, copyable: bool, copied: bool) {
        c.shown += 1;
        c.pool.insert(back);
        if copied {
            c.copied += 1;
            c.pool_copied.insert(back);
            return;
        }
        if !copyable {
            c.not_copyable += 1;
        }
        let b = a / PAGE;
        if let Some(&why) = self.wet.get(&b) {
            c.wet[why as usize] += 1;
            return;
        }
        match self.blocks.get(&b) {
            Some(St::Watching(..)) => c.watching += 1,
            Some(St::Armed(_)) => c.armed += 1,
            Some(St::Copied(_)) => c.stale += 1,
            Some(St::Hot(_)) => c.hot += 1,
            None if self.wet_backing.contains(&back) => c.wet_pages += 1,
            None if self.by_backing.contains_key(&back) => c.elsewhere += 1,
            None => c.unknown += 1,
        }
    }
}

impl crate::VulkanBackend {
    /// At `vc_tick`: the blocks shown in GPU-only views since the last tick become read candidates
    /// ([`reads_on`]); with [`cover_on`], the coverage line when due.
    pub(crate) fn gpu_view_tick(&mut self) -> Option<String> {
        if !(reads_on() || cover_on()) || self.tm.is_none() {
            return None;
        }
        let (fresh, due) = {
            let mut v = views();
            let now = Instant::now();
            let due = cover_on() && !v.granules.is_empty() && v.last_line.is_none_or(|t| now.duration_since(t) >= EVERY);
            if due {
                v.last_line = Some(now);
            }
            let due = due.then(|| (stretches(&v.granules), v.calls, v.bytes, v.first.map_or(0.0, |t| now.duration_since(t).as_secs_f64())));
            (std::mem::take(&mut v.fresh), due)
        };
        for (a, l) in fresh {
            self.vc_reads(a, l);
        }
        let (stretches, calls, bytes, secs) = due?;
        let t = self.tm.as_ref()?;
        let mut line = format!("vram cover: GPU-only views, {secs:.0} s since the first: {calls} shown ({} MB); umem holds {} copies; policy {}", bytes >> 20, t.m.stats().shadow_blocks, if self.vc.full.is_some() { "full (no copy fitted lately)" } else { "not full" });
        for (s, e) in stretches {
            let mut c = Cover::default();
            for (a, back, copyable, copied) in t.m.shadow_cover(s as usize, e - s) {
                self.vc.cover_one(&mut c, a, back, copyable, copied);
            }
            let wet: Vec<String> = Policy::WHY.iter().zip(c.wet).filter(|w| w.1 != 0).map(|(w, n)| format!("{w} {n}")).collect();
            let _ = write!(
                line,
                "\nvram cover: {s:#x}..{e:#x}: shown {} blocks ({} MB), {} pool blocks; VRAM copy {} blocks, {} pool blocks ({} MB); without: not copyable here {}, watching {}, armed {}, copy gone {}, written lately {}, GPU-written {} ({}), pages GPU-written elsewhere {}, held at another address {}, unknown {}",
                c.shown, (c.shown * PAGE) >> 20, c.pool.len(), c.copied, c.pool_copied.len(), (c.pool_copied.len() as u64 * PAGE) >> 20,
                c.not_copyable, c.watching, c.armed, c.stale, c.hot, c.wet.iter().sum::<u64>(), wet.join(", "), c.wet_pages, c.elsewhere, c.unknown
            );
        }
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stretches_join_neighbouring_granules() {
        let g: BTreeSet<u64> = [3, 4, 5, 9].into_iter().collect();
        assert_eq!(stretches(&g), vec![(3 * GRANULE, 6 * GRANULE), (9 * GRANULE, 10 * GRANULE)]);
    }
}
