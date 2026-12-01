//! What umem asks of the operating system: memory that can be shown at any number of fixed
//! addresses, reservations, protection, a clock.
//!
//! Linux (the target system): a chunk is an amdgpu buffer object exported as a dma-buf; its fd is
//! mapped with `mmap(MAP_FIXED | MAP_SHARED)` wherever the title wants the bytes.
//!
//! Windows: a chunk is a pagefile-backed section. Its "home" view (mapped
//! once, anywhere) is imported into Vulkan with VK_EXT_external_memory_host, so the card reads and
//! writes the section's pages; the title's addresses get further views of the same section
//! (`MapViewOfFile3` over placeholders). Measured on an RTX 5070 Ti, driver 621.40:
//! the import of 256 MiB takes 8 ms, imported memory binds into sparse buffers at 64 KiB granularity,
//! and the card copies through it at 10-12 GB/s.
//!
//! Windows cannot replace part of a view in one step as `mmap(MAP_FIXED)` does: the views a new
//! mapping overlaps are unmapped whole and their remainders mapped again. A thread that touches a
//! remainder in between faults; the handler installed here makes it wait for the change and try
//! again ([`imp::BUSY`]). Views are cut at [`imp::PIECE`] boundaries so such a change stays small.

/// Nanoseconds on a clock that only goes forward (CLOCK_MONOTONIC on Linux, so the lines of the
/// bind log and the timeline can be set beside other tools' output there).
pub fn mono_ns() -> u64 {
    imp::mono_ns()
}

/// The calling thread's CPU time in nanoseconds (CLOCK_THREAD_CPUTIME_ID on Linux; on Windows
/// GetThreadTimes, kernel plus user time, which advances in scheduler ticks).
pub fn thread_cpu_ns() -> u64 {
    imp::thread_cpu_ns()
}

/// The calling thread's voluntary and involuntary context switches and minor and major page
/// faults (getrusage RUSAGE_THREAD on Linux). Windows keeps none of the four per thread: zeros.
pub fn thread_counts() -> [i64; 4] {
    imp::thread_counts()
}

/// Whether process `pid` is still running (`/proc/<pid>` exists on Linux; on Windows the process
/// opens and has not exited).
pub fn process_alive(pid: u32) -> bool {
    imp::process_alive(pid)
}

pub use imp::*;

#[cfg(unix)]
mod imp {
    use std::io;

    /// A chunk's memory as the system names it: the dma-buf's file descriptor.
    pub type Fd = i32;
    pub type ProtBits = i32;
    pub const PROT_NONE: ProtBits = libc::PROT_NONE;
    pub const PROT_READ: ProtBits = libc::PROT_READ;
    pub const PROT_RW: ProtBits = libc::PROT_READ | libc::PROT_WRITE;

    pub fn mono_ns() -> u64 {
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
    }

    pub fn thread_cpu_ns() -> u64 {
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
        ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
    }

