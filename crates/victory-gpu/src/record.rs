//! The title's GPU calls as events for vkback live (Windows builds; `crate::vklive`
//! hands them to the unix side). The format is vicrec's (`greenfield/vicrec`, `VICREC02`): an
//! event is its kind (u8), its sequence number (u64: one order across all threads), the length
//! of its payload (u32) and the payload. Little-endian throughout. A call's payload is the entry
//! it called (u16), the object it was called on (u64), then its arguments in order: integers
//! and floats at their own size, an object or an address as u64, memory as its length (u32) and
//! bytes (a null pointer is length `u32::MAX`).
//!
//! A list call and the descriptor slots it reads are one unit: the slots' words (one `SLOTS`
//! event, 20 bytes a slot) come right before the call, with no other thread's event between. A
//! list call that names render targets or depth (Targets, ClearRtv, ClearDsv) also carries their
//! 40-byte records (MEMORY events) as it read them, between the slots and the call. Slots read
//! outside a list call (made by index: at creations and when the heaps catch up before a
//! submission) go right before the next Execute, the latest words of each slot.
//! (Captures to a file, `VICTORY_RECORD`, and their replay tools are gone.)

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Event kinds.
pub const CALL: u8 = 1;
/// A present: the frame number (u64) that ends.
pub const FRAME: u8 = 2;
/// The window starts (payload: the frame number it starts at (u64), then
/// whether the device has the newer list and queue layouts (u8)).
pub const START: u8 = 3;
/// The window ends (payload: the last frame number).
pub const END: u8 = 4;
/// An object made: the entry (u16), the object called on (u64), the object
/// made (u64; 0 for none), the addresses handed out meanwhile (u32 count,
/// u64 each), then the arguments as for a call. Recorded from the start.
pub const CREATE: u8 = 5;
/// An object's last reference went: the object (u64).
pub const GONE: u8 = 6;
/// Title memory as the GPU layer is about to read it: the address (u64),
/// then the bytes. Replaying writes them in place first.
pub const MEMORY: u8 = 7;
/// Title memory as the GPU layer is about to read it that the replay
/// already holds as recorded (its bytes are those of the starting state,
/// `crate::snapshot`, or of an earlier `MEMORY` event): the address (u64)
/// and the length (u32). Written in place of such a `MEMORY` event by
/// `cargo xtask capture-slim`; a replay counts it as written.
pub const SAME: u8 = 8;

/// Live only (`vicrec::event::SLOTS`): a unit's slot reads, 20 bytes each, in one event.
pub const SLOTS: u8 = 10;

pub const MAGIC: &[u8; 8] = b"VICREC02";

