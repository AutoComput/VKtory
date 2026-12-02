//! The title's per-frame budget for ray-tracing acceleration-structure builds: a probe that
//! reports what the title asks for each frame, and a throttle that lowers its limits. Both are
//! off by default and only act on the build named by [`crate::hooks::BUILD_1_0_2_1`], after the
//! bytes they read or replace are checked.
//!
//! What the title's image holds (RVAs):
//! - per-frame counters, zeroed by its frame function, which then writes the frame number
//!   (`FRAME`): structure builds requested (`BUILDS`), compactions (`COMPACTIONS`), skinned
//!   geometry counted against two limits (`SKIN_A`, `SKIN_B`), and the bytes of new structures
//!   (`NEW_BYTES`);
//! - the bottom-level build list's count (`BLAS_LIST`) and the compaction list's
//!   (`COMPACT_LIST`), consumed once a frame;
//! - the build limit: an immediate, 0x180 or 0x400 when the byte `BIG` is set, loaded next to
//!   each of [`BUILD_SITES`] (compaction has its own pair at 0x75276, left as the title has it);
//! - the two skinned limits as data (`SKIN_A_LIMIT`, `SKIN_B_LIMIT`), written by the title's
//!   preset function at start, read at each skinned item (`SKIN_CHECK`).
//!
//! `VICTORY_RT_PROBE=<seconds>` (1 when empty or not a number): a thread reads these every
//! millisecond, takes each counter's highest value within a frame as that frame's count, and
//! logs per interval the frames seen and, per counter, the median, mean and highest of the
//! frames' counts, with the limits in force.
//!
//! `VICTORY_RT_THROTTLE=<builds>[,<skinned a>[,<skinned b>]]`: each field a number (decimal or
//! `0x` hex), `/<k>` for the title's own limit divided by k, or empty / `-` to keep the title's.
//! The build limit replaces both immediates at every site before the title runs; the skinned
//! limits are written by the same thread once the title has set them, and again whenever the
//! title sets them anew. Items over a limit are left to the title's later frames, as at its own
//! limits.

use std::time::{Duration, Instant};

const FRAME: usize = 0x840d904;
const BUILDS: usize = 0x840d8ec;
const COMPACTIONS: usize = 0x840d8f8;
const SKIN_A: usize = 0x840d8f0;
const SKIN_B: usize = 0x840d8f4;
const NEW_BYTES: usize = 0x840db10;
const BLAS_LIST: usize = 0x840634c;
const COMPACT_LIST: usize = 0x840635c;
const BIG: usize = 0x84207d8;
const POOL: usize = 0x84207e0;
const SKIN_A_LIMIT: usize = 0x84207e8;
const SKIN_B_LIMIT: usize = 0x84207ec;

/// The skinned check: `add ecx, [SKIN_A]; cmp ecx, [SKIN_A_LIMIT]; ja ..; add eax, [SKIN_B];
/// cmp eax, [SKIN_B_LIMIT]` (RIP-relative), which the data writes rely on.
const SKIN_CHECK: (usize, &[u8]) = (
    0x503bae2,
    &[
        0x03, 0x0d, 0x08, 0x1e, 0x3d, 0x03, 0x3b, 0x0d, 0xfa, 0x4c, 0x3e, 0x03, 0x0f, 0x87, 0x4f,
        0x04, 0x00, 0x00, 0x03, 0x05, 0xfa, 0x1d, 0x3d, 0x03, 0x3b, 0x05, 0xec, 0x4c, 0x3e, 0x03,
    ],
);