    pub fn thread_counts() -> [i64; 4] {
        let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(libc::RUSAGE_THREAD, &mut ru) };
        [ru.ru_nvcsw as i64, ru.ru_nivcsw as i64, ru.ru_minflt as i64, ru.ru_majflt as i64]
    }

    pub fn process_alive(pid: u32) -> bool {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }

    pub unsafe fn map_fd(fd: Fd, off: u64, len: u64, at: usize, prot: ProtBits) -> io::Result<()> {
        let p = libc::mmap(at as *mut _, len as usize, prot, libc::MAP_SHARED | libc::MAP_FIXED, fd, off as libc::off_t);
        if p == libc::MAP_FAILED { return Err(io::Error::last_os_error()); }
        Ok(())
    }

    /// [`map_fd`] for pages that are replaced one at a time later (a page pool's views): the same
    /// here, where a mapping can be replaced in part.
    pub unsafe fn map_fd_paged(fd: Fd, off: u64, len: u64, at: usize, prot: ProtBits) -> io::Result<()> {
        map_fd(fd, off, len, at, prot)
    }

    /// Replace `[at, at+len)` by an inaccessible reservation.
    pub unsafe fn map_none(at: usize, len: u64) {
        libc::mmap(at as *mut _, len as usize, libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED | libc::MAP_NORESERVE, -1, 0);
    }

    /// Reserve address space (no access). With `at`, exactly there: `Ok(None)` when it is taken.
    pub fn reserve(at: Option<usize>, len: u64) -> io::Result<Option<usize>> {
        let (hint, extra) = match at { Some(a) => (a, libc::MAP_FIXED_NOREPLACE), None => (0, 0) };
        let p = unsafe {
            libc::mmap(hint as *mut _, len as usize, libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | extra, -1, 0)
        };
        if p == libc::MAP_FAILED { return Err(io::Error::last_os_error()); }
        if let Some(a) = at { if p as usize != a { unsafe { libc::munmap(p, len as usize) }; return Ok(None); } }
        Ok(Some(p as usize))
    }

    /// Makes `[at, at + len)` ready for views: nothing to do, `mmap(MAP_FIXED)` replaces anything.
    pub unsafe fn prepare(_at: usize, _len: usize) -> io::Result<()> {
        Ok(())
    }

    pub unsafe fn protect(at: usize, len: usize, prot: ProtBits) -> io::Result<()> {
        if libc::mprotect(at as *mut _, len, prot) != 0 { return Err(io::Error::last_os_error()); }
        Ok(())
    }

    pub unsafe fn close(fd: Fd) {
        // SAFETY: the caller owns `fd`.
        unsafe { libc::close(fd) };
    }

    /// Ends the process at once with a failure status: no exit handlers, no unwinding.
    pub fn exit_failure() -> ! {
        // SAFETY: `_exit` only ends the process.
        unsafe { libc::_exit(EXIT_FAILURE) }
    }

    /// The status [`exit_failure`] ends the process with.
    pub const EXIT_FAILURE: i32 = libc::EXIT_FAILURE;

    /// Runs `f` on `len` bytes of the chunk from `off` (a temporary read-only view); false when
    /// they could not be mapped.
    pub unsafe fn peek(fd: Fd, off: u64, len: usize, f: impl FnOnce(*const u8)) -> bool {
        let page = 4096u64;
        let (base, pre) = (off / page * page, (off % page) as usize);
        let p = libc::mmap(std::ptr::null_mut(), len + pre, libc::PROT_READ, libc::MAP_SHARED, fd, base as libc::off_t);
        if p == libc::MAP_FAILED { return false; }
        f((p as *const u8).add(pre));
        libc::munmap(p, len + pre);
        true
    }

    /// Ends the process at once (the strict mode of `loud`).
    pub fn kill_self() -> ! {
        unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
        std::process::abort()
    }
}

#[cfg(windows)]
mod imp {
    use std::collections::{BTreeMap, HashMap};
    use std::ffi::c_void;
    use std::io;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::sync::{Mutex, MutexGuard, OnceLock};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::Debug::{AddVectoredExceptionHandler, EXCEPTION_POINTERS};
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, MapViewOfFile3, UnmapViewOfFile, UnmapViewOfFile2, VirtualAlloc2, VirtualFree, VirtualProtect,
        VirtualQuery, FILE_MAP_ALL_ACCESS, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MEM_COMMIT,
        MEM_FREE, MEM_PRESERVE_PLACEHOLDER, MEM_PRIVATE, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER, MEM_RESERVE, MEM_RESERVE_PLACEHOLDER,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE, SEC_COMMIT,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    /// `MEM_COALESCE_PLACEHOLDERS` (not in windows-sys).
    const MEM_COALESCE_PLACEHOLDERS: u32 = 1;

    /// A chunk's memory as the system names it: the section's handle.
    pub type Fd = isize;
    pub type ProtBits = u32;
    pub const PROT_NONE: ProtBits = PAGE_NOACCESS;
    pub const PROT_READ: ProtBits = PAGE_READONLY;
    pub const PROT_RW: ProtBits = PAGE_READWRITE;

    /// Views are cut at multiples of this, so a mapping over part of a view unmaps (and maps again)
    /// at most this much around it.
    pub const PIECE: usize = 2 << 20;
    /// The cut of views whose pages are replaced one at a time (a page pool's, [`map_fd_paged`]):
    /// the pool's page, so replacing a page replaces whole views and leaves no remainder to map
    /// again (no gap for other threads, and the caller's page protections beside it stay untouched).
    pub const PAGE_PIECE: usize = 64 << 10;

    pub fn mono_ns() -> u64 {
        static T0: OnceLock<std::time::Instant> = OnceLock::new();
        T0.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
    }

