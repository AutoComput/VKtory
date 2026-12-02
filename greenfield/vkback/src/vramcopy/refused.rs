//! `VKB_VC_REFUSED=1` (debug, read once): every 30 s a vk.log line on the blocks the VRAM-copy
//! policy holds as written lately ([`St::Hot`]): why the policy cooled them (`Policy::HOT_WHY`), why
//! umem gives each no copy now (umem `WHY_NOT`), how many lie in each 4 GiB of title address, and
//! the umem mappings that hold the most of them, each with its kind, length, umem block and reasons.
//! Owner vkback; reason: tens of thousands of blocks cool while umem has room, and which memory
//! they are decides whether they cost frame time; remove once that is answered.

use super::{Policy, St};
use crate::fx::HashMap;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(30);
/// Mappings listed per line.
const TOP: usize = 16;
const PAGE: u64 = crate::texwatch::PAGE;

fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::envc!("VKB_VC_REFUSED").is_ok_and(|v| v.trim() == "1"))
}

static LAST: Mutex<Option<Instant>> = Mutex::new(None);

/// The reasons of `n` blocks, as "reason count, ...".
fn reasons(n: &[u64]) -> String {
    n.iter().enumerate().filter(|e| *e.1 != 0).map(|(i, c)| format!("{} {c}", umem::WHY_NOT[i])).collect::<Vec<_>>().join(", ")
}

/// One mapping's share of the hot blocks.
#[derive(Default)]
struct Map {
    len: u64,
    block: u64,
    /// The mapping's own chunk offset.
    chunk_off: u64,
    kind: String,
    cpu: bool,
    blocks: u64,
    why: [u64; umem::WHY_NOT.len()],
    hot_why: [u64; Policy::HOT_WHY.len()],
}

impl Policy {
    pub(crate) fn refused_line(&self, m: &umem::Memory) -> Option<String> {
        if !on() {
            return None;
        }
        {
            let mut last = umem::lockwait::lock(&LAST).unwrap_or_else(|e| e.into_inner());
            if last.is_some_and(|t| t.elapsed() < EVERY) {
                return None;
            }
            *last = Some(Instant::now());
        }
        let mut hot: Vec<u64> = self.blocks.iter().filter(|(_, s)| matches!(s, St::Hot(_))).map(|(&b, _)| b).collect();
        hot.sort_unstable();
        let addrs: Vec<usize> = hot.iter().map(|&b| (b * PAGE) as usize).collect();
        let why = m.shadow_why_not(&addrs);
        let mut by = [[0u64; umem::WHY_NOT.len()]; Policy::HOT_WHY.len()];
        let mut gib: BTreeMap<u64, [u64; umem::WHY_NOT.len()]> = BTreeMap::new();
        let mut maps: HashMap<usize, Map> = HashMap::default();
        let mut none = [0u64; umem::WHY_NOT.len()];
        for (&b, &(w, place)) in hot.iter().zip(&why) {
            let h = self.hot_why.get(&b).map_or(0, |&h| usize::from(h)).min(Policy::HOT_WHY.len() - 1);
            by[h][w as usize] += 1;
            gib.entry(b * PAGE >> 32).or_insert([0; umem::WHY_NOT.len()])[w as usize] += 1;
            let Some(p) = place else {
                none[w as usize] += 1;
                continue;
            };
            let e = maps.entry(p.map).or_insert_with(|| Map { len: p.len, block: p.block, chunk_off: p.chunk_off.wrapping_sub(b * PAGE - p.map as u64), kind: p.kind.map_or("?".into(), |k| format!("{k:?}")), cpu: p.cpu, ..Default::default() });
            e.blocks += 1;
            e.why[w as usize] += 1;
            e.hot_why[h] += 1;
        }
        let mut line = format!("vram copies refused: blocks written lately {}", hot.len());
        for (h, n) in by.iter().enumerate() {
            let total: u64 = n.iter().sum();
            if total != 0 {
                line += &format!("; {} {total}: umem now: {}", Self::HOT_WHY[h], reasons(n));
            }
        }
        line += "; by 4 GiB of title address:";
        for (g, n) in &gib {
            line += &format!(" [{:#x}: {}]", g << 32, reasons(n));
        }
        let mut top: Vec<(usize, Map)> = maps.into_iter().collect();
        let mappings = top.len();
        top.sort_unstable_by(|a, b| b.1.blocks.cmp(&a.1.blocks).then(a.0.cmp(&b.0)));
        line += &format!("; in {mappings} mappings, the most:");
        for (ms, x) in top.iter().take(TOP) {
            line += &format!(
                " [{ms:#x}+{:#x} umem block {} {}{} chunk off {:#x}: {} ({}; policy: {})]",
                x.len,
                x.block,
                x.kind,
                if x.cpu { "" } else { " GPU-only" },
                x.chunk_off,
                x.blocks,
                reasons(&x.why),
                x.hot_why.iter().enumerate().filter(|e| *e.1 != 0).map(|(i, c)| format!("{} {c}", Self::HOT_WHY[i])).collect::<Vec<_>>().join(", ")
            );
        }
        Some(line)
    }
}
