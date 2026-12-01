#![deny(unsafe_op_in_unsafe_fn)]
//! PE side (a Windows DLL): loads the Linux library through Wine's
//! `NtQueryVirtualMemory(MemoryWineLoadUnixLibByName)` and calls into it through
//! ntdll's `__wine_unix_call_dispatcher`. A plain DLL: it does not need to be a
//! "builtin" DLL, because the unix library is loaded by explicit path.
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleA(n: *const u8) -> *mut c_void;
    fn GetProcAddress(m: *mut c_void, n: *const u8) -> *mut c_void;
    fn GetCurrentProcess() -> *mut c_void;
}

#[repr(C)]
struct UnicodeString { length: u16, max: u16, buffer: *const u16 }

include!("../../codes.rs");

const MEMORY_WINE_LOAD_UNIX_LIB_BY_NAME: u32 = 1002;

static FUNCS: AtomicU64 = AtomicU64::new(0);
static DISPATCH: AtomicU64 = AtomicU64::new(0);

/// Load the unix library at `path` (a Unix path, e.g. "/tmp/x/libumem_unix.so"). 0 = ok, else NTSTATUS / -1.
///
/// # Safety
/// `path` points to a NUL-terminated string. The process runs under Wine (the call goes through
/// ntdll's `NtQueryVirtualMemory` with a Wine-only class).
#[no_mangle]
pub unsafe extern "C" fn umem_init(path: *const u8) -> i32 {
    // SAFETY: ntdll is loaded in every Windows/Wine process; the name is a NUL-terminated literal.
    let ntdll = unsafe { GetModuleHandleA(c"ntdll.dll".as_ptr().cast()) };
    if ntdll.is_null() { return -1; }
    // SAFETY: `ntdll` is live and the names are NUL-terminated literals.
    let dispatcher = unsafe { GetProcAddress(ntdll, c"__wine_unix_call_dispatcher".as_ptr().cast()) } as *const u64;
    let query = unsafe { GetProcAddress(ntdll, c"NtQueryVirtualMemory".as_ptr().cast()) };
    if dispatcher.is_null() || query.is_null() { return -1; }
    // SAFETY: both pointers came from `GetProcAddress` on the live ntdll and name the expected exports.
    unsafe { DISPATCH.store(*dispatcher, Ordering::Relaxed) };
    // "/tmp/x/lib.so" -> "\??\Z:\tmp\x\lib.so"
    let mut s = String::new();
    s.push_str("\\??\\Z:");
    let mut i = 0;
    // SAFETY: the caller's contract says `path` is NUL-terminated and readable, and `i` stops at the NUL.
    while unsafe { *path.add(i) } != 0 { let c = unsafe { *path.add(i) } as char; s.push(if c == '/' { '\\' } else { c }); i += 1; }
    let w: Vec<u16> = s.encode_utf16().collect();
    let us = UnicodeString { length: (w.len() * 2) as u16, max: (w.len() * 2) as u16, buffer: w.as_ptr() };
    type Query = unsafe extern "system" fn(*mut c_void, *const c_void, u32, *mut c_void, usize, *mut usize) -> i32;
    // SAFETY: `query` came from `GetProcAddress` and has the Wine signature declared above.
    let query: Query = unsafe { std::mem::transmute(query) };
    let mut res = [0u64; 2];
    // SAFETY: `us` points at a live UTF-16 buffer, `res` is writable for 16 bytes, and the Wine-only
    // class expects exactly that layout; the process runs under Wine per the contract.
    let st = unsafe { query(GetCurrentProcess(), &us as *const _ as *const c_void, MEMORY_WINE_LOAD_UNIX_LIB_BY_NAME,
        res.as_mut_ptr() as *mut c_void, 16, std::ptr::null_mut()) };
    if st != 0 { return st; }
    FUNCS.store(res[1], Ordering::Relaxed);
    0
}

/// Call the unix side: code = OP_*, `c` the argument block. Returns the NTSTATUS of the dispatch (0 = ok);
/// the call's own result is `c.ret`.
///
/// # Safety
/// `c` points to a valid, writable [`Call`] laid out as the Unix side expects for `code`.
#[no_mangle]
pub unsafe extern "C" fn umem_call(code: u32, c: *mut Call) -> i32 {
    let disp = DISPATCH.load(Ordering::Relaxed);
    // SAFETY: `c` is a valid writable `Call` per the contract, so writing its `ret` is sound.
    if disp == 0 { unsafe { (*c).ret = -1000 }; return -1; }
    type D = unsafe extern "system" fn(u64, u32, *mut c_void) -> i32;
    // SAFETY: the stored address came from `GetProcAddress` for this exact signature.
    let disp: D = unsafe { std::mem::transmute(disp) };
    // SAFETY: `c` is valid for the call and the unix side has been loaded by `umem_init`.
    unsafe { disp(FUNCS.load(Ordering::Relaxed), code, c as *mut c_void) }
}