    pub fn thread_cpu_ns() -> u64 {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
        let z = || FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut c, mut e, mut k, mut u) = (z(), z(), z(), z());
        // SAFETY: fills the four times of the calling thread.
        unsafe { GetThreadTimes(GetCurrentThread(), &mut c, &mut e, &mut k, &mut u) };
        let t = |f: FILETIME| (u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime)) * 100;
        t(k) + t(u)
    }

    pub fn thread_counts() -> [i64; 4] {
        [0; 4]
    }

    pub fn process_alive(pid: u32) -> bool {
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        const STILL_ACTIVE: u32 = 259;
        // SAFETY: plain calls; the handle is closed here.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(h, &mut code) != 0;
            CloseHandle(h);
            ok && code == STILL_ACTIVE
        }
    }

    struct View {
        len: usize,
        fd: Fd,
        off: u64,
        prot: ProtBits,
    }

    #[derive(Default)]
    struct Os {
        /// Our views at title (and caller) addresses, by start.
        views: BTreeMap<usize, View>,
        /// The home view of each section: address, bytes.
        homes: HashMap<Fd, (usize, usize)>,
        /// `UMEM_FAULT_LOG`: the last changes (time, start, bytes, whether a view was mapped), for
        /// the line of a fault that is passed on.
        recent: std::collections::VecDeque<(u64, usize, usize, bool)>,
    }

    fn os() -> MutexGuard<'static, Os> {
        static OS: OnceLock<Mutex<Os>> = OnceLock::new();
        OS.get_or_init(|| {
            // SAFETY: the handler only reads atomics and takes the lock above.
            unsafe { AddVectoredExceptionHandler(1, Some(on_fault)) };
            Mutex::new(Os::default())
        })
        .lock()
        .unwrap_or_else(|e| e.into_inner())
    }

    /// The addresses whose views are unmapped for a moment by the change under way (under the lock).
    static BUSY: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

    /// An access violation where a change unmapped views for a moment ([`BUSY`], or a view that is
    /// accessible again when the fault arrives here): the thread met the gap. It waits for the
    /// change (the lock) and runs the instruction again.
    unsafe extern "system" fn on_fault(info: *mut EXCEPTION_POINTERS) -> i32 {
        const ACCESS_VIOLATION: u32 = 0xC000_0005;
        // SAFETY: the system's record of the exception.
        let rec = unsafe { &*(*info).ExceptionRecord };
        if rec.ExceptionCode as u32 != ACCESS_VIOLATION || rec.NumberParameters < 2 {
            return 0; // EXCEPTION_CONTINUE_SEARCH
        }
        let (write, at) = (rec.ExceptionInformation[0] == 1, rec.ExceptionInformation[1]);
        let (lo, hi) = (BUSY[0].load(SeqCst), BUSY[1].load(SeqCst));
        if at >= lo && at < hi {
            drop(os());
            return -1; // EXCEPTION_CONTINUE_EXECUTION
        }
        // The change may be over by the time the fault gets here: an address in a view of ours
        // whose protection allows the access now is tried again. (A page the caller guards
        // read-only still faults for a write, and goes on to the caller's handler.)
        if rec.ExceptionInformation[0] > 1 {
            return 0;
        }
        let o = os();
        let ours = o.views.range(..=at).next_back().is_some_and(|(&s, v)| at < s + v.len);
        drop(o);
        let m = query(at);
        let allowed = m.State == MEM_COMMIT && (m.Protect == PAGE_READWRITE || (!write && m.Protect == PAGE_READONLY));
        if fault_log() && !(ours && allowed) {
            // Passed on: with the last changes of the 64 KiB around the address (ms ago, start, bytes, mapped or unmapped).
            let now = mono_ns();
            let near: Vec<String> = os().recent.iter().filter(|r| r.1 < (at | 0xffff) + 1 && r.1 + r.2 > at & !0xffff)
                .map(|r| format!("{:.1} ms ago {:#x}+{:#x} {}", (now - r.0) as f64 / 1e6, r.1, r.2, if r.3 { "mapped" } else { "unmapped" })).collect();
            eprintln!("
umem fault passed on: {} {at:#x} ours {ours} state {:#x} protect {:#x} type {:#x}; changes there: [{}]", if write { "write" } else { "read" }, m.State, m.Protect, m.Type, near.join("; "));
        }
        if ours && allowed { -1 } else { 0 }
    }

    /// `UMEM_FAULT_LOG=1` (debug): a line on stderr for each fault in the title's address space
    /// that the handler passes on, with the recent changes around its address.
    fn fault_log() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("UMEM_FAULT_LOG").is_some())
    }

    fn last() -> io::Error {
        io::Error::last_os_error()
    }

    fn fail(what: &str, at: usize, len: usize) -> io::Error {
        let e = last();
        io::Error::new(e.kind(), format!("{what} at {at:#x}+{len:#x}: {e}"))
    }

    /// A new section of `size` bytes and its home view (what Vulkan imports). The pages are zero.
    pub fn new_section(size: u64) -> io::Result<(Fd, *mut u8)> {
        // SAFETY: plain calls; the view is ours until `close`.
        unsafe {
            let h = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE | SEC_COMMIT, (size >> 32) as u32, size as u32, std::ptr::null());
            if h.is_null() {
                return Err(fail("CreateFileMapping", 0, size as usize));
            }
            let v = MapViewOfFile(h, FILE_MAP_ALL_ACCESS, 0, 0, size as usize);
            if v.Value.is_null() {
                let e = fail("MapViewOfFile (home)", 0, size as usize);
                CloseHandle(h);
                return Err(e);
            }
            os().homes.insert(h as Fd, (v.Value as usize, size as usize));
            Ok((h as Fd, v.Value.cast()))
        }
    }

    /// Unmaps the home view and closes the section (its pages go when the last view does).
    /// Ends the process at once with a failure status: no exit handlers, no unwinding.
    pub fn exit_failure() -> ! {
        // SAFETY: ends this process; the call does not come back.
        unsafe { windows_sys::Win32::System::Threading::TerminateProcess(GetCurrentProcess(), EXIT_FAILURE as u32) };
        std::process::abort()
    }

    /// The status [`exit_failure`] ends the process with.
    pub const EXIT_FAILURE: i32 = 1;

    pub unsafe fn close(fd: Fd) {
        if let Some((home, _)) = os().homes.remove(&fd) {
            // SAFETY: `home` is the home view of `fd`, mapped by this module and unmapped once here.
            unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: home as *mut c_void }) };
        }
        // SAFETY: the caller owns `fd` and does not use it again.
        unsafe { CloseHandle(fd as HANDLE) };
    }

    /// Runs `f` on `len` bytes of the chunk from `off` (through its home view).
    pub unsafe fn peek(fd: Fd, off: u64, len: usize, f: impl FnOnce(*const u8)) -> bool {
        let home = os().homes.get(&fd).copied();
        match home {
            Some((p, size)) if off as usize + len <= size => {
                f((p + off as usize) as *const u8);
                true
            }
            _ => false,
        }
    }

    fn query(at: usize) -> MEMORY_BASIC_INFORMATION {
        let mut m = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: fills `m`.
        unsafe { VirtualQuery(at as *const c_void, &mut m, std::mem::size_of::<MEMORY_BASIC_INFORMATION>()) };
        m
    }

    /// The end of the allocation that begins at `base`.
    fn allocation_end(base: usize) -> usize {
        let mut p = base;
        loop {
            let m = query(p);
            if m.RegionSize == 0 || m.State == MEM_FREE || m.AllocationBase as usize != base {
                return p;
            }
            p = m.BaseAddress as usize + m.RegionSize;
        }
    }

    unsafe fn placeholder(at: usize, len: usize) -> bool {
        // SAFETY: reserves address space as a placeholder; nothing that exists is touched.
        unsafe { !VirtualAlloc2(GetCurrentProcess(), at as *const c_void, len, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, std::ptr::null_mut(), 0).is_null() }
    }

    /// Makes `[at, at + len)` (none of it a view of ours any more) placeholders: free space is
    /// reserved, a placeholder that reaches out of the range is split at the range's edge, and a
    /// private allocation of the caller's that lies wholly in the range (what the PE side committed
    /// for the title before it asked for our memory under it) is released for one.
    unsafe fn clear(at: usize, len: usize) -> io::Result<()> {
        let end = at + len;
        let mut p = at;
        while p < end {
            let m = query(p);
            let (rs, re) = (m.BaseAddress as usize, m.BaseAddress as usize + m.RegionSize);
            if m.RegionSize == 0 {
                return Err(fail("VirtualQuery", p, end - p));
            }
            let (lo, hi) = (p, re.min(end));
            if m.State == MEM_FREE {
                // SAFETY: the caller owns the range, and it is free.
                if !unsafe { placeholder(lo, hi - lo) } {
                    return Err(fail("reserving free space as a placeholder", lo, hi - lo));
                }
            } else if m.Type != MEM_PRIVATE {
                return Err(io::Error::other(format!("{lo:#x}+{:#x} is a view or image that is not umem's", hi - lo)));
            } else {
                let base = m.AllocationBase as usize;
                let aend = allocation_end(base);
                if m.State == MEM_RESERVE && (base < at || aend > end || rs < at || re > end) {
                    // A placeholder that reaches past the range: cut our part out (fails on a plain
                    // reservation, which cannot be shared with a view).
                    let (a, b) = (base.max(at), aend.min(end));
                    // SAFETY: `[a, b)` is a placeholder inside the caller's range; the split keeps it reserved.
                    if unsafe { VirtualFree(a as *mut c_void, b - a, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) } == 0 {
                        return Err(fail("splitting a placeholder (a plain reservation reaching out of the range?)", a, b - a));
                    }
                    p = b;
                    continue;
                }
                if base < at || aend > end {
                    return Err(io::Error::other(format!(
                        "{at:#x}+{len:#x} holds part of a private allocation {base:#x}..{aend:#x}: only a whole one can be replaced"
                    )));
                }
                // A whole allocation in the range. A reservation is taken for a placeholder and
                // stays (the system does not tell the two apart; a view over a plain one fails).
                // A commit that replaced a placeholder goes back to it; a plain commit is released
                // and its range reserved again.
                let committed = m.State == MEM_COMMIT;
                // SAFETY: the allocation lies wholly in the caller's range, so it is the caller's to release.
                if unsafe { VirtualFree(base as *mut c_void, aend - base, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) } == 0 && committed {
                    // SAFETY: as above.
                    if unsafe { VirtualFree(base as *mut c_void, 0, MEM_RELEASE) } == 0 {
                        return Err(fail("releasing the caller's allocation", base, aend - base));
                    }
                    // Between the release and the reservation another thread's allocation can
                    // land in the range (the system places it; the graphics driver's threads
                    // allocate at any time). A short-lived one goes again: tried for a while.
                    let mut tries = 0;
                    // SAFETY: the range was just released; the reservation fails while anything else holds part of it.
                    while !unsafe { placeholder(base, aend - base) } {
                        tries += 1;
                        if tries == 200 {
                            // SAFETY: plain data filled in by the query.
                            let mut who: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
                            // SAFETY: a valid out pointer of the right size.
                            unsafe { VirtualQuery(base as *const c_void, &mut who, std::mem::size_of_val(&who)) };
                            return Err(io::Error::other(format!(
                                "reserving the released range as a placeholder at {base:#x}+{:#x}: taken meanwhile (at its start: allocation base {:#x}, region {:#x}, state {:#x}, type {:#x}, protect {:#x})",
                                aend - base, who.AllocationBase as usize, who.RegionSize, who.State, who.Type, who.Protect
                            )));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }
                p = aend;
                continue;
            }
            p = hi;
        }
        // One placeholder (fails harmlessly when it is one already).
        // SAFETY: the range is placeholders the caller owns; coalescing leaves them reserved.
        unsafe { VirtualFree(at as *mut c_void, len, MEM_RELEASE | MEM_COALESCE_PLACEHOLDERS) };
        Ok(())
    }

    #[cfg(test)]
    fn is_placeholder(m: &MEMORY_BASIC_INFORMATION) -> bool {
        m.State == MEM_RESERVE
    }

    /// Maps the section over the placeholder that covers `[at, at + len)`, cut out of it first.
    unsafe fn map_exact(o: &mut Os, at: usize, len: usize, fd: Fd, off: u64, prot: ProtBits, piece: usize) -> io::Result<()> {
        let mut p = at;
        let end = at + len;
        while p < end {
            let hi = ((p / piece + 1) * piece).min(end);
            // Cut the piece out (fails harmlessly when it is the whole placeholder).
            // SAFETY: `[p, hi)` lies in the placeholder covering the range, and `fd` is a section handle.
            unsafe { VirtualFree(p as *mut c_void, hi - p, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) };
            // SAFETY: as above; the view replaces the placeholder piece.
            let v = unsafe { MapViewOfFile3(fd as HANDLE, GetCurrentProcess(), p as *const c_void, off + (p - at) as u64, hi - p, MEM_REPLACE_PLACEHOLDER, PAGE_READWRITE, std::ptr::null_mut(), 0) };
            if v.Value as usize != p {
                return Err(fail("MapViewOfFile3 over a placeholder", p, hi - p));
            }
            // A view's protection can be lowered and raised again only up to what it was mapped
            // with, so every view is mapped read-write and then given its own.
            let mut old = 0;
            // SAFETY: `[p, hi)` is the view just mapped.
            if prot != PAGE_READWRITE && unsafe { VirtualProtect(p as *const c_void, hi - p, prot, &mut old) } == 0 {
                return Err(fail("VirtualProtect of a new view", p, hi - p));
            }
            o.views.insert(p, View { len: hi - p, fd, off: off + (p - at) as u64, prot });
            p = hi;
        }
        Ok(())
    }

    /// The regions of `[from, to)` whose protection is not `usual`: start, bytes, protection.
    fn protections(from: usize, to: usize, usual: ProtBits, out: &mut Vec<(usize, usize, ProtBits)>) {
        let mut p = from;
        while p < to {
            let m = query(p);
            if m.RegionSize == 0 {
                return;
            }
            let hi = (m.BaseAddress as usize + m.RegionSize).min(to);
            if m.Protect != usual && m.Protect != 0 {
                out.push((p, hi - p, m.Protect));
            }
            p = hi;
        }
    }

    /// `[at, at + len)` becomes a view of the section (`new`) or one placeholder (None), whatever
    /// of ours was there; the parts of our views outside it stay (mapped again).
    unsafe fn replace(at: usize, len: usize, new: Option<(Fd, u64, ProtBits)>, piece: usize) -> io::Result<()> {
        let end = at + len;
        let mut o = os();
        if fault_log() {
            if o.recent.len() == 8192 {
                o.recent.pop_front();
            }
            o.recent.push_back((mono_ns(), at, len, new.is_some()));
        }
        let over: Vec<usize> = o.views.range(..end).rev().take_while(|(&s, v)| s + v.len > at).map(|(&s, _)| s).collect();
        // The views there show these very bytes already (two threads showed the same pages): nothing
        // to change, and no moment in which another thread's access would find them gone.
        if let Some((fd, off, prot)) = new {
            let mut next = at;
            let same = over.iter().rev().all(|&s| {
                let v = &o.views[&s];
                let fits = s == next && v.fd == fd && v.prot == prot && v.off == off + (s - at) as u64;
                next = s + v.len;
                fits
            });
            if same && next == end {
                return Ok(());
            }
        }
        let mut rest = Vec::new();
        let (mut lo, mut hi) = (at, end);
        // Pages of the remainders whose protection differs from their view's (the caller's write
        // guards): given back after the remainders are mapped again.
        let mut guards = Vec::new();
        for &s in &over {
            let v = &o.views[&s];
            let e = s + v.len;
            if s < at {
                rest.push((s, at - s, v.fd, v.off, v.prot));
                protections(s, at, v.prot, &mut guards);
                lo = lo.min(s);
            }
            if e > end {
                rest.push((end, e - end, v.fd, v.off + (end - s) as u64, v.prot));
                protections(end, e, v.prot, &mut guards);
                hi = hi.max(e);
            }
        }
        if !rest.is_empty() {
            BUSY[0].store(lo, SeqCst);
            BUSY[1].store(hi, SeqCst);
        }
        let mut result = Ok(());
        for s in over {
            o.views.remove(&s);
            // SAFETY: `s` is the start of one of our views; it goes back to a placeholder.
            if unsafe { UnmapViewOfFile2(GetCurrentProcess(), MEMORY_MAPPED_VIEW_ADDRESS { Value: s as *mut c_void }, MEM_PRESERVE_PLACEHOLDER) } == 0 {
                result = Err(fail("UnmapViewOfFile2", s, 0));
            }
        }
        for (s, l, fd, off, prot) in rest {
            // SAFETY: `[s, s + l)` was just returned to placeholders.
            if let Err(e) = unsafe { map_exact(&mut o, s, l, fd, off, prot, piece) } {
                result = Err(e);
            }
        }
        for (s, l, prot) in guards {
            let mut old = 0;
            // SAFETY: `[s, s + l)` is a range of our views.
            unsafe { VirtualProtect(s as *const c_void, l, prot, &mut old) };
        }
        BUSY[1].store(0, SeqCst);
        BUSY[0].store(0, SeqCst);
        result?;
        // SAFETY: the views in the range are unmapped above; the caller owns the range.
        unsafe { clear(at, len) }?;
        if let Some((fd, off, prot)) = new {
            // SAFETY: the range was just made placeholders.
            unsafe { map_exact(&mut o, at, len, fd, off, prot, piece) }?;
        }
        Ok(())
    }

    pub unsafe fn map_fd(fd: Fd, off: u64, len: u64, at: usize, prot: ProtBits) -> io::Result<()> {
        // SAFETY: the caller's contract for `map_fd` is `replace`'s.
        unsafe { replace(at, len as usize, Some((fd, off, prot)), PIECE) }
    }

    /// [`map_fd`] for pages that are replaced one at a time later (a page pool's views).
    pub unsafe fn map_fd_paged(fd: Fd, off: u64, len: u64, at: usize, prot: ProtBits) -> io::Result<()> {
        // SAFETY: the caller's contract for `map_fd_paged` is `replace`'s.
        unsafe { replace(at, len as usize, Some((fd, off, prot)), PAGE_PIECE) }
    }

    /// Makes `[at, at + len)` ready for views: one placeholder, whatever was there (the caller's
    /// whole allocation, views of ours). Views over parts of it can follow.
    pub unsafe fn prepare(at: usize, len: usize) -> io::Result<()> {
        // SAFETY: the caller's contract for `prepare` is `replace`'s.
        unsafe { replace(at, len, None, PIECE) }
    }

    /// Replace `[at, at+len)` by an inaccessible reservation (one placeholder).
    pub unsafe fn map_none(at: usize, len: u64) {
        // SAFETY: the caller's contract for `map_none` is `replace`'s.
        if let Err(e) = unsafe { replace(at, len as usize, None, PIECE) } {
            crate::warn(&format!("umem: ERROR unmapping {at:#x}+{len:#x}: {e}"));
        }
    }

    /// Reserve address space (a placeholder). With `at`, exactly there: `Ok(None)` when it is taken.
    pub fn reserve(at: Option<usize>, len: u64) -> io::Result<Option<usize>> {
        // SAFETY: reserves; touches nothing that exists.
        let p = unsafe {
            VirtualAlloc2(GetCurrentProcess(), at.unwrap_or(0) as *const c_void, len as usize, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, std::ptr::null_mut(), 0)
        };
        match (p.is_null(), at) {
            (false, _) => Ok(Some(p as usize)),
            (true, Some(_)) => Ok(None),
            (true, None) => Err(last()),
        }
    }

    /// The protection of our views in `[at, at + len)`; what is not a view of ours is left alone.
    pub unsafe fn protect(at: usize, len: usize, prot: ProtBits) -> io::Result<()> {
        let end = at + len;
        let mut o = os();
        let over: Vec<usize> = o.views.range(..end).rev().take_while(|(&s, v)| s + v.len > at).map(|(&s, _)| s).collect();
        for s in over {
            let v = o.views.get_mut(&s).unwrap();
            let (a, b) = (s.max(at), (s + v.len).min(end));
            let mut old = 0;
            // SAFETY: `[a, b)` lies in one of our views.
            if unsafe { VirtualProtect(a as *const c_void, b - a, prot, &mut old) } == 0 {
                return Err(fail("VirtualProtect", a, b - a));
            }
            if a == s && b == s + v.len {
                v.prot = prot;
            }
        }
        Ok(())
    }

    /// Ends the process at once (the strict mode of `loud`).
    pub fn kill_self() -> ! {
        std::process::abort()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn section(mib: u64) -> (Fd, *mut u8) {
            new_section(mib << 20).unwrap()
        }

        /// A view may begin at any page of a section and of a placeholder.
        #[test]
        fn a_view_over_part_of_a_view_keeps_the_rest() {
            unsafe {
                let (fd, home) = section(8);
                let at = reserve(None, 8 << 20).unwrap().unwrap();
                assert!(is_placeholder(&query(at)));
                map_fd(fd, 0, 8 << 20, at, PROT_RW).unwrap();
                for i in 0..(8usize << 20) / 4096 {
                    *(home.add(i * 4096) as *mut u32) = i as u32;
                }
                let rd = |a: usize| *(a as *const u32);
                assert_eq!(rd(at + 5 * 4096), 5);
                // Page 3 of the section over page 700 (4 KiB granular, in the middle of a piece).
                map_fd(fd, 3 * 4096, 4096, at + 700 * 4096, PROT_RW).unwrap();
                assert_eq!((rd(at + 699 * 4096), rd(at + 700 * 4096), rd(at + 701 * 4096)), (699, 3, 701));
                assert_eq!(rd(at + 2047 * 4096), 2047);
                // A page of the rest that was read-only (a write guard) stays so through another change.
                let mut was = 0;
                VirtualProtect((at + 600 * 4096) as *const c_void, 4096, PAGE_READONLY, &mut was);
                map_fd(fd, 4 * 4096, 4096, at + 701 * 4096, PROT_RW).unwrap();
                assert_eq!((query(at + 600 * 4096).Protect, query(at + 601 * 4096).Protect, rd(at + 701 * 4096)), (PAGE_READONLY, PAGE_READWRITE, 4));
                // A hole: the rest stays, the hole faults (not tested), and it takes a view again.
                map_none(at + 0x10_0000, 0x30_0000);
                assert_eq!((rd(at + 0xf_f000), rd(at + 0x40_0000)), (0xff, 0x400));
                assert!(is_placeholder(&query(at + 0x10_0000)));
                assert_eq!(query(at + 0x10_0000).RegionSize, 0x30_0000, "one placeholder");
                map_fd(fd, 0, 0x30_0000, at + 0x10_0000, PROT_READ).unwrap();
                assert_eq!(rd(at + 0x10_1000), 1);
                protect(at, 8 << 20, PROT_READ).unwrap();
                protect(at, 8 << 20, PROT_RW).unwrap();
                *((at + 0x10_1000) as *mut u32) = 77;
                assert_eq!(*(home.add(0x1000) as *const u32), 77);
                map_none(at, 8 << 20);
                assert_eq!(query(at).RegionSize, 8 << 20, "one placeholder again");
                assert!(os().views.range(at..at + (8 << 20)).next().is_none());
                close(fd);
            }
        }

        /// What the PE side hands over: memory it committed itself (plain, or over a placeholder).
        #[test]
        fn the_callers_commit_is_replaced() {
            unsafe {
                use windows_sys::Win32::System::Memory::VirtualAlloc;
                let (fd, home) = section(1);
                let plain = VirtualAlloc(std::ptr::null(), 1 << 20, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) as usize;
                map_fd(fd, 0, 1 << 20, plain, PROT_RW).unwrap();
                *(plain as *mut u32) = 9;
                assert_eq!(*(home as *const u32), 9);
                map_none(plain, 1 << 20);
                let ph = reserve(None, 4 << 20).unwrap().unwrap();
                VirtualFree((ph + (1 << 20)) as *mut c_void, 1 << 20, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER);
                let c = VirtualAlloc2(GetCurrentProcess(), (ph + (1 << 20)) as *const c_void, 1 << 20, MEM_RESERVE | MEM_COMMIT | MEM_REPLACE_PLACEHOLDER, PAGE_NOACCESS, std::ptr::null_mut(), 0);
                assert_eq!(c as usize, ph + (1 << 20));
                map_fd(fd, 0, 1 << 20, ph + (1 << 20), PROT_RW).unwrap();
                assert_eq!(*((ph + (1 << 20)) as *const u32), 9);
                map_none(ph + (1 << 20), 1 << 20);
                // The caller frees its placeholder as it would have freed its commit.
                assert!(is_placeholder(&query(ph + (1 << 20))));
                close(fd);
            }
        }

        /// A thread reading a view while pages inside it are replaced never sees the gap.
        #[test]
        fn a_reader_waits_out_the_gap() {
            unsafe {
                let (fd, home) = section(4);
                let at = reserve(None, 2 << 20).unwrap().unwrap();
                map_fd(fd, 0, 2 << 20, at, PROT_RW).unwrap();
                *(home as *mut u32) = 5;
                let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let s2 = stop.clone();
                let t = std::thread::spawn(move || {
                    let mut n = 0u64;
                    while !s2.load(SeqCst) {
                        assert_eq!(std::ptr::read_volatile(at as *const u32), 5);
                        n += 1;
                    }
                    n
                });
                for i in 0..2000 {
                    map_fd(fd, (2 << 20) + (i % 16) * 4096, 4096, at + 0x8_0000, PROT_RW).unwrap();
                }
                // The same pages shown again where they are: nothing is unmapped.
                map_fd_paged(fd, 0, 1 << 20, at + (1 << 20), PROT_RW).unwrap();
                let first = os().views.range(at + (1 << 20)..).next().map(|(&s, v)| (s, v.len));
                map_fd_paged(fd, 0, 1 << 20, at + (1 << 20), PROT_RW).unwrap();
                assert_eq!(os().views.range(at + (1 << 20)..).next().map(|(&s, v)| (s, v.len)), first);
                stop.store(true, SeqCst);
                assert!(t.join().unwrap() > 0);
                map_none(at, 2 << 20);
                close(fd);
            }
        }
    }
}
