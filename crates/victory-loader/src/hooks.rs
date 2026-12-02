//! Opt-in compatibility hooks for known title builds.
//!
//! Only per-build offsets and short byte signatures live here (asset policy:
//! nothing of the title itself). Every hook checks the build's hash and the
//! exact bytes it replaces, and does nothing otherwise.

use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// First 16 hex digits of the BLAKE3 of the Series X 1.0.2.1 executable.
pub(crate) const BUILD_1_0_2_1: &str = "b99f876b74d4a77f";

/// One code patch: `rva` must hold exactly `expect` before `new` is written.
struct Patch {
    what: &'static str,
    rva: usize,
    expect: &'static [u8],
    new: &'static [u8],
}

/// The title's watchdog thread ends the process on purpose when its main
/// thread has not advanced for about 30 one-second ticks. Two places do it:
/// the handler it calls (`mov dword ptr [0], imm32`) and, when the handler
/// returns or is unset, a fallback right after the call (`mov dword ptr [0],
/// 0; int3`). Jumping over the whole block returns the loop to its normal
/// path; the first patch makes the handler harmless if something else calls it.
const WATCHDOG: &[Patch] = &[
    Patch {
        what: "watchdog: skip the call and the fallback fault",
        rva: 0x2215c27,
        // mov rax, [rip + disp32] (the handler pointer)
        expect: &[0x48, 0x8B, 0x05, 0x1A, 0x07, 0xFA, 0x04],
        // jmp +0x18 (to the loop's normal continuation), then NOPs
        new: &[0xEB, 0x18, 0x90, 0x90, 0x90, 0x90, 0x90],
    },
    Patch {
        what: "watchdog: handler's deliberate fault",
        rva: 0x23cf683,
        expect: &[0xC7, 0x04, 0x25, 0, 0, 0, 0, 0x21, 0xD4, 0x8B, 0x4D],
        // an eleven-byte NOP
        new: &[0x66, 0x66, 0x2E, 0x0F, 0x1F, 0x84, 0, 0, 0, 0, 0],
    },
];

/// Environment variable that turns the pool-assert hook on (diagnostics).
pub(crate) const POOL_NO_ASSERT_ENV: &str = "VICTORY_POOL_NO_ASSERT";

/// The title's fixed-size pool allocator (one copy, one inlined) stops on an
/// `int3` when it has no free slot, and the code right after the `int3`
/// returns null, as the allocator's own early-out does. In the opening
/// cutscene the `INSTANCE_LIST` pool fills (45000/45000) about frame 950
/// while the host drops culling work. Replacing each `int3` with a NOP lets
/// the allocation fail with null instead (issue #597: past this point for
/// 27-30 minutes on an RX 9070 XT). A diagnostic: a caller that does not
/// expect null may fault later.
const POOL_ASSERTS: &[Patch] = &[
    Patch {
        what: "pool assert: inlined allocator returns null",
        rva: 0x5149aec,
        // int3; xor edi, edi; mov rax, rdi
        expect: &[0xCC, 0x31, 0xFF, 0x48, 0x89, 0xF8],
        new: &[0x90, 0x31, 0xFF, 0x48, 0x89, 0xF8],
    },
    Patch {
        what: "pool assert: allocator returns null",
        rva: 0x63966f,
        // int3; xor ebx, ebx; jmp -16 (to the return)
        expect: &[0xCC, 0x31, 0xDB, 0xEB, 0xF0],
        new: &[0x90, 0x31, 0xDB, 0xEB, 0xF0],
    },
];

/// The pool-empty `int3` sites of this build: `VICTORY_POOL_SITES` names a text file of
/// `<rva hex> <byte 1 hex> <byte 2 hex>` lines (the rva of the `int3` and the two bytes after it).
/// The table is derived from the title, so it is not part of the repository; without it only the
/// named patches apply. Lines that do not parse are reported and skipped, never guessed.
fn pool_sites() -> Vec<(u32, u8, u8)> {
    let Some(path) = std::env::var_os("VICTORY_POOL_SITES") else {
        tracing::info!("VICTORY_POOL_SITES not set: only the named pool-assert patches apply");
        return Vec::new();
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            tracing::error!(path = %path.to_string_lossy(), %e, "VICTORY_POOL_SITES unreadable");
            return Vec::new();
        }
    };
    let hex = |s: &str| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok();
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate().filter(|(_, l)| !l.trim().is_empty() && !l.starts_with('#')) {
        let f: Vec<_> = line.split_whitespace().filter_map(hex).collect();
        match f[..] {
            [rva, b1, b2] if b1 < 256 && b2 < 256 => out.push((rva, b1 as u8, b2 as u8)),
            _ => tracing::error!(line = n + 1, text = line, "VICTORY_POOL_SITES: not `<rva> <b1> <b2>`"),
        }
    }
    out
}