/// The entry points a call can name. The numbers are the file format:
/// append, never renumber.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum Entry {
    // Lists.
    ListClose = 1,
    ListReset = 2,
    Draw = 3,
    DrawIndexed = 4,
    Dispatch = 5,
    CopyBufferRegion = 6,
    CopyTextureRegion = 7,
    CopyResource = 8,
    Resolve = 9,
    Topology = 10,
    Viewports = 11,
    Scissors = 12,
    BlendFactor = 13,
    StencilRef = 14,
    SetPipeline = 15,
    Barrier = 16,
    Heaps = 17,
    ComputeTable = 18,
    GraphicsTable = 19,
    ComputeConstant = 20,
    GraphicsConstant = 21,
    ComputeConstants = 22,
    GraphicsConstants = 23,
    ComputeView = 24,
    GraphicsView = 25,
    IndexBuffer = 26,
    VertexBuffers = 27,
    Targets = 28,
    ClearDsv = 29,
    ClearRtv = 30,
    ExecuteIndirect = 31,
    CopyMemory = 32,
    DepthBounds = 33,
    Write32 = 34,
    Write64 = 35,
    WaitValue = 36,
    WaitValue64 = 37,
    CopyTextureRegionX = 38,
    CopyResourceX = 39,
    DispatchMesh = 40,
    QueryMark = 41,
    ResolveQueries = 42,
    DispatchX = 43,
    DispatchMeshX = 44,
    Sync = 45,
    ListResetX = 46,
    BarrierGroups = 47,
    AllocateUpload = 48,
    /// `BarrierGroups` with the groups and their barriers as memory
    /// (`barrier_groups`); `BarrierGroups` recordings hold the pointer only.
    BarrierGroupsFull = 49,
    /// `ClearUnorderedAccessViewUint`/`...Float`: GPU handle (u64), CPU handle (u64), resource
    /// (u64), the three words of the CPU handle's slot then of the GPU handle's as the call read
    /// them (memory, 24 bytes), the four values (memory, 16 bytes: integers or float bits), the
    /// rect count (u32) and the rects (memory).
    ClearUavUint = 50,
    ClearUavFloat = 51,
    // Queues.
    Execute = 100,
    Signal = 101,
    Wait = 102,
    /// `PresentX`: planes (u32), the plane descriptions, plane 0's resources, then (when the
    /// descriptions were read at their 72-byte stride) the stride and each plane's resources,
    /// source rectangle and placement (queue/planes.rs).
    Present = 103,
    CopyPageMappings = 104,
    /// `CopyPageMappings` with each batch's ranges after the arguments
    /// (count, batches, pool, pool pages, flags, then each batch's ranges
    /// as memory); `CopyPageMappings` recordings lack the ranges.
    CopyPageMappingsRanges = 105,
    // Creations (CREATE events, recorded from the start).
    CreateQueue = 200,
    CreateQueueX = 201,
    CreateAllocator = 202,
    CreateList = 203,
    CreateListX = 204,
    CreateFence = 205,
    CreateQueryHeap = 206,
    CreateSignature = 207,
    CreateRoot = 208,
    CreateDescriptorHeap = 209,
    CreateHeap = 210,
    CreateCommitted = 211,
    CreateCommitted3 = 212,
    CreatePlaced = 213,
    CreateAtAddress = 214,
    RegisterPagePool = 215,
    CreatePipeline = 216,
    // Device calls inside the window (CALL events).
    CreateCbv = 300,
    CreateSrv = 301,
    CreateUav = 302,
    CreateRtv = 303,
    CreateDsv = 304,
    CreateSampler = 305,
    CreateSamplerX = 306,
    CreatePlacedSrv = 307,
    CreatePlacedUav = 308,
    CopyDescriptorsSimple = 309,
    CopyDescriptors = 310,
    FenceSignal = 311,
    UnregisterPagePool = 312,
    // The view table's changes, live only ([`view_table`]).
    /// A new or reused entry: number (u32), generation (u32), the view as memory
    /// (`descriptor::views_bytes` encoding of one view).
    ViewEntry = 313,
    /// A new shape of placed views: number (u32), the shape as memory (u8, 28 words).
    ViewShape = 314,
    /// An entry freed with its resource: number (u32), new generation (u32).
    ViewForget = 315,
    /// Live: whether a pipeline is a stage of the ray-tracing structure builder, as
    /// `pipeline::of_builder` decided at its creation, and what it does with title memory by address
    /// (`pipeline::memory_use`): pipeline (u64), flags (u32: 1 builder, 2 stores by address), root
    /// UAV slots (u64, a bit per root parameter).
    PipelineBuilder = 316,
}

impl Entry {
    /// The entry with the number `n`, for readers of the file.
    pub fn from_u16(n: u16) -> Option<Entry> {
        use Entry::*;
        const ALL: [Entry; 91] = [
            ListClose, ListReset, Draw, DrawIndexed, Dispatch, CopyBufferRegion, CopyTextureRegion,
            CopyResource, Resolve, Topology, Viewports, Scissors, BlendFactor, StencilRef,
            SetPipeline, Barrier, Heaps, ComputeTable, GraphicsTable, ComputeConstant,
            GraphicsConstant, ComputeConstants, GraphicsConstants, ComputeView, GraphicsView,
            IndexBuffer, VertexBuffers, Targets, ClearDsv, ClearRtv, ExecuteIndirect, CopyMemory,
            DepthBounds, Write32, Write64, WaitValue, WaitValue64, CopyTextureRegionX,
            CopyResourceX, DispatchMesh, QueryMark, ResolveQueries, DispatchX, DispatchMeshX, Sync,
            ListResetX, BarrierGroups, AllocateUpload, BarrierGroupsFull, ClearUavUint, ClearUavFloat, Execute, Signal, Wait, Present,
            CopyPageMappings, CopyPageMappingsRanges, CreateQueue, CreateQueueX, CreateAllocator,
            CreateList, CreateListX,
            CreateFence, CreateQueryHeap, CreateSignature, CreateRoot, CreateDescriptorHeap,
            CreateHeap, CreateCommitted, CreateCommitted3, CreatePlaced, CreateAtAddress,
            RegisterPagePool, CreatePipeline, CreateCbv, CreateSrv, CreateUav, CreateRtv, CreateDsv,
            CreateSampler, CreateSamplerX, CreatePlacedSrv, CreatePlacedUav, CopyDescriptorsSimple,
            CopyDescriptors, FenceSignal, UnregisterPagePool, ViewEntry, ViewShape, ViewForget,
            PipelineBuilder,
        ];
        ALL.into_iter().find(|e| *e as u16 == n)
    }
}

