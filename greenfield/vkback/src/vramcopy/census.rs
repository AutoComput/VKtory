//! `VKB_WRITE_CENSUS=1` (diagnostic, off by default): which title memory both processors write. The question it
//! answers: which of the title's allocations hold buffers the GPU writes through unordered access, and whether the
//! CPU writes them too, so that such memory can be placed once, at allocation, where both reach it.
//!
//! vkback's half: the ranges registered as GPU-written ([`super::Policy::WHY`] reasons 0 "unordered views", 4
//! "buffers made for unordered access", 6 "stores by address", 1 "copies"), merged per reason, and the CPU write
//! reports (`vc_written`) per 64 KiB block, each counted as one report per block it reaches. A report is counted
//! "before" when no reason 0 or 4 range reached its block yet, else "after". Write reports come only from blocks the
//! PE side guards (the VRAM-copy policy's candidates).
//!
//! Every [`REPORT`] (at `vc_tick`), vk.log gets, each line beginning `vkback write census: `:
//! - `dump <n> at <s>s: ...` a summary;
//! - `gpu reset`, then `gpu <reason> <start:#x> <end:#x>` per merged range (up to [`MAX_RANGES`] a reason, then
//!   `gpu <reason> not listed <ranges> ranges <bytes> B`), only when a range was added since the last dump;
//! - `cpu reset`, then `cpu <start:#x> <end:#x> mask <m> reports <total> before <b> after <a>`: runs of reported
//!   blocks with one mask (bit 0 reason 0, 1 reason 4, 2 reason 6, 3 reason 1, as the blocks are covered at the dump)
//!   and the same zero or non-zero `before` and `after`, counts summed over the run (up to [`MAX_RUNS`]);
//! - `end <n>`.
//!
//! scripts/write_census.py joins the last of these with the PE log's `xmem census` lines (victory-hle
//! xmem/census.rs).
use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const BLOCK: u64 = 64 << 10;
const REPORT: Duration = Duration::from_secs(30);
/// Ranges listed a reason a dump.
const MAX_RANGES: usize = 4000;
/// CPU rows a dump.
const MAX_RUNS: usize = 8000;
/// The reasons counted (indices into `Policy::WHY`), in mask bit order.
const TRACKED: [usize; 4] = [0, 4, 6, 1];

/// `VKB_WRITE_CENSUS=1`.
pub(crate) fn on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var("VKB_WRITE_CENSUS").is_ok_and(|v| v.trim() == "1"));
    *ON
}

/// Disjoint ranges that do not touch: start -> end.
#[derive(Default)]
struct Ranges(BTreeMap<u64, u64>);

impl Ranges {
    fn covers(&self, a: u64, e: u64) -> bool {
        self.0.range(..=a).next_back().is_some_and(|(_, &end)| end >= e)
    }

    fn overlaps(&self, a: u64, e: u64) -> bool {
        self.0.range(..e).next_back().is_some_and(|(_, &end)| end > a)
    }

    /// Adds `[a, e)`; whether anything was new.
    fn add(&mut self, mut a: u64, mut e: u64) -> bool {
        if a >= e || self.covers(a, e) {
            return false;
        }
        if let Some((&s, &end)) = self.0.range(..=a).next_back()
            && end >= a
        {
            a = s;
            e = e.max(end);
            self.0.remove(&s);
        }
        while let Some((&s, &end)) = self.0.range(a..=e).next() {
            e = e.max(end);
            self.0.remove(&s);
        }
        self.0.insert(a, e);
        true
    }

    fn bytes(&self) -> u64 {
        self.0.iter().map(|(a, e)| e - a).sum()
    }
}

struct State {
    gpu: [Ranges; 4],
    /// A range was added since the last dump.
    changed: bool,
    /// Block -> reports, reports before a reason 0 or 4 range reached the block.
    cpu: HashMap<u64, [u64; 2]>,
    dumps: u64,
    began: Instant,
    last: Instant,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    let now = Instant::now();
    Mutex::new(State { gpu: Default::default(), changed: false, cpu: HashMap::new(), dumps: 0, began: now, last: now })
});

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// `vc_gpu_writes(addr, len, why)`.
pub(crate) fn gpu_writes(addr: u64, len: u64, why: usize) {
    if !on() {
        return;
    }
    let Some(i) = TRACKED.iter().position(|&w| w == why) else { return };
    let mut s = state();
    if s.gpu[i].add(addr, addr.saturating_add(len)) {
        s.changed = true;
    }
}

/// `vc_written(ranges)`: (address, length) pairs.
pub(crate) fn written(ranges: &[(u64, u64)]) {
    if !on() {
        return;
    }
    let mut s = state();
    let s = &mut *s;
    for &(a, l) in ranges {
        for b in a / BLOCK..a.saturating_add(l).div_ceil(BLOCK) {
            let shared = s.gpu[0].overlaps(b * BLOCK, (b + 1) * BLOCK) || s.gpu[1].overlaps(b * BLOCK, (b + 1) * BLOCK);
            let e = s.cpu.entry(b).or_default();
            e[0] += 1;
            e[1] += u64::from(!shared);
        }
    }
}