/// One `mov r32, imm32` of a limit: its RVA and its opcode bytes before the immediate.
type Mov = (usize, &'static [u8]);

/// The pairs `mov r32, 0x400` / `mov r32, 0x180` (selected by `BIG`) ahead of each compare of
/// `BUILDS` with the build limit.
const BUILD_SITES: [(Mov, Mov); 12] = [
    ((0x6a8a37, &[0xb8]), (0x6a8a3c, &[0xba])),
    ((0x3266df8, &[0xba]), (0x3266dfd, &[0xb9])),
    ((0x3266f2c, &[0xba]), (0x3266f31, &[0x41, 0xb8])),
    ((0x3268ee6, &[0xb8]), (0x3268eeb, &[0xb9])),
    ((0x32696c4, &[0xb8]), (0x32696c9, &[0xb9])),
    ((0x326a127, &[0xb8]), (0x326a12c, &[0xb9])),
    ((0x326b463, &[0xb8]), (0x326b468, &[0x41, 0xb8])),
    ((0x503b5ef, &[0xb8]), (0x503b5f4, &[0xb9])),
    ((0x515fa73, &[0xb9]), (0x515fa78, &[0xb8])),
    ((0x536d731, &[0xb8]), (0x536d736, &[0xb9])),
    ((0x552dc4a, &[0xb8]), (0x552dc4f, &[0xb9])),
    ((0x5575ad8, &[0xb9]), (0x5575add, &[0xba])),
];

const BUILD_LIMIT: u32 = 0x180;
const BUILD_LIMIT_BIG: u32 = 0x400;

/// One field of `VICTORY_RT_THROTTLE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Limit {
    Keep,
    Is(u32),
    Over(u32),
}

impl Limit {
    fn parse(field: &str) -> Option<Self> {
        let f = field.trim();
        if f.is_empty() || f == "-" {
            return Some(Self::Keep);
        }
        let number = |s: &str| match s.strip_prefix("0x") {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => s.parse().ok(),
        };
        match f.strip_prefix('/') {
            Some(k) => number(k).filter(|&k| k > 0).map(Self::Over),
            None => number(f).filter(|&n| n > 0).map(Self::Is),
        }
    }

