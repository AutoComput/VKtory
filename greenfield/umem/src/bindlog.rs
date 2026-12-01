//! Sparse bind log (`UMEM_BINDLOG=<file>`): one line per queued bind or unbind of a title range
//! (`ns bind|unbind start len`, CLOCK_MONOTONIC, hex range) and one per completed flush
//! (`ns flushed <buffers> n=<flush> after=<reader value> binds=<queued>-><sent>`; since the binds are ordered on
//! the GPU (`binds`), a line marks when the flush was queued, not when it ran). A caller only formats its
//! line and hands it to a writer thread over a bounded queue, never touching the file (rule 31): a slow disk
//! drops lines (counted, reported by `detach`) instead of stalling the renderer. The writer thread writes as
//! lines arrive, so the lines up to a `flushed` still reach the file promptly and survive a device loss.
//!
//! With the log on, the device also reports every GPU virtual address range it maps or unmaps
//! (VK_EXT_device_address_binding_report, the standard tool for page faults, rule 19):
//! `ns va bind|unbind base len <object type> <handle>` for every object of the device (vkback's
//! images and buffers too), and umem's chunks are named (`ns chunk new|dead id n mem buf da size kind`).
//! A kernel fault address is a 48-bit VA: compare it with `base & 0xffff_ffff_ffff`. The sparse
//! windows sit at title address + `device_bias` (0xffff_e000_0000_0000 on RADV with
//! `BIAS_REQUEST`), so a fault at 0x8xxx_xxxx_xxxx is not a title page (devlost-3, 2026-11-27).
//!
//! Owner: the gpu-perf agent (device losses 2026-11-27: TCP read permission faults at title
//! addresses in the sparse windows, <scratch>/devlost). Reason: match a fault address and its
//! kernel timestamp (`journalctl -k -o short-monotonic`) to the last binds of that page. Remove
//! when the fault is explained.

use ash::vk;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::OnceLock;

/// Lines a slow disk may leave waiting in the writer's queue before new ones are dropped and counted.
const QUEUE: usize = 4096;

/// The writer's end of the log: a bounded queue and the count of lines dropped because it was full.
struct Log {
    tx: SyncSender<Vec<u8>>,
    dropped: AtomicU64,
}

impl Log {
    /// Hands one line to the writer without blocking: a full queue drops it and counts the drop.
    fn try_push(&self, bytes: Vec<u8>) {
        if self.tx.try_send(bytes).is_err() {
            self.dropped.fetch_add(1, Relaxed);
        }
    }
}

static LOG: OnceLock<Option<Log>> = OnceLock::new();

/// Opens `path` and starts the writer thread; `None` (no thread, no log) when unset or unopenable.
fn open(path: Option<std::ffi::OsString>) -> Option<Log> {
    let path = path?;
    let file = std::fs::OpenOptions::new().create(true).append(true).open(path).ok()?;
    let (tx, rx) = sync_channel::<Vec<u8>>(QUEUE);
    std::thread::Builder::new().name("umem-bindlog".into()).spawn(move || writer(file, rx)).ok()?;
    #[cfg(test)]
    SPAWNED.fetch_add(1, Relaxed);
    Some(Log { tx, dropped: AtomicU64::new(0) })
}

/// Drains the queue and writes it out as lines arrive (no 64 KiB threshold, no timer), so a
/// `flushed` line reaches the file promptly without its caller waiting for the disk.
fn writer(mut file: std::fs::File, rx: Receiver<Vec<u8>>) {
    let mut batch = Vec::new();
    while let Ok(first) = rx.recv() {
        batch.clear();
        batch.extend_from_slice(&first);
        // Coalesce what is already queued into one write, but cap it so a busy queue can't delay a write.
        while let Ok(next) = rx.try_recv() {
            batch.extend_from_slice(&next);
            if batch.len() >= 64 << 10 { break; }
        }
        let _t = crate::span!("bind log write");
        let _ = file.write_all(&batch);
    }
}

fn log() -> Option<&'static Log> {
    LOG.get_or_init(|| open(std::env::var_os("UMEM_BINDLOG"))).as_ref()
}

fn now_ns() -> u64 {
    crate::os::mono_ns()
}

/// The log is on (`UMEM_BINDLOG`): `Memory::new` then turns on the address binding report.
pub fn on() -> bool { log().is_some() }

