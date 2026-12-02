//! D3D12.X on host D3D12.
//!
//! D3D12.X records commands from code inlined into the title, which writes
//! packets into the command list while its put pointer is below a limit and
//! calls the list's method otherwise. Our lists keep the limits at zero, so
//! every command arrives here as a call, to be run on host D3D12. The
//! title's GPU addresses are CPU addresses (console memory is unified).
//!
//! [`device`] is the device object titles create, [`dxgi`] its adapter side,
//! [`resource`] heaps and resources, [`fence`] fences, [`queue`] command
//! queues, [`list`] command allocators and lists, [`descriptor`]
//! descriptor heaps, [`root`] root signatures, [`query`] query heaps,
//! [`signature`] command signatures, [`pipeline`] pipeline states,
//! [`frame`] frame pacing, [`object`] what all console graphics objects
//! share, [`console`] which console model the title sees. Planned:
//! `present` (swap chain).

pub mod card;
pub mod census;
pub mod console;
pub mod descriptor;
pub mod device;
#[cfg(windows)]
mod draw;
pub mod dxgi;
pub mod fence;
pub mod frame;
#[cfg(windows)]
mod sections;
#[cfg(windows)]
pub mod port_descriptors;
pub mod list;
pub mod unixgate;
pub mod object;
pub mod pipeline;
#[cfg(windows)]
pub mod record;
#[cfg(windows)]
pub(crate) mod vklive;
/// DirectStorage requests and bytes since the last title present (victory-hle dstorage
/// `enqueue_request`), for the frame flight recorder (vklive.rs `frame_note`, vkback frec.rs).
pub static FRAME_IO: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];
/// Heap-sync microseconds since the last title present (`descriptor::sync_heaps`, all threads), the same.
pub(crate) static FRAME_SYNC_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(windows)]
mod maporder;
#[cfg(windows)]
mod deserialize;

/// victory-hle (its input poll thread): hotkey `vk` (a Windows virtual-key code, F1-F12) went down; vkback
/// maps it to an action (greenfield/vkback hotkey.rs). Nothing without vkback live.
pub fn hotkey(vk: u8) {
    #[cfg(windows)]
    vklive::hotkey(vk);
    #[cfg(not(windows))]
    let _ = vk;
}

/// victory-hle: the title made its top-level window `hwnd`; vkback presents into it.
pub fn title_window_made(hwnd: usize) {
    #[cfg(windows)]
    vklive::title_window_made(hwnd);
    #[cfg(not(windows))]
    let _ = hwnd;
}
pub mod query;
pub mod queue;
pub mod resource;
pub mod root;
#[cfg(windows)]
mod safecopy;
#[cfg(windows)]
mod spread;
#[cfg(windows)]
mod cores;
#[cfg(windows)]
pub mod shader_cache;
pub mod signature;
mod switch;
pub mod timeline;
#[cfg(windows)]
pub mod titlewrite;
#[cfg(windows)]
mod upload;
mod upload_wait;
#[cfg(windows)]
mod watch;

#[cfg(windows)]
pub use upload::gpu_memory_by as upload_gpu_memory_by;

/// What a caught panic carried, as text (for the log of a helper thread
/// that catches one).
pub(crate) fn panic_text(panic: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = panic.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = panic.downcast_ref::<String>() {
        s.clone()
    } else {
        "(no message)".to_owned()
    }
}

/// victory-hle (xmem's page remaps): `n` more of counter `which` on the vkback stats line
/// (0 page ops asked, 1 of them the page already there and skipped, 2 CopyPageMappings calls,
/// 3 their pages, 4 of those pages kind 1, one pool page shown at many addresses).
#[cfg(windows)]
pub fn count_page_ops(which: usize, n: u64) {
    if let Some(c) = vklive::PAGE_OPS.get(which) {
        c.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(windows)]
pub use sections::{title_memory_section, title_memory_section_gone, title_memory_view};
#[cfg(windows)]
pub use watch::{
    kernel_writing, lock_waits, title_memory_allocated, title_memory_freed, title_memory_reading, title_memory_remapped,
    title_memory_remapping, title_memory_splitting, title_memory_unmapping, title_memory_written,
    title_gpu_only_mapped, title_placeholder_reserved, title_umem_mapped,
    writing as kernel_will_write,
};