/// One argument as it goes into the file.
pub(crate) trait Arg {
    fn put(&self, out: &mut Vec<u8>);
}

macro_rules! plain_arg {
    ($($t:ty),*) => {$(
        impl Arg for $t {
            fn put(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_le_bytes());
            }
        }
    )*};
}
plain_arg!(u8, u16, u32, i32, u64, i64, usize, f32);

impl<T> Arg for *const T {
    fn put(&self, out: &mut Vec<u8>) {
        (*self as u64).put(out);
    }
}

impl<T> Arg for *mut T {
    fn put(&self, out: &mut Vec<u8>) {
        (*self as u64).put(out);
    }
}

/// Memory a pointer argument names: `len` bytes at `ptr` (null: none).
pub(crate) struct Bytes(pub *const u8, pub usize);

impl Bytes {
    /// `count` elements of `T` at `ptr`.
    pub(crate) fn of<T>(ptr: *const T, count: usize) -> Bytes {
        Bytes(ptr.cast(), count * size_of::<T>())
    }
}

impl Arg for Bytes {
    fn put(&self, out: &mut Vec<u8>) {
        if self.0.is_null() {
            u32::MAX.put(out);
            return;
        }
        let len = u32::try_from(self.1).unwrap_or(u32::MAX - 1);
        len.put(out);
        // SAFETY: the title passes `len` readable bytes with the pointer
        // (the method itself reads them right after).
        out.extend_from_slice(unsafe { std::slice::from_raw_parts(self.0, len as usize) });
    }
}



static SEQUENCE: AtomicU64 = AtomicU64::new(0);




/// Whether calls are taken (always: they go to vkback live).
pub(crate) fn taking() -> bool {
    true
}

/// Takes a unit of list calls (the outermost with those it made through other wrapped entries,
/// in order), the slots read meanwhile going with the first.
fn keep(calls: Vec<(Entry, u64, Vec<u8>)>, slots: Vec<u8>, targets: &[u8]) {
    // All of the unit's slot reads in one event (`vicrec::event::SLOTS`).
    let mut events: Vec<(u8, &[u8])> = if slots.is_empty() { vec![] } else { vec![(SLOTS, slots.as_slice())] };
    events.extend(targets.chunks_exact(48).map(|t| (MEMORY, t)));
    events.extend(calls.iter().map(|(_, _, p)| (CALL, p.as_slice())));
    write_all(&events);
}

fn write(kind: u8, payload: &[u8]) {
    write_all(&[(kind, payload)]);
}

/// Events written together: no other thread's event comes between them.
fn write_all(events: &[(u8, &[u8])]) {
    crate::vklive::write(events, &SEQUENCE);
}

/// A queue call (not a list's) recorded; `then` gets its sequence number under the event buffer's
/// lock, before the renderer can see it (`crate::maporder`).
pub(crate) fn record_queue_call_then(entry: Entry, this: *const (), args: &[&dyn Arg], then: &mut dyn FnMut(u64)) {
    debug_assert!(entry as u16 >= Entry::Execute as u16 && entry != Entry::Execute);
    let mut payload = Vec::with_capacity(64);
    (entry as u16).put(&mut payload);
    (this as u64).put(&mut payload);
    for a in args {
        a.put(&mut payload);
    }
    crate::vklive::write_then(&[(CALL, &payload)], &SEQUENCE, Some(then));
}

/// The list calls open on this thread: the slots they read go with them.
#[derive(Default)]
struct Open {
    depth: u32,
    calls: Vec<(Entry, u64, Vec<u8>)>,
    slots: Vec<u8>,
    /// Live: target records the calls read ([`target`]), 48-byte MEMORY payloads.
    targets: Vec<u8>,
}

