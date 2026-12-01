//! Calls into the Wine unix library (vkback-unix: umem and vkback live) and the end of the process.
//!
//! A thread that is inside a unix call when the process ends is ended by Wine with a forced unwind
//! (`pthread_exit`). That unwind runs into the library's `extern "C"` entry, which cannot unwind, and
//! Rust aborts the process: "panic in a function that cannot unwind" (port2 vk35 at the window's
//! close, vk38 and perf5 b-85a6021f after a title crash; correct/c1 with `RUST_BACKTRACE=1`:
//! `panic_cannot_unwind` <- `vkback_unix::live_done` <- `__wine_unix_call_dispatcher`). Making the
//! entries `extern "C-unwind"` is no fix: a forced unwind through frames with destructors or
//! `catch_unwind` (both are in the entries) is undefined behaviour.
//!
//! So every call goes through [`dispatch`], and every way the process ends calls [`close`] first:
//! from then on calls are refused at once, and `close` waits for the calls under way to come back
//! (the longest wait inside is the fence watcher's, 50 ms). No thread is in the library when the
//! threads end. Exits that call [`close`]: the title's `TerminateProcess` of itself and its
//! unhandled-exception filter (victory-hle kernel.rs), the end after a suspend (lifecycle.rs),
//! a removed device (d3d12x.rs), and the CRT's `exit` before the other threads end (the loader's
//! `detach_all`, through `victory_loader::before_threads_end`). The loader's `end_process` after its
//! 5 s detach deadline calls the same gate through `close_no_alloc` (no heap or lock); only a crash
//! of our own code is not covered.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};

/// The status a refused call returns (`STATUS_PROCESS_IS_TERMINATING`).
pub const ENDING: i32 = 0xC000_010A_u32 as i32;

/// How long [`close`] waits for the calls under way.
const DRAIN: std::time::Duration = std::time::Duration::from_secs(2);

/// Calls under way, and whether the gate is closed.
static INSIDE: AtomicU32 = AtomicU32::new(0);
static CLOSED: AtomicBool = AtomicBool::new(false);

/// The library's dispatcher, in ntdll's `__wine_unix_call_dispatcher` form.
pub type Dispatcher = unsafe extern "system" fn(u64, u32, *mut c_void) -> i32;

/// Whether we run under Wine (its ntdll exports `wine_get_version`).
#[cfg(windows)]
pub fn on_wine() -> bool {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    static WINE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // SAFETY: plain lookups in ntdll, always loaded.
    *WINE.get_or_init(|| unsafe {
        let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
        !ntdll.is_null() && GetProcAddress(ntdll, c"wine_get_version".as_ptr().cast()).is_some()
    })
}

/// The dispatcher on Windows itself, where the library is a DLL in this process: entry `op` of its
/// table `funcs` is called directly.
#[cfg(windows)]
unsafe extern "system" fn call_entry(funcs: u64, op: u32, args: *mut c_void) -> i32 {
    // SAFETY: `funcs` is the table the library exports; the caller names one of its entries.
    unsafe {
        let table = funcs as *const unsafe extern "C" fn(*mut c_void) -> i32;
        (*table.add(op as usize))(args)
    }
}

