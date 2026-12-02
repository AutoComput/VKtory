//! The renderer's reads of this process's own memory (title memory): `read_self` and `peek_small`
//! (moved from live.rs).

use std::panic::Location;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};

/// umem, for the reads' placement check ([`read_self`]).
pub(crate) static UMEM: std::sync::OnceLock<Arc<umem::Memory>> = std::sync::OnceLock::new();

mod census;

/// Reads `out.len()` bytes at `addr` of this process; false when any of it is not mapped, or is
/// VRAM / write-combined GTT (umem's checked entry point: counted and warned, never read).
#[track_caller]
pub fn read_self(addr: u64, out: &mut [u8]) -> bool {
    read_self_inner(addr, out, Location::caller())
}

fn read_self_inner(addr: u64, out: &mut [u8], at: &'static Location<'static>) -> bool {
    if addr == 0 || out.is_empty() {
        return out.is_empty();
    }
    let slow = UMEM.get().is_some_and(|m| !m.cpu_read_ok(addr as usize, out.len() as u64, "vkback live read_self"));
    crate::cardmem::note(crate::cardmem::Read::ReadSelf, addr, out.len());
    if census::on() {
        census::note("read_self", at, addr, out.len(), slow);
    }
    if slow {
        return false;
    }
    read_own(addr, out) || (census::on() && census::retry(addr, || read_own(addr, out)))
}

#[cfg(unix)]
fn read_own(addr: u64, out: &mut [u8]) -> bool {
    let local = libc::iovec { iov_base: out.as_mut_ptr().cast(), iov_len: out.len() };
    let remote = libc::iovec { iov_base: addr as *mut libc::c_void, iov_len: out.len() };
    let n = unsafe { libc::process_vm_readv(libc::getpid(), &local, 1, &remote, 1, 0) };
    if n == out.len() as isize {
        return true;
    }
    // umem's own mappings (VRAM, write-combined GTT) are PFN mappings process_vm_readv refuses;
    // they are never read by the CPU here (0.02-0.16 GB/s): the GPU fills textures from them.
    false
}

/// ReadProcessMemory on this process: the kernel copies with its fault-safe copy and fails (never
/// raises) when a page in the range is not readable. umem's views are sections, which it reads.
#[cfg(windows)]
fn read_own(addr: u64, out: &mut [u8]) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut n = 0usize;
    // SAFETY: `out` has room for `out.len()` bytes; a bad source range makes the call fail.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), addr as *const _, out.as_mut_ptr().cast(), out.len(), &mut n) };
    ok != 0 && n == out.len()
}

/// Reads a few bytes (a label, a fence value) at `addr` of this process, umem's mappings included:
/// through a pipe, whose write copies from our own address space with the kernel's fault-safe
/// copy (EFAULT, never a signal) and, unlike `process_vm_readv`, works on umem's PFN mappings. For
/// small reads only: from VRAM it is slow per byte, which does not matter for 8.
#[track_caller]
pub fn peek_small(addr: u64, out: &mut [u8]) -> bool {
    crate::cardmem::note(crate::cardmem::Read::PeekSmall, addr, out.len());
    if census::on() {
        census::note("peek_small", Location::caller(), addr, out.len(), false);
        return peek_small_inner(addr, out) || census::retry(addr, || peek_small_inner(addr, out)) || peek_backing(addr, out);
    }
    peek_small_inner(addr, out) || peek_backing(addr, out)
}

/// Reads through umem's backing ([`peek_small`] after the plain read failed): a GPU-only view (umem
/// `pool_view_gpu_only`, the title's 0x800 view spaces) has no CPU mapping, yet the GPU writes values
/// there that vkback waits on. Counted ([`backing_reads`]).
fn peek_backing(addr: u64, out: &mut [u8]) -> bool {
    let ok = UMEM.get().is_some_and(|m| m.read_backing(addr as usize, out).is_ok());
    if ok {
        BACKING_READS.fetch_add(1, Relaxed);
    }
    ok
}

static BACKING_READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Small reads served from umem's backing so far ([`peek_backing`]).
pub fn backing_reads() -> u64 {
    BACKING_READS.load(Relaxed)
}

fn peek_small_inner(addr: u64, out: &mut [u8]) -> bool {
    static PIPE: Mutex<Option<Peeker>> = Mutex::new(None);
    let mut p = umem::lockwait::lock(&PIPE).unwrap_or_else(|e| e.into_inner());
    if p.is_none() {
        *p = Peeker::new();
    }
    p.as_ref().is_some_and(|p| p.peek(addr, out))
}

/// Fault-safe reads of this process's memory ([`peek_small`] has one behind a lock; a diagnostic
/// thread that reads a lot takes its own, so it never holds the renderer's up). On Windows it holds
/// nothing: each read is a ReadProcessMemory on this process ([`read_own`]).
#[cfg(windows)]
pub(crate) struct Peeker;

#[cfg(windows)]
impl Peeker {
    pub(crate) fn new() -> Option<Peeker> {
        Some(Peeker)
    }

    /// Reads `out.len()` bytes (at most 32 KiB) at `addr`; false when any of it is not mapped.
    pub(crate) fn peek(&self, addr: u64, out: &mut [u8]) -> bool {
        if addr == 0 || out.is_empty() || out.len() > 32768 {
            return false;
        }
        read_own(addr, out)
    }
}

/// A pipe for fault-safe reads of this process's memory ([`peek_small`] has one behind a lock; a
/// diagnostic thread that reads a lot takes its own, so it never holds the renderer's up).
#[cfg(unix)]
pub(crate) struct Peeker {
    r: i32,
    w: i32,
}