thread_local! {
    static OPEN: std::cell::RefCell<Open> = std::cell::RefCell::new(Open::default());
    /// Live slot-read dedupe: the list this thread records and the words of the dedupable slots
    /// it has sent for it since (cleared when the thread records another list, a reset or a
    /// close). Within one list vkback replays the calls in this order, so a repeat changes
    /// nothing there.
    static SENT: std::cell::RefCell<(u64, std::collections::HashMap<u64, [u32; 3]>)> = std::cell::RefCell::new((0, std::collections::HashMap::new()));
}

/// `VICTORY_VKBACK_DEDUPE=check`: the left-out reads are sent marked (bit 63 of the address) for
/// vkback to verify that they would have changed nothing (no descriptor write, no depth-twin
/// copy). Owner: live-CPU work. Reason: the proof of the dedupe (learnings vkback-live-cpu.md,
/// p26: 11,958,258 left out, 0 changes). Remove when the depth twins or the descriptor path change
/// shape and the check has been run once more on the new code.
fn dedupe_mode() -> u8 {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| if std::env::var("VICTORY_VKBACK_DEDUPE").as_deref() == Ok("check") { 2 } else { 1 })
}

/// Appends one 20-byte slot read (`handle`, three descriptor words) to `out`.
fn append_slot(out: &mut Vec<u8>, handle: u64, words: [u32; 3]) {
    out.extend_from_slice(&handle.to_le_bytes());
    for w in words {
        out.extend_from_slice(&w.to_le_bytes());
    }
}

/// A slot read the standalone binding leaves out itself (a repeated table, `draw::State::bind`):
/// counted with the dedupe's, and in `VICTORY_VKBACK_DEDUPE=check` sent marked for vkback to
/// verify, as the dedupe's own.
pub(crate) fn slot_left_out(handle: u64, words: [u32; 3]) {
    DEDUPED_READS.fetch_add(1, Relaxed);
    if dedupe_mode() != 2 {
        return;
    }
    OPEN.with(|o| {
        let mut o = o.borrow_mut();
        if o.depth > 0 {
            append_slot(&mut o.slots, handle | DEDUPED, words);
        }
    });
}

/// Slot reads left out by the dedupe (counted, rule 5; logged with vklive's frame line).
pub(crate) static DEDUPED_READS: AtomicU64 = AtomicU64::new(0);


/// The check mark on a left-out slot read's address (`dedupe_mode` 2).
pub const DEDUPED: u64 = 1 << 63;

/// A list call running (made by [`call!`]): when the outermost on the
/// thread returns, it and the slots read meanwhile are written (or kept)
/// as one unit.
pub(crate) struct Unit(());

impl Drop for Unit {
    fn drop(&mut self) {
        let done = OPEN.with(|o| {
            let mut o = o.borrow_mut();
            o.depth -= 1;
            (o.depth == 0).then(|| (std::mem::take(&mut o.calls), std::mem::take(&mut o.slots), std::mem::take(&mut o.targets)))
        });
        if let Some((calls, slots, targets)) = done {
            keep(calls, slots, &targets);
        }
    }
}

/// Records a call of `entry` on `this` with `args` (built by [`call!`]).
/// A list call opens a [`Unit`], written when it drops; queue and device
/// calls are written at once.
pub(crate) fn record_call(entry: Entry, this: *const (), args: &[&dyn Arg]) -> Option<Unit> {
    let list = (entry as u16) < Entry::Execute as u16;
    let mut payload = Vec::with_capacity(64);
    (entry as u16).put(&mut payload);
    (this as u64).put(&mut payload);
    for a in args {
        a.put(&mut payload);
    }
    if !list {
        if entry == Entry::Execute {
            // The slots made by index since the last submission, right before it (one unit).
            let loose = take_loose();
            if loose.is_empty() {
                write(CALL, &payload);
            } else {
                write_all(&[(SLOTS, loose.as_slice()), (CALL, &payload)]);
            }
            return None;
        }
        write(CALL, &payload);
        return None;
    }
    if matches!(entry, Entry::ListReset | Entry::ListClose) {
        SENT.with(|m| {
            let mut m = m.borrow_mut();
            if m.0 == this as u64 {
                m.0 = 0;
                m.1.clear();
            }
        });
    }
    OPEN.with(|o| {
        let mut o = o.borrow_mut();
        o.depth += 1;
        o.calls.push((entry, this as u64, payload));
    });
    Some(Unit(()))
}