    /// The limit in force for the title's own `title`.
    fn of(self, title: u32) -> u32 {
        match self {
            Self::Keep => title,
            Self::Is(n) => n,
            Self::Over(k) => (title / k).max(1),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Throttle {
    builds: Limit,
    skin_a: Limit,
    skin_b: Limit,
}

impl Throttle {
    fn parse(text: &str) -> Option<Self> {
        let fields: Vec<_> = text.split(',').map(Limit::parse).collect::<Option<_>>()?;
        let at = |i: usize| fields.get(i).copied().unwrap_or(Limit::Keep);
        (fields.len() <= 3).then(|| Self {
            builds: at(0),
            skin_a: at(1),
            skin_b: at(2),
        })
    }

    fn skinned(&self) -> bool {
        self.skin_a != Limit::Keep || self.skin_b != Limit::Keep
    }
}

fn throttle() -> Option<Throttle> {
    let text = std::env::var("VICTORY_RT_THROTTLE").ok()?;
    let t = Throttle::parse(&text);
    if t.is_none() {
        tracing::error!(
            text,
            "VICTORY_RT_THROTTLE: not `<builds>[,<skinned a>[,<skinned b>]]`; no throttle"
        );
    }
    t
}

fn probe_every() -> Option<Duration> {
    let text = std::env::var("VICTORY_RT_PROBE").ok()?;
    let secs = text
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|s| *s > 0.0)
        .unwrap_or(1.0);
    Some(Duration::from_secs_f64(secs))
}

/// The bytes the `Mov`s hold in this build, with immediate `imm`.
fn mov_bytes((_, op): Mov, imm: u32) -> Vec<u8> {
    let mut b = op.to_vec();
    b.extend(imm.to_le_bytes());
    b
}

/// Applies the build limit of `VICTORY_RT_THROTTLE` and starts the probe and skinned-limit
/// thread when either switch asks for it. Refuses, with an error line, when the build or the
/// bytes at any site are not the expected ones.
///
/// # Safety
/// `base` is the mapped image whose original BLAKE3 is `hash`, and no title code runs yet.
pub(crate) unsafe fn start(base: usize, hash: &blake3::Hash) {
    let throttle = throttle();
    let probe = probe_every();
    if throttle.is_none() && probe.is_none() {
        return;
    }
    if !hash.to_hex().starts_with(crate::hooks::BUILD_1_0_2_1) {
        // (Also every DLL the title ships passes here.)
        tracing::info!(hash = %hash.to_hex(), "VICTORY_RT_THROTTLE / VICTORY_RT_PROBE: not the build they know; nothing done for this image");
        return;
    }
    // SAFETY: the image of this build is mapped; every RVA read lies inside it.
    let read = |rva: usize, n: usize| {
        unsafe { std::slice::from_raw_parts((base + rva) as *const u8, n) }.to_vec()
    };
    let skin_ok = read(SKIN_CHECK.0, SKIN_CHECK.1.len()) == SKIN_CHECK.1;
    let sites_ok = BUILD_SITES.iter().all(|&(big, small)| {
        read(big.0, big.1.len() + 4) == mov_bytes(big, BUILD_LIMIT_BIG)
            && read(small.0, small.1.len() + 4) == mov_bytes(small, BUILD_LIMIT)
    });
    if !skin_ok || !sites_ok {
        tracing::error!(
            skin_ok,
            sites_ok,
            "VICTORY_RT_THROTTLE / VICTORY_RT_PROBE: the title's bytes are not the expected ones; nothing done"
        );
        return;
    }
    if let Some(Throttle { builds, .. }) = throttle
        && builds != Limit::Keep
    {
        let mut patched = 0;
        for (big, small) in BUILD_SITES {
            for (mov, title) in [(big, BUILD_LIMIT_BIG), (small, BUILD_LIMIT)] {
                let new = builds.of(title);
                // SAFETY: forwarded from this function's contract; the bytes are checked above.
                patched += usize::from(unsafe {
                    write_code(base + mov.0 + mov.1.len(), &new.to_le_bytes())
                });
            }
        }
        tracing::info!(
            patched,
            limit = builds.of(BUILD_LIMIT),
            limit_big = builds.of(BUILD_LIMIT_BIG),
            "VICTORY_RT_THROTTLE: structure builds per frame"
        );
    }
    let skinned = throttle.filter(Throttle::skinned);
    if probe.is_some() || skinned.is_some() {
        std::thread::Builder::new()
            .name("rt-budget".into())
            .spawn(move || watch(base, probe, skinned))
            .ok();
    }
}

/// Writes `bytes` at `at` in the title's code.
///
/// # Safety
/// `at` is in the mapped code of the title, and no title code runs yet.
unsafe fn write_code(at: usize, bytes: &[u8]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut old = 0;
    // SAFETY: changes the protection of those bytes only, put back below; the caller vouches for
    // the address, and no thread runs the code meanwhile.
    unsafe {
        if VirtualProtect(at as _, bytes.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return false;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len());
        VirtualProtect(at as _, bytes.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as _, bytes.len());
    }
    true
}

/// Counters the probe takes per frame, in log order.
const COUNTERS: [(&str, usize); 6] = [
    ("builds", BUILDS),
    ("blas_list", BLAS_LIST),
    ("skin_a", SKIN_A),
    ("skin_b", SKIN_B),
    ("compactions", COMPACTIONS),
    ("compact_list", COMPACT_LIST),
];

/// `(median, mean, highest)` of `v`, sorted in place.
fn spread(v: &mut [u64]) -> (u64, u64, u64) {
    if v.is_empty() {
        return (0, 0, 0);
    }
    v.sort_unstable();
    (
        v[v.len() / 2],
        v.iter().sum::<u64>() / v.len() as u64,
        v[v.len() - 1],
    )
}

fn watch(base: usize, probe: Option<Duration>, skinned: Option<Throttle>) {
    // SAFETY: the image stays mapped for the process; these are aligned fields of its data that
    // the title writes from other threads, read and written whole.
    let get = |rva: usize| unsafe { ((base + rva) as *const u32).read_volatile() };
    let get64 = |rva: usize| unsafe { ((base + rva) as *const u64).read_volatile() };
    let set = |rva: usize, v: u32| unsafe { ((base + rva) as *mut u32).write_volatile(v) };
    // The title's own skinned limits, as last set by it, and the values written over them.
    let mut title_skin = [0u32; 2];
    let mut ours = [0u32; 2];
    let mut frame = get(FRAME);
    let mut peak = [0u64; COUNTERS.len()];
    let mut peak_bytes = 0u64;
    let mut frames: Vec<[u64; COUNTERS.len()]> = Vec::new();
    let mut bytes: Vec<u64> = Vec::new();
    let mut last = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(1));
        if let Some(t) = skinned {
            for (i, (rva, limit)) in [(SKIN_A_LIMIT, t.skin_a), (SKIN_B_LIMIT, t.skin_b)]
                .into_iter()
                .enumerate()
            {
                let now = get(rva);
                if now != 0 && now != ours[i] && limit != Limit::Keep {
                    title_skin[i] = now;
                    ours[i] = limit.of(now);
                    set(rva, ours[i]);
                    tracing::info!(
                        which = i,
                        title = now,
                        ours = ours[i],
                        "VICTORY_RT_THROTTLE: skinned limit"
                    );
                }
            }
        }
        let Some(every) = probe else { continue };
        let now = get(FRAME);
        if now != frame {
            frame = now;
            frames.push(peak);
            bytes.push(peak_bytes);
            peak = [0; COUNTERS.len()];
            peak_bytes = 0;
        }
        for (p, (_, rva)) in peak.iter_mut().zip(COUNTERS) {
            *p = (*p).max(u64::from(get(rva)));
        }
        peak_bytes = peak_bytes.max(get64(NEW_BYTES));
        if last.elapsed() < every {
            continue;
        }
        last = Instant::now();
        let mut line = format!("rt budget: frames {} (#{frame})", frames.len());
        for (i, (name, _)) in COUNTERS.iter().enumerate() {
            let mut v: Vec<u64> = frames.iter().map(|f| f[i]).collect();
            let (median, mean, high) = spread(&mut v);
            line += &format!(" {name} {median}/{mean}/{high}");
        }
        let (median, mean, high) = spread(&mut bytes);
        line += &format!(" new_kib {}/{}/{}", median >> 10, mean >> 10, high >> 10);
        line += &format!(
            " | limits big {} skin {:#x},{:#x} (title {:#x},{:#x}) pool {} MiB",
            get(BIG) & 0xff,
            get(SKIN_A_LIMIT),
            get(SKIN_B_LIMIT),
            title_skin[0],
            title_skin[1],
            get64(POOL) >> 20
        );
        tracing::info!("{line}");
        frames.clear();
        bytes.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_fields() {
        assert_eq!(
            Throttle::parse("96"),
            Some(Throttle {
                builds: Limit::Is(96),
                skin_a: Limit::Keep,
                skin_b: Limit::Keep
            })
        );
        assert_eq!(
            Throttle::parse("0x60,/2,-"),
            Some(Throttle {
                builds: Limit::Is(0x60),
                skin_a: Limit::Over(2),
                skin_b: Limit::Keep
            })
        );
        assert_eq!(Throttle::parse(",/4,/4").map(|t| t.skinned()), Some(true));
        assert_eq!(Throttle::parse("0"), None);
        assert_eq!(Throttle::parse("1,2,3,4"), None);
        assert_eq!(Throttle::parse("/0"), None);
    }

    #[test]
    fn limits_from_the_titles() {
        assert_eq!(Limit::Over(4).of(0xc0000), 0x30000);
        assert_eq!(Limit::Keep.of(384), 384);
        assert_eq!(Limit::Is(24).of(1024), 24);
    }

    #[test]
    fn site_bytes() {
        assert_eq!(
            mov_bytes(BUILD_SITES[2].1, BUILD_LIMIT),
            [0x41, 0xb8, 0x80, 1, 0, 0]
        );
        assert_eq!(
            mov_bytes(BUILD_SITES[0].1, BUILD_LIMIT),
            [0xba, 0x80, 1, 0, 0]
        );
    }

    #[test]
    fn spread_of_frames() {
        assert_eq!(spread(&mut [3, 1, 2]), (2, 2, 3));
        assert_eq!(spread(&mut []), (0, 0, 0));
    }
}