/// One `ns <text>` line, handed to the writer thread without blocking (dropped and counted if its queue is full).
pub fn line(text: std::fmt::Arguments) {
    if let Some(l) = log() { enqueue(l, text); }
}

fn enqueue(l: &Log, text: std::fmt::Arguments) {
    l.try_push(format!("{} {text}\n", now_ns()).into_bytes());
}

/// Lines dropped because the writer's queue was full (a slow disk). Shown on the stats line.
pub fn dropped() -> u64 {
    log().map_or(0, |l| l.dropped.load(Relaxed))
}

/// Debug-utils callback for VK_EXT_device_address_binding_report: one `va` line per report.
///
/// # Safety
///
/// Vulkan calls this with a `data` pointer valid for the duration of the callback, and its `p_next`
/// chain following the `VkBaseInStructure` rules. The function reads only within that call.
pub(crate) unsafe extern "system" fn va_report(_sev: vk::DebugUtilsMessageSeverityFlagsEXT, ty: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>, _user: *mut std::ffi::c_void) -> vk::Bool32 {
    if !ty.contains(vk::DebugUtilsMessageTypeFlagsEXT::DEVICE_ADDRESS_BINDING) || data.is_null() { return vk::FALSE; }
    // SAFETY: Vulkan keeps `data` valid for this call and the null check above has passed.
    let d = unsafe { &*data };
    let mut p = d.p_next as *const vk::BaseInStructure<'_>;
    // SAFETY: `p` is null or a valid chain node owned by `data`, valid for this call; each step is
    // checked for null before the next dereference.
    while !p.is_null() && unsafe { (*p).s_type != vk::StructureType::DEVICE_ADDRESS_BINDING_CALLBACK_DATA_EXT } { p = unsafe { (*p).p_next }; }
    if p.is_null() { return vk::FALSE; }
    // SAFETY: `p` was found in `data`'s valid chain and names the binding-report struct type.
    let b = unsafe { &*(p as *const vk::DeviceAddressBindingCallbackDataEXT<'_>) };
    // SAFETY: `p_objects` is non-null and `object_count > 0`, so Vulkan supplies at least one object.
    let (oty, h) = if d.object_count > 0 && !d.p_objects.is_null() { unsafe { ((*d.p_objects).object_type, (*d.p_objects).object_handle) } } else { (vk::ObjectType::UNKNOWN, 0) };
    let kind = if b.binding_type == vk::DeviceAddressBindingTypeEXT::BIND { "bind" } else { "unbind" };
    let internal = if b.flags.contains(vk::DeviceAddressBindingFlagsEXT::INTERNAL_OBJECT) { " internal" } else { "" };
    let th = std::thread::current();
    let th = th.name().unwrap_or("?");
    line(format_args!("va {kind} {:#x} {:#x} {oty:?} {h:#x}{internal} thread={th}", b.base_address, b.size));
    vk::FALSE
}

/// The messengers made by `attach`, by instance handle, destroyed by `detach` before the instance.
static MESSENGERS: std::sync::Mutex<Vec<(u64, ash::ext::debug_utils::Instance, vk::DebugUtilsMessengerEXT)>> = std::sync::Mutex::new(Vec::new());

/// Registers `va_report` on an instance made with VK_EXT_debug_utils.
///
/// # Safety
///
/// `entry` and `instance` must be valid for as long as the messenger lives; `detach` destroys it
/// before the instance is dropped.
pub(crate) unsafe fn attach(entry: &ash::Entry, instance: &ash::Instance) {
    let du = ash::ext::debug_utils::Instance::new(entry, instance);
    let ci = vk::DebugUtilsMessengerCreateInfoEXT::default()
        .message_severity(vk::DebugUtilsMessageSeverityFlagsEXT::INFO | vk::DebugUtilsMessageSeverityFlagsEXT::VERBOSE
            | vk::DebugUtilsMessageSeverityFlagsEXT::WARNING | vk::DebugUtilsMessageSeverityFlagsEXT::ERROR)
        .message_type(vk::DebugUtilsMessageTypeFlagsEXT::DEVICE_ADDRESS_BINDING)
        .pfn_user_callback(Some(va_report));
    // SAFETY: the instance is valid per this function's contract and the callback keeps to its own
    // contract; `None` for the allocation callbacks uses the instance's allocator.
    if let Ok(m) = unsafe { du.create_debug_utils_messenger(&ci, None) } {
        crate::lockwait::lock(&MESSENGERS).unwrap_or_else(|p| p.into_inner()).push((vk::Handle::as_raw(instance.handle()), du, m));
    }
}

/// # Safety
///
/// `instance` must be the one `attach` registered on, and still valid while this runs: the
/// messengers destroyed here belong to it. Call it before the instance is dropped.
pub(crate) unsafe fn detach(instance: &ash::Instance) {
    let raw = vk::Handle::as_raw(instance.handle());
    let mut v = crate::lockwait::lock(&MESSENGERS).unwrap_or_else(|p| p.into_inner());
    v.retain(|(i, du, m)| {
        if *i == raw {
            // SAFETY: `du` and `m` were made by `attach` on this instance, and the MESSENGERS lock
            // is held, so this is the only destroy of `m`.
            unsafe { du.destroy_debug_utils_messenger(*m, None) };
            false
        } else { true }
    });
    drop(v);
    let d = dropped();
    if d > 0 {
        crate::warn(&format!("bind log: {d} lines dropped (writer queue full, slow disk) of the lines offered"));
    }
}

pub(crate) fn bind(start: u64, len: u64, bound: bool) {
    if let Some(l) = log() {
        l.try_push(format!("{} {} {start:#x} {len:#x}\n", now_ns(), if bound { "bind" } else { "unbind" }).into_bytes());
    }
}

/// A queued bind or unbind of exactly `[start, start + len)` was replaced by the next one
/// (`binds::coalesce`): it never reaches the GPU.
pub(crate) fn coalesced(start: u64, len: u64) {
    if let Some(l) = log() {
        l.try_push(format!("{} coalesced {start:#x} {len:#x}\n", now_ns()).into_bytes());
    }
}

/// `number`: the flush's value on umem's bind timeline; `after`: the reader timeline value it waits
/// for (0: none), so a fault can be placed against the work the unbind waited on (`binds`);
/// `queued`/`sent`: the binds queued and the SparseMemoryBinds sent after merging (`binds::merge`).
pub(crate) fn flushed(buffers: usize, number: u64, after: u64, queued: usize, sent: usize) {
    if let Some(l) = log() {
        l.try_push(format!("{} flushed {buffers} n={number} after={after} binds={queued}->{sent}\n", now_ns()).into_bytes());
    }
}

#[cfg(test)]
static SPAWNED: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// A log whose queue holds one line and whose receiver is never drained.
    fn stalled() -> (Log, Receiver<Vec<u8>>) {
        let (tx, rx) = sync_channel(1);
        tx.try_send(b"full\n".to_vec()).unwrap();
        (Log { tx, dropped: AtomicU64::new(0) }, rx)
    }

    #[test]
    fn off_spawns_no_thread() {
        let before = SPAWNED.load(Relaxed);
        assert!(open(None).is_none(), "UMEM_BINDLOG unset opens no log");
        assert_eq!(SPAWNED.load(Relaxed), before, "UMEM_BINDLOG unset spawns no writer");
    }

    #[test]
    fn full_queue_drops_and_never_blocks() {
        let (log, rx) = stalled();
        let t0 = Instant::now();
        for i in 0..20_000 { enqueue(&log, format_args!("line {i}")); }
        let took = t0.elapsed();
        assert!(took < Duration::from_millis(500), "enqueue blocked on a full queue: {took:?}");
        assert_eq!(log.dropped.load(Relaxed), 20_000, "every dropped line is counted");
        assert_eq!(rx.try_recv().unwrap(), b"full\n".to_vec(), "the queued line survives");
        assert!(rx.try_recv().is_err(), "nothing blocked its way into a full queue");
    }

    #[test]
    fn line_format_is_unchanged() {
        let (tx, rx) = sync_channel(8);
        let log = Log { tx, dropped: AtomicU64::new(0) };
        enqueue(&log, format_args!("bind {:#x} {:#x}", 0x1000u64, 0x2000u64));
        let s = String::from_utf8(rx.recv().unwrap()).unwrap();
        let (ns, body) = s.split_once(' ').unwrap();
        assert!(ns.parse::<u64>().is_ok(), "ns prefix: {s:?}");
        assert_eq!(body, "bind 0x1000 0x2000\n");
    }
}