/// Live (`VICTORY_VKBACK`): a change of victory-gpu's view table, sent while the caller holds
/// the table's lock, so the event stream's order is the table's: the renderer applies them in
/// order and resolves a slot's words as `descriptor::view_at` does at that point.
pub(crate) fn view_table(entry: Entry, args: &[&dyn Arg]) {
    let _ = record_call(entry, std::ptr::null(), args);
}

/// Records a call when recording (or keeps it for the window's start, the
/// frame before): `record::call!(Entry::Draw, this, a, b)`.
/// The unit lives to the end of the calling function, so the slots the
/// call reads go with it.
macro_rules! call {
    ($entry:expr, $this:expr $(, $arg:expr)* $(,)?) => {
        let _record_unit = if $crate::record::taking() {
            $crate::record::record_call($entry, $this as *const (), &[$(&$arg as &dyn $crate::record::Arg),*])
        } else {
            None
        };
    };
}
pub(crate) use call;

/// At each present, after the frame count went up: marks the frame's end and hands the
/// buffered events to vkback.
pub(crate) fn at_present(frame: u64) {
    write(FRAME, &frame.to_le_bytes());
    crate::vklive::flush();
}



/// Recording a creation: made at the start of a creation method, written
/// when it returns (dropped), with the object it handed out through `out`.
/// Only the outermost creation on a thread is recorded: methods that forward
/// to another creation method (`create_committed3` to `create_committed`,
/// queue `create_x` to `create`) would otherwise write the inner record with
/// the noted addresses and then the outer one, for the same object, with
/// none; readers keep the last record, so the object lost its address
/// (textures-5: the hair's width table, a 64x320 R32_FLOAT texture
/// uploaded from a `CreateCommittedResource3` buffer every frame, stayed
/// zero in vkback).
pub(crate) struct Creation {
    payload: Vec<u8>,
    out: *const *const (),
}

