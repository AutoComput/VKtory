//! `VICTORY_UMEM_CPU_PROBE=card` (diagnostic, off by default): vkback's own CPU reads of title memory below 4 GiB
//! through [`read_self`](super::read_self) and [`peek_small`](super::peek_small), which never fault through the title's
//! view (the kernel copies). The PE side's census (victory-hle cpuprobe/card.rs) samples the title's 32-bit graphics
//! reservation, which lies below 4 GiB; vkback does not learn its bounds, so it counts per site (the caller's
//! file:line) and MiB of address, and prints a line per site every 5 s to vk.log ("vkback cpu census: ..."), with
//! runs of MiBs to join offline with the PE log's "umem CPU census" reservation and pieces.
//!
//! While the census is on, a read that fails is tried again for up to [`RETRY`]: the PE side takes access from
//! sampled pages for 100 ms, and the kernel's copy fails on such a page instead of faulting.
use std::collections::BTreeMap;
use std::panic::Location;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const MIB: u64 = 1 << 20;
/// How long a failed read is tried again.
const RETRY: Duration = Duration::from_millis(150);
const REPORT: Duration = Duration::from_secs(5);

/// `VICTORY_UMEM_CPU_PROBE=card`.
pub(crate) fn on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| std::env::var("VICTORY_UMEM_CPU_PROBE").is_ok_and(|v| v.trim() == "card"));
    *ON
}

/// (what, file, line, MiB) -> calls, bytes, bytes umem calls slow (VRAM or write-combined).
type Counts = BTreeMap<(&'static str, &'static str, u32, u64), [u64; 3]>;
static COUNTS: Mutex<Counts> = Mutex::new(BTreeMap::new());
/// Reads that failed and were tried again, and those that then succeeded.
static RETRIED: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// A read of `len` bytes at `addr` by `what` from `at` (only with the census on).
pub(crate) fn note(what: &'static str, at: &'static Location<'static>, addr: u64, len: usize, slow: bool) {
    if addr >= 1 << 32 || len == 0 {
        return;
    }
    let mut c = COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let (mut a, end) = (addr, addr + len as u64);
    while a < end {
        let next = ((a / MIB) + 1) * MIB;
        let n = next.min(end) - a;
        let e = c.entry((what, at.file(), at.line(), a / MIB)).or_default();
        e[0] += u64::from(a == addr);
        e[1] += n;
        e[2] += if slow { n } else { 0 };
        a = next;
    }
    drop(c);
    report_due();
}

/// Runs `read` of `addr` again while it fails, for up to [`RETRY`] (only with the census on, below 4 GiB).
pub(crate) fn retry(addr: u64, mut read: impl FnMut() -> bool) -> bool {
    if addr >= 1 << 32 {
        return false;
    }
    let began = Instant::now();
    RETRIED[0].fetch_add(1, Relaxed);
    while began.elapsed() < RETRY {
        std::thread::sleep(Duration::from_millis(2));
        if read() {
            RETRIED[1].fetch_add(1, Relaxed);
            return true;
        }
    }
    false
}

fn report_due() {
    static T0: LazyLock<Instant> = LazyLock::new(Instant::now);
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = T0.elapsed().as_millis() as u64;
    let last = LAST.load(Relaxed);
    if now < last + REPORT.as_millis() as u64 || LAST.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    for line in lines(&COUNTS.lock().unwrap_or_else(|e| e.into_inner())) {
        crate::hotkey::log(&line);
    }
}

/// A line per site: its runs of MiBs with calls (counted at the MiB a read starts in), bytes, slow bytes.
fn lines(c: &Counts) -> Vec<String> {
    let mut out = vec![];
    let mut site: Option<(&str, &str, u32)> = None;
    let mut runs: Vec<(u64, u64, [u64; 3])> = vec![];
    let mut flush = |site: Option<(&str, &str, u32)>, runs: &mut Vec<(u64, u64, [u64; 3])>| {
        if let Some((what, file, line)) = site {
            let parts: Vec<String> = runs
                .iter()
                .map(|(a, b, e)| format!("{:#x}..{:#x} {} calls {} B ({} B slow)", a * MIB, b * MIB, e[0], e[1], e[2]))
                .collect();
            out.push(format!("vkback cpu census: {what} {file}:{line}: {}", parts.join(", ")));
        }
        runs.clear();
    };
    for (&(what, file, line, mib), e) in c {
        if site != Some((what, file, line)) {
            flush(site, &mut runs);
            site = Some((what, file, line));
        }
        match runs.last_mut() {
            Some(r) if r.1 == mib => {
                r.1 = mib + 1;
                for k in 0..3 {
                    r.2[k] += e[k];
                }
            }
            _ => runs.push((mib, mib + 1, *e)),
        }
    }
    flush(site, &mut runs);
    out.push(format!(
        "vkback cpu census: failed reads tried again {}, then read {}",
        RETRIED[0].load(Relaxed),
        RETRIED[1].load(Relaxed)
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads are counted per site and MiB, and adjacent MiBs print as one run.
    #[test]
    fn reads_print_as_runs_per_site() {
        let here = Location::caller();
        let mut c = Counts::new();
        c.insert(("peek_small", here.file(), 7, 0xab), [2, 16, 0]);
        c.insert(("peek_small", here.file(), 7, 0xac), [1, 8, 8]);
        c.insert(("peek_small", here.file(), 7, 0xb0), [1, 4, 0]);
        let l = lines(&c);
        assert!(l[0].contains("0xab00000..0xad00000 3 calls 24 B (8 B slow), 0xb000000..0xb100000 1 calls 4 B"), "{}", l[0]);
    }
}