#[cfg(unix)]
impl Peeker {
    pub(crate) fn new() -> Option<Peeker> {
        let mut fds = [0i32; 2];
        // SAFETY: `fds` takes the two descriptors.
        (unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) } == 0).then_some(Peeker { r: fds[0], w: fds[1] })
    }

    /// Reads `out.len()` bytes (at most 32 KiB) at `addr`; false when any of it is not mapped.
    pub(crate) fn peek(&self, addr: u64, out: &mut [u8]) -> bool {
        if addr == 0 || out.is_empty() || out.len() > 32768 {
            return false;
        }
        let (r, w) = (self.r, self.w);
        let n = out.len();
        let mut done = 0;
        while done < n {
            // SAFETY: the kernel copies from our address space with its fault-safe copy (EFAULT, never a
            // signal); `out` has room for the bytes after `done`.
            let wrote = unsafe { libc::write(w, (addr as *const u8).add(done).cast(), n - done) };
            if wrote <= 0 {
                // EFAULT: a byte in the range is not mapped. EAGAIN: the pipe held bytes from a
                // failed read. Either way nothing may stay in the pipe.
                self.drain();
                return false;
            }
            let wrote = wrote as usize;
            let mut got = 0;
            while got < wrote {
                // SAFETY: the pipe holds `wrote` bytes and `out` has room for them.
                let rn = unsafe { libc::read(r, out[done + got..].as_mut_ptr().cast(), wrote - got) };
                if rn <= 0 {
                    self.drain();
                    return false;
                }
                got += rn as usize;
            }
            done += wrote;
            // A short write is a full pipe (8 KiB here, `ulimit -p 8`) or an unmapped page after
            // `done`; the next write tells which (gi-chain run t1 was the unmapped case).
        }
        true
    }

    /// Empties the pipe after a failed read, so the next peek starts from an empty one.
    fn drain(&self) {
        let mut junk = [0u8; 4096];
        loop {
            // SAFETY: `junk` is ours; the pipe is non-blocking.
            let n = unsafe { libc::read(self.r, junk.as_mut_ptr().cast(), junk.len()) };
            if n <= 0 {
                return;
            }
        }
    }
}

#[cfg(unix)]
impl Drop for Peeker {
    fn drop(&mut self) {
        // SAFETY: the descriptors are this pipe's own.
        unsafe {
            libc::close(self.r);
            libc::close(self.w);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::peek_small;

    /// boat30-3 (C2): a GPU wait value in a GPU-only view (nothing mapped for the CPU there) is read through
    /// umem's backing, with its real value, not taken as unreadable ("met"). Needs the GPU (umem's device):
    /// `cargo test -p vkback --lib -- --ignored gpu_only`.
    #[test]
    #[ignore = "needs the GPU (umem device)"]
    fn gpu_only_wait_value_is_read_through_umem() {
        let cfg = umem::Config { chunk_size: 16 << 20, ..Default::default() };
        let mem = std::sync::Arc::new(umem::Memory::new(cfg).expect("umem"));
        let w = umem::reserve(Some(0x2a00_0000_0000), 256 << 20).expect("reserve");
        let pool = mem.create_pool(umem::Kind::GttCached, 64 << 20, 4 << 20).unwrap();
        let (cpu, gpu) = (w, w + (128 << 20));
        mem.pool_view(pool, 0, 64 << 10, cpu).unwrap();
        mem.pool_view_gpu_only(pool, 0, 64 << 10, gpu, None).unwrap();
        // The value as the GPU (or another view) left it in the page.
        unsafe { ((cpu + 256) as *mut u64).write_volatile(0x0123_4567_89ab_cdef) };
        let _ = super::UMEM.set(mem.clone());
        let mut raw = [0u8; 8];
        assert!(peek_small((gpu + 256) as u64, &mut raw), "a GPU-only wait value must be readable");
        assert_eq!(u64::from_le_bytes(raw), 0x0123_4567_89ab_cdef);
        assert!(super::backing_reads() >= 1);
        // Nothing of umem's there: still unreadable (the caller's rule-32 path).
        assert!(!peek_small((gpu + (64 << 10)) as u64, &mut raw));
        mem.unview(gpu, 64 << 10).unwrap();
        mem.unview(cpu, 64 << 10).unwrap();
        mem.destroy_pool(pool).unwrap();
    }

    /// A range readable only at its start is written into the pipe in part; those bytes must not
    /// stay there (they filled the pipe, and every later peek of the run failed).
    #[test]
    #[cfg(unix)]
    fn a_peek_that_ends_in_unmapped_memory_leaves_the_pipe_empty() {
        const PAGE: usize = 4096;
        // SAFETY: an anonymous mapping of our own, its second half made inaccessible. Not unmapped: the
        // tests run on parallel threads, and another test's mmap could land in a freed range between
        // here and the peeks (it did, ~1 run in 7). A PROT_NONE page faults the kernel's copy as an
        // unmapped one does.
        let at = unsafe { libc::mmap(std::ptr::null_mut(), 16 * PAGE, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0) };
        assert_ne!(at, libc::MAP_FAILED);
        unsafe {
            std::ptr::write_bytes(at.cast::<u8>(), 0x5a, 8 * PAGE);
            assert_eq!(libc::mprotect(at.cast::<u8>().add(8 * PAGE).cast(), 8 * PAGE, libc::PROT_NONE), 0);
        }
        let mut out = vec![0u8; 8 * PAGE];
        // 7 readable pages, then nothing: more than a pipe holds over the 40 tries if they stayed in it.
        for _ in 0..40 {
            assert!(!peek_small(at as u64 + PAGE as u64, &mut out));
        }
        assert!(peek_small(at as u64, &mut out));
        assert!(out.iter().all(|b| *b == 0x5a));
        unsafe { libc::munmap(at, 16 * PAGE) };
    }
}