thread_local! {
    /// Whether a recorded creation is open on this thread ([`Creation`]).
    static CREATING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Creation {
    pub(crate) fn new(entry: Entry, this: *const (), args: &[&dyn Arg], out: *const *const ()) -> Option<Creation> {
        if CREATING.with(|c| c.replace(true)) {
            return None;
        }
        // Addresses left from a creation that recorded nothing.
        let _ = take_noted();
        let mut payload = Vec::with_capacity(96);
        (entry as u16).put(&mut payload);
        (this as u64).put(&mut payload);
        for a in args {
            a.put(&mut payload);
        }
        Some(Creation { payload, out })
    }
}

impl Drop for Creation {
    fn drop(&mut self) {
        CREATING.with(|c| c.set(false));
        // SAFETY: the method's own out pointer, written before it returned.
        let made = if self.out.is_null() { 0 } else { (unsafe { self.out.read() }) as u64 };
        let addresses = take_noted();
        let mut full = Vec::with_capacity(self.payload.len() + 16 + 8 * addresses.len());
        full.extend_from_slice(&self.payload[..10]);
        made.put(&mut full);
        (addresses.len() as u32).put(&mut full);
        for a in &addresses {
            a.put(&mut full);
        }
        full.extend_from_slice(&self.payload[10..]);
        write(CREATE, &full);
    }
}

/// Records a creation: `let _c = record::creation!(Entry::X, this, out, args...)`.
macro_rules! creation {
    ($entry:expr, $this:expr, $out:expr $(, $arg:expr)* $(,)?) => {
        $crate::record::Creation::new($entry, $this as *const (), &[$(&$arg as &dyn $crate::record::Arg),*], $out as *const *const ())
    };
}
pub(crate) use creation;

/// An object's last reference went.
pub(crate) fn gone(object: *const ()) {
    write(GONE, &(object as u64).to_le_bytes());
}

/// Bytes of a D3D12 barrier by its group's type (global, texture, buffer);
/// the console's layouts are taken to be the PC's. A group is its type
/// (u32), its barrier count (u32) and a pointer to its barriers. Texture
/// barriers name their resource at byte 24, buffer barriers at byte 16.
pub(crate) const BARRIER_SIZES: [usize; 3] = [16, 64, 40];

/// Records `BarrierGroups(count, groups)` with the groups and each group's
/// barriers (`Entry::BarrierGroupsFull`; a group of an unknown type is
/// recorded without its barriers).
pub(crate) fn barrier_groups(list: *const (), count: u32, groups: *const u8) {
    const GROUP: usize = 16;
    let n = if groups.is_null() { 0 } else { count as usize };
    let groups_bytes = Bytes(groups, n * GROUP);
    let inner: Vec<Bytes> = (0..n)
        .map(|i| {
            // SAFETY: the title passes `count` groups.
            let (kind, barriers, at) = unsafe {
                let g = groups.add(i * GROUP);
                (g.cast::<u32>().read_unaligned(), g.add(4).cast::<u32>().read_unaligned(), g.add(8).cast::<*const u8>().read_unaligned())
            };
            match BARRIER_SIZES.get(kind as usize) {
                Some(&size) if barriers < 1 << 16 && !at.is_null() => Bytes(at, size * barriers as usize),
                _ => Bytes(std::ptr::null(), 0),
            }
        })
        .collect();
    let mut args: Vec<&dyn Arg> = vec![&count, &groups_bytes];
    args.extend(inner.iter().map(|b| b as &dyn Arg));
    record_call(Entry::BarrierGroupsFull, list, &args);
}

/// An upload block handed to a list while recording: the call, with the
/// address it returned.
pub(crate) fn upload_given(list: *const (), size: u64, alignment: u64, at: u64) {
    call!(Entry::AllocateUpload, list, size, alignment, at);
}



// Memory the title sees addresses of, at the same addresses in record and
// replay: an arena at a fixed base (below 1 TiB, which views of placed
// memory need, and far above where the title's reservations start), used
// only when recording or replaying. Recording notes each address handed
// out (`noted`); a replay hands out exactly those (`placing`).











thread_local! {
    /// Recording: addresses handed out during the creation call being made
    /// on this thread. Replaying: the addresses to hand out.
    static ADDRESSES: std::cell::RefCell<std::collections::VecDeque<u64>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

/// Recording: notes an address handed out for the current creation.
pub(crate) fn noted(at: u64) {
    ADDRESSES.with(|a| a.borrow_mut().push_back(at));
}

/// Recording: the addresses noted since the last call (taken).
pub(crate) fn take_noted() -> Vec<u64> {
    ADDRESSES.with(|a| a.borrow_mut().drain(..).collect())
}





/// Records the words of a descriptor slot read while a command is being
/// recorded (`draw::State::bind`, `descriptor` mirrors): with the list call open on this
/// thread (before the window too), else at once inside the window.
pub(crate) fn slot(handle: u64, words: [u32; 3]) {
    let held = OPEN.with(|o| {
        let mut o = o.borrow_mut();
        if o.depth == 0 {
            return false;
        }
        {
            let list = o.calls.first().map_or(0, |c| c.1);
            let repeat = SENT.with(|m| {
                let mut m = m.borrow_mut();
                if m.0 != list {
                    m.0 = list;
                    m.1.clear();
                }
                if m.1.get(&handle) == Some(&words) {
                    return true;
                }
                if crate::descriptor::slot_dedupable(words) {
                    m.1.insert(handle, words);
                } else {
                    m.1.remove(&handle);
                }
                false
            });
            if repeat {
                DEDUPED_READS.fetch_add(1, Relaxed);
                if dedupe_mode() == 2 {
                    append_slot(&mut o.slots, handle | DEDUPED, words);
                }
                return true;
            }
        }
        append_slot(&mut o.slots, handle, words);
        true
    });
    if held {
        return;
    }
    // Slots read outside a list call (made by index: creations, the heaps' resync before a
    // submission) go with the next Execute, the latest words of each.
    // (Numbered here, so "the latest" is the last read whichever way it got into the list.)
    let entry = (handle, LOOSE_READS.fetch_add(1, Relaxed), words);
    LOOSE.lock().unwrap_or_else(|e| e.into_inner()).push(entry);
}

/// Live: the render target or depth record at `handle` (40 bytes, `descriptor::RtvRecord`) as
/// the list call open on this thread reads it, sent with the call: the D3D12 path reads it at
/// the call, and the title writes other records into the slot by the time vkback runs the list.
pub(crate) fn target(handle: u64) {
    if handle == 0 {
        return;
    }
    let mut payload = [0u8; 48];
    payload[..8].copy_from_slice(&handle.to_le_bytes());
    // SAFETY: the handle is a render target or depth slot the title passes (128 bytes).
    let record = unsafe { (handle as *const [u8; 40]).read_unaligned() };
    payload[8..].copy_from_slice(&record);
    OPEN.with(|o| {
        let mut o = o.borrow_mut();
        if o.depth > 0 {
            o.targets.extend_from_slice(&payload);
        }
    });
}

/// Live: slots read outside a list call since the last Execute ([`slot`]): (handle, the read's
/// number, words). [`take_loose`] sorts them by handle and keeps the latest words of each.
///
/// A list, not a map by handle as it was: the heap sync's jobs (`descriptor::sync_heaps`, on the
/// submitting thread and the `victory-records` threads) put ~96,000 slots a frame in here, one
/// lock and one tree insert each from four threads at once. That was the "making" of the sync
/// line, 27.6 ms a frame of the title's submitting thread before its Executes went out
/// (cpu-perf-1, 2026-11-28; heapsync-loose.patch, landed by prison30 2026-11-29). Appending is a
/// copy; the order and the latest-wins rule are made once, where the slots are taken.
static LOOSE: Mutex<Vec<Loose>> = Mutex::new(Vec::new());
pub(crate) type Loose = (u64, u64, [u32; 3]);
/// Loose slot reads so far: each one's number says which of two reads of a slot came last.
static LOOSE_READS: AtomicU64 = AtomicU64::new(0);

/// Reserves `count` consecutive sequence numbers for loose slot reads.
pub(crate) fn reserve_loose_seq(count: u64) -> u64 {
    LOOSE_READS.fetch_add(count, Relaxed)
}

/// Appends batches of loose slots under a single `LOOSE` lock.
pub(crate) fn extend_loose(batches: &[Vec<Loose>]) {
    let total: usize = batches.iter().map(Vec::len).sum();
    if total == 0 {
        return;
    }
    let mut loose = LOOSE.lock().unwrap_or_else(|e| e.into_inner());
    loose.reserve(total);
    for b in batches {
        loose.extend_from_slice(b);
    }
}

/// The loose slots packed in handle order as a `SLOTS` payload, keeping the latest words of each.
fn pack_loose(mut slots: Vec<Loose>) -> Vec<u8> {
    if slots.is_empty() {
        return Vec::new();
    }
    if slots.windows(2).all(|w| w[0].0 < w[1].0) {
        let mut out = Vec::with_capacity(slots.len() * 20);
        for (handle, _, words) in slots {
            append_slot(&mut out, handle, words);
        }
        return out;
    }
    slots.sort_unstable_by_key(|s| (s.0, s.1));
    let mut out = Vec::with_capacity(slots.len() * 20);
    let mut cur = (slots[0].0, slots[0].2);
    for (handle, _, words) in slots.into_iter().skip(1) {
        if handle == cur.0 {
            cur.1 = words;
        } else {
            append_slot(&mut out, cur.0, cur.1);
            cur = (handle, words);
        }
    }
    append_slot(&mut out, cur.0, cur.1);
    out
}

/// Live: the slots of [`LOOSE`] as a packed `SLOTS` payload (taken).
fn take_loose() -> Vec<u8> {
    let taken = std::mem::take(&mut *LOOSE.lock().unwrap_or_else(|e| e.into_inner()));
    pack_loose(taken)
}








#[cfg(test)]
mod loose_tests {
    use super::pack_loose;

    fn decode(bytes: &[u8]) -> Vec<(u64, [u32; 3])> {
        bytes
            .chunks_exact(20)
            .map(|c| {
                let h = u64::from_le_bytes(c[..8].try_into().unwrap());
                let w = |i: usize| u32::from_le_bytes(c[8 + 4 * i..12 + 4 * i].try_into().unwrap());
                (h, [w(0), w(1), w(2)])
            })
            .collect()
    }

    /// The loose slots go out by handle, each with the words of its last read, whatever order the
    /// jobs' buffers landed in.
    #[test]
    fn the_latest_read_of_a_slot_wins_whatever_the_landing_order() {
        let a = [1, 0, 0];
        let b = [2, 0, 0];
        let c = [3, 0, 0];
        // Read 7 of slot 0x20 came after read 3, but its buffer landed first.
        let landed = vec![(0x20, 7, b), (0x40, 5, c), (0x20, 3, a), (0x10, 9, a)];
        let packed = pack_loose(landed);
        assert_eq!(decode(&packed), vec![(0x10, a), (0x20, b), (0x40, c)]);
        // Strictly-increasing handle fast path matches sorted output byte-for-byte.
        let fast = pack_loose(vec![(0x10, 1, a), (0x20, 2, b), (0x40, 3, c)]);
        assert_eq!(fast, packed);
        assert!(pack_loose(vec![]).is_empty());
    }
}
