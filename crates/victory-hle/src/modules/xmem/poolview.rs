//! Views of umem's pool pages (`VICTORY_UMEM_POOL=1`): shown at an address of the title's, in a
//! GPU-only space, over Wine's placeholder or as umem's own views on Windows, and taken away again.

use std::ffi::c_void;

use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE,
    VirtualAlloc2, VirtualFree, VirtualProtect,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use super::super::{umem, viewspace};
use super::{gpu_only_space, on_wine};

/// [`map`](super::map) of pages of umem's pool (`VICTORY_UMEM_POOL=1`), from pool offset
/// `offset` on. Not a view of the section: Wine's would show the section's
/// own pages, readable by the title's threads before umem's are over them.
/// The placeholder becomes a private commit, no access until umem's pages are
/// there, then read-write (a fault in between waits for the change).
pub(super) fn show(base: usize, len: usize, offset: u64) -> bool {
    if gpu_only_space(base, len) {
        // A view in a GPU-only space: the GPU's mapping alone ([`gpu_only_space`]). No Wine call: the
        // placeholder stays as it is, and no CPU mapping is made.
        viewspace::shown(base, len, offset);
        if !umem::pool_show_gpu_only(offset, len, base) {
            tracing::warn!(address = format_args!("{base:#x}"), len, "pool pages not shown (GPU-only view)");
            return false;
        }
        victory_gpu::title_gpu_only_mapped(base, len, true);
        return true;
    }
    if !on_wine() {
        // On Windows umem maps views of its own sections over the placeholder (cut out of the one
        // it is in first, failing harmlessly when it is the whole of it): nothing is readable there
        // before umem's pages are, and nothing of ours has to stand in.
        // SAFETY: acts only on a placeholder.
        unsafe { VirtualFree(base as *mut c_void, len, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) };
        viewspace::shown(base, len, offset);
        if !umem::pool_show(offset, len, base) {
            tracing::warn!(address = format_args!("{base:#x}"), len, "pool pages not shown");
            umem::pool_hide(base, len);
            return false;
        }
        victory_gpu::title_umem_mapped(base, len, true);
        return true;
    }
    // SAFETY: splits the placeholder around the range (failing harmlessly
    // when the range is the whole placeholder), then replaces it; both act
    // only on placeholders.
    let at = unsafe {
        VirtualFree(base as *mut c_void, len, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER);
        VirtualAlloc2(
            GetCurrentProcess(),
            base as *const c_void,
            len,
            MEM_RESERVE | MEM_COMMIT | MEM_REPLACE_PLACEHOLDER,
            PAGE_NOACCESS,
            std::ptr::null_mut(),
            0,
        )
    } as usize;
    if at != base {
        tracing::warn!(
            address = format_args!("{base:#x}"),
            len,
            error = %std::io::Error::last_os_error(),
            "mapping pool pages failed (not a placeholder?)"
        );
        return false;
    }
    let mut old = 0;
    viewspace::shown(base, len, offset);
    let shown = umem::pool_show(offset, len, base)
        // SAFETY: the commit just made; Wine opens umem's mapping over it.
        && unsafe { VirtualProtect(base as *const c_void, len, PAGE_READWRITE, &mut old) } != 0;
    if !shown {
        tracing::warn!(address = format_args!("{base:#x}"), len, error = %std::io::Error::last_os_error(), "pool pages not shown");
        umem::pool_hide(base, len);
        // SAFETY: the commit just made, back to a placeholder.
        unsafe { VirtualFree(base as *mut c_void, len, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) };
        return false;
    }
    // Private memory as far as Windows says: watched by the guards like a view.
    victory_gpu::title_umem_mapped(base, len, true);
    true
}

/// Takes pool pages shown at `at` (`len` bytes) by [`show`] away, umem's first, back to a
/// placeholder.
pub(super) fn hide(at: usize, len: usize) -> bool {
    if gpu_only_space(at, len) {
        // A GPU-only view ([`show`]): only umem's GPU mapping goes; Wine's placeholder was never touched.
        victory_gpu::title_gpu_only_mapped(at, len, false);
        viewspace::hidden(at, len);
        umem::pool_hide(at, len);
        return true;
    }
    victory_gpu::title_umem_mapped(at, len, false);
    viewspace::hidden(at, len);
    umem::pool_hide(at, len);
    if !on_wine() {
        // umem's views went back to one placeholder ([`show`]).
        return true;
    }
    // SAFETY: a commit of ours over a placeholder; it becomes one again.
    unsafe { VirtualFree(at as *mut c_void, len, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) != 0 }
}