/// Applies the pool-assert patches: the two named in [`POOL_ASSERTS`] and
/// every pool-empty `int3` of the title's allocator copies
/// (read from the file `VICTORY_POOL_SITES` names, see [`pool_sites`]; found by their
/// free-list pop and the `xor reg, reg` null return after the `int3`). Each
/// site is patched only if its three bytes are the expected ones. Returns
/// how many applied.
///
/// # Safety
/// As `disarm_watchdog`.
pub(crate) unsafe fn disarm_pool_asserts(base: usize, hash: &blake3::Hash) -> usize {
    if !hash.to_hex().starts_with(BUILD_1_0_2_1) {
        return 0;
    }
    let named = POOL_ASSERTS
        .iter()
        // SAFETY: forwarded from this function's contract.
        .filter(|p| unsafe { apply(base, p) })
        .count();
    let mut quiet = 0;
    let mut skipped = 0;
    for (rva, b1, b2) in pool_sites() {
        let at = (base + rva as usize) as *mut u8;
        // SAFETY: the offset is inside the mapped .text of this exact build.
        let now = unsafe { std::slice::from_raw_parts(at, 3) };
        if now != [0xCC, b1, b2] {
            // Already a NOP (one of the named ones) or not the expected bytes.
            if now != [0x90, b1, b2] {
                skipped += 1;
            }
            continue;
        }
        let mut old = 0;
        // SAFETY: changing the protection of one byte, restored below.
        if unsafe { VirtualProtect(at as _, 1, PAGE_EXECUTE_READWRITE, &mut old) } == 0 {
            skipped += 1;
            continue;
        }
        // SAFETY: writable now; the byte is the int3 checked above.
        unsafe {
            *at = 0x90;
            VirtualProtect(at as _, 1, old, &mut old);
            FlushInstructionCache(GetCurrentProcess(), at as _, 1);
        }
        quiet += 1;
    }
    tracing::info!(named, quiet, skipped, "pool-empty int3s made null returns");
    named + quiet
}

/// Applies the watchdog patches whose bytes match. Returns how many applied.
///
/// # Safety
/// `base` is the mapped image whose original BLAKE3 is `hash`, and no title
/// code is running yet.
pub(crate) unsafe fn disarm_watchdog(base: usize, hash: &blake3::Hash) -> usize {
    if !hash.to_hex().starts_with(BUILD_1_0_2_1) {
        return 0;
    }
    WATCHDOG
        .iter()
        // SAFETY: forwarded from this function's contract.
        .filter(|p| unsafe { apply(base, p) })
        .count()
}

/// # Safety
/// See `disarm_watchdog`.
unsafe fn apply(base: usize, p: &Patch) -> bool {
    let at = (base + p.rva) as *mut u8;
    // SAFETY: the offset is inside the mapped .text of this exact build.
    let now = unsafe { std::slice::from_raw_parts(at, p.expect.len()) };
    if now != p.expect || p.new.len() != p.expect.len() {
        tracing::warn!(what = p.what, "hook skipped: the bytes are not the expected ones");
        return false;
    }
    let mut old = 0;
    // SAFETY: changing the protection of those bytes only, restored below.
    if unsafe { VirtualProtect(at as _, p.new.len(), PAGE_EXECUTE_READWRITE, &mut old) } == 0 {
        return false;
    }
    // SAFETY: writable now; the bytes are the ones checked above.
    unsafe {
        std::ptr::copy_nonoverlapping(p.new.as_ptr(), at, p.new.len());
        VirtualProtect(at as _, p.new.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as _, p.new.len());
    }
    tracing::info!(what = p.what, "hook applied");
    true
}