/// At `vc_tick`: the dump, every [`REPORT`].
pub(crate) fn due() {
    if !on() {
        return;
    }
    let mut s = state();
    if s.last.elapsed() < REPORT {
        return;
    }
    s.last = Instant::now();
    s.dumps += 1;
    for line in lines(&mut s) {
        crate::hotkey::log(&format!("vkback write census: {line}"));
    }
}

fn lines(s: &mut State) -> Vec<String> {
    let mut out = vec![];
    let sums: Vec<String> = TRACKED
        .iter()
        .zip(&s.gpu)
        .map(|(&w, r)| format!("{} ({w}) {} ranges {} B", super::Policy::WHY[w], r.0.len(), r.bytes()))
        .collect();
    out.push(format!(
        "dump {} at {}s: GPU-written {}; CPU-reported blocks {}, reports {}",
        s.dumps,
        s.began.elapsed().as_secs(),
        sums.join(", "),
        s.cpu.len(),
        s.cpu.values().map(|e| e[0]).sum::<u64>()
    ));
    if std::mem::take(&mut s.changed) {
        out.push("gpu reset".into());
        for (&w, r) in TRACKED.iter().zip(&s.gpu) {
            for (&a, &e) in r.0.iter().take(MAX_RANGES) {
                out.push(format!("gpu {w} {a:#x} {e:#x}"));
            }
            if r.0.len() > MAX_RANGES {
                let rest: u64 = r.0.iter().skip(MAX_RANGES).map(|(a, e)| e - a).sum();
                out.push(format!("gpu {w} not listed {} ranges {rest} B", r.0.len() - MAX_RANGES));
            }
        }
    }
    out.push("cpu reset".into());
    let (runs, cut) = runs(s);
    for (a, e, m, [t, b]) in &runs {
        out.push(format!("cpu {:#x} {:#x} mask {m} reports {t} before {b} after {}", a * BLOCK, e * BLOCK, t - b));
    }
    if cut > 0 {
        out.push(format!("cpu not listed {cut} blocks"));
    }
    out.push(format!("end {}", s.dumps));
    out
}

/// Runs of reported blocks (first, end, mask, [reports, before]) up to [`MAX_RUNS`], and the blocks left out.
fn runs(s: &State) -> (Vec<(u64, u64, u8, [u64; 2])>, usize) {
    let mut blocks: Vec<_> = s.cpu.iter().map(|(&b, &c)| (b, c)).collect();
    blocks.sort_unstable();
    let mut out: Vec<(u64, u64, u8, [u64; 2])> = vec![];
    let mut cut = 0;
    for (b, c) in blocks {
        let m = s.gpu.iter().enumerate().fold(0u8, |m, (i, r)| m | u8::from(r.overlaps(b * BLOCK, (b + 1) * BLOCK)) << i);
        let kind = |c: [u64; 2]| (c[1] > 0, c[0] > c[1]);
        let full = out.len() >= MAX_RUNS;
        match out.last_mut() {
            Some(r) if r.1 == b && r.2 == m && kind(r.3) == kind(c) => {
                r.1 = b + 1;
                r.3 = [r.3[0] + c[0], r.3[1] + c[1]];
            }
            _ if full => cut += 1,
            _ => out.push((b, b + 1, m, c)),
        }
    }
    (out, cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_merge_what_touches_and_overlaps() {
        let mut r = Ranges::default();
        assert!(r.add(10, 20));
        assert!(r.add(30, 40));
        assert!(!r.add(12, 18));
        assert!(r.add(20, 30));
        assert_eq!(r.0.iter().map(|(&a, &e)| (a, e)).collect::<Vec<_>>(), vec![(10, 40)]);
        assert!(r.add(5, 50));
        assert_eq!(r.0.len(), 1);
        assert!(r.overlaps(49, 60) && !r.overlaps(50, 60));
    }

    #[test]
    fn cpu_runs_split_by_mask_and_before_after() {
        let mut gpu: [Ranges; 4] = Default::default();
        gpu[0].add(0, 2 * BLOCK);
        let now = Instant::now();
        let mut s = State { gpu, changed: false, cpu: HashMap::new(), dumps: 0, began: now, last: now };
        s.cpu.insert(0, [3, 0]);
        s.cpu.insert(1, [2, 0]);
        s.cpu.insert(2, [1, 1]);
        s.cpu.insert(3, [4, 4]);
        let (r, cut) = runs(&s);
        assert_eq!(cut, 0);
        assert_eq!(r, vec![(0, 2, 1, [5, 0]), (2, 4, 0, [5, 5])]);
    }
}