/// Loads the renderer library (vkback-unix: umem and vkback live) and returns its dispatcher and
/// call table. Under Wine it is a Linux library (`VICTORY_UMEM_SO`, a Unix path; default
/// `wine_default`), loaded through ntdll's unixlib and called through its dispatcher. On Windows it
/// is `vkback_unix.dll` (`VICTORY_UMEM_SO`, default: beside our executable), which exports the same
/// table. Both loaders name the same library, so umem's and vkback's calls reach one instance.
#[cfg(windows)]
pub fn load(wine_default: &str) -> Result<(Dispatcher, u64), String> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress, LoadLibraryW};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    #[link(name = "ntdll", kind = "raw-dylib")]
    unsafe extern "system" {
        fn NtQueryVirtualMemory(process: *mut c_void, at: *const c_void, class: u32, out: *mut c_void, len: usize, returned: *mut usize) -> i32;
    }
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        max: u16,
        buffer: *const u16,
    }
    if !on_wine() {
        let path = match std::env::var_os("VICTORY_UMEM_SO") {
            Some(p) => std::path::PathBuf::from(p),
            None => std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("vkback_unix.dll"),
        };
        let wide: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(path.as_os_str()).chain([0]).collect();
        // SAFETY: loads a library by a NUL-terminated path and looks up its table.
        unsafe {
            let lib = LoadLibraryW(wide.as_ptr());
            if lib.is_null() {
                return Err(format!("{}: {}", path.display(), std::io::Error::last_os_error()));
            }
            let Some(table) = GetProcAddress(lib, c"__wine_unix_call_funcs".as_ptr().cast()) else {
                return Err(format!("{} exports no __wine_unix_call_funcs", path.display()));
            };
            return Ok((call_entry as Dispatcher, table as usize as u64));
        }
    }
    let so = std::env::var("VICTORY_UMEM_SO").unwrap_or_else(|_| wine_default.into());
    // "/a/b.so" -> "\??\Z:\a\b.so"
    let name: Vec<u16> = format!("\\??\\Z:{}", so.replace('/', "\\")).encode_utf16().collect();
    let us = UnicodeString { length: (name.len() * 2) as u16, max: (name.len() * 2) as u16, buffer: name.as_ptr() };
    // SAFETY: lookups in ntdll; the query fills 16 bytes.
    unsafe {
        let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
        let Some(var) = GetProcAddress(ntdll, c"__wine_unix_call_dispatcher".as_ptr().cast()) else {
            return Err("ntdll has no __wine_unix_call_dispatcher".into());
        };
        let dispatch: u64 = *(var as *const u64);
        let mut res = [0u64; 2];
        let st = NtQueryVirtualMemory(GetCurrentProcess(), (&raw const us).cast(), 1002, res.as_mut_ptr().cast(), 16, std::ptr::null_mut());
        if st != 0 {
            return Err(format!("{so}: status {st:#x}"));
        }
        Ok((std::mem::transmute::<u64, Dispatcher>(dispatch), res[1]))
    }
}

/// Calls entry `op` of the unix library `funcs` through ntdll's dispatcher `f`, unless the process
/// is ending ([`ENDING`]).
///
/// # Safety
/// As the dispatcher: `funcs` is the library's handle and `args` what entry `op` takes.
pub unsafe fn dispatch(f: Dispatcher, funcs: u64, op: u32, args: *mut c_void) -> i32 {
    // Counted before the look at the gate: a `close` that sees no call under way after closing
    // is never followed by a call that got in.
    INSIDE.fetch_add(1, SeqCst);
    if CLOSED.load(SeqCst) {
        INSIDE.fetch_sub(1, SeqCst);
        return ENDING;
    }
    // SAFETY: forwarded from the caller.
    let r = unsafe { f(funcs, op, args) };
    INSIDE.fetch_sub(1, SeqCst);
    r
}

/// The process is ending: refuses further calls and waits (2 s at most) for those under way.
/// Later calls do nothing.
pub fn close() {
    if CLOSED.swap(true, SeqCst) {
        return;
    }
    let started = std::time::Instant::now();
    drain(started);
    match INSIDE.load(SeqCst) {
        0 => tracing::info!(ms = started.elapsed().as_millis() as u64, "process ending: no thread is in the unix library"),
        n => tracing::warn!(threads = n, "process ending: threads still in the unix library after 2 s; the process may abort on the way out"),
    }
}

/// The loader's last-resort `end_process` (detach deadline): the same close, without logging. It
/// must not take the heap or a lock — a thread that ended can hold them — so this version only
/// touches the static atomics and the clock/sleep syscalls.
pub fn close_no_alloc() {
    CLOSED.store(true, SeqCst);
    drain(std::time::Instant::now());
}

/// Waits until no call is under way, `DRAIN` at most from `started`: atomics, the clock and sleeps only (no heap or
/// lock), so `close_no_alloc` may use it too.
fn drain(started: std::time::Instant) {
    while INSIDE.load(SeqCst) != 0 && started.elapsed() < DRAIN {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Whether [`close`] was called.
pub fn closed() -> bool {
    CLOSED.load(SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "system" fn fake(_: u64, op: u32, _: *mut c_void) -> i32 {
        op as i32
    }

    #[test]
    fn calls_pass_until_closed() {
        // SAFETY: the fake takes nothing.
        assert_eq!(unsafe { dispatch(fake, 0, 7, std::ptr::null_mut()) }, 7);
        close();
        assert!(closed());
        // SAFETY: as above.
        assert_eq!(unsafe { dispatch(fake, 0, 7, std::ptr::null_mut()) }, ENDING);
        assert_eq!(INSIDE.load(SeqCst), 0);
    }
}
