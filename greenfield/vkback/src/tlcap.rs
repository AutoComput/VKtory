//! Target-less draws over 3 frames after an F9 mark (`VKB_TLCAP`, flickercap 2026-12-01).
//!
//! Owner flickercap (greenfield/flickercap); reason: TASKS "Shadows flicker on a character in the boat start
//! cutscene": the shadow comes from draws with no colour or depth target (#19 made them draw), which act only
//! through their pixel shaders' UAV writes, and RenderDoc cannot capture consecutive world frames here. Remove
//! when that item is closed and no other target-less question is open.
//!
//! `VKB_TLCAP=1`: every F9 mark (hotkey.rs, live.rs `mark`) also records the next 3 frames into
//! `<run>/tlcap-markN.txt` (`<run>` = the folder of `VKB_LIVE_SHOT`, which it needs):
//! - per target-less draw: frame, list, pipeline, viewport/scissor/render area, the slots it read (UAV and SRV
//!   images, UAV buffers, slots that were null for a cause that passes); per pipeline once: its shaders and the
//!   rasterizer state (sample count, ForcedSampleCount, conservative, cull, fill); tlcap.py `--spirv` scans the
//!   shaders' SPIR-V from the shader store (the renderer drops its copy once a pipeline is made, `pipe_made`);
//! - a target-less draw whose slots show no UAV image (its table's slots came earlier, or at the Execute's index
//!   slots) gets the UAV images its descriptor tables show (`tl_table_uavs`), said in its line;
//! - every op that reads a target-less draw's image: its UAV images (slots and tables) are copied after it
//!   (`consumer` copies, once per frame and image), so the readers' outputs can be compared across the frames;
//! - complete per-op slot sets need `VICTORY_VKBACK_DEDUPE=check`: the PE side leaves out slot reads a list
//!   already sent (victory-gpu record.rs); in check mode they come marked and are counted here too;
//! - per UAV image such a draw bound: its first later read by any op (slots read by that op show the image)
//!   and what lay in between: title barriers (any, and those naming the image or all UAVs), list starts (a full
//!   barrier in direct mode, `begin_list`), whether the reader is in the same run of target-less draws;
//! - the title barriers naming a written image; per frame, writes no later op of the frame read;
//! - every slot read (any op) while null for a cause that passes: `show_new_later` (arena.rs `hold_new`) and
//!   `slotwrite::Exit::Retry` with its cause (the note kind the write path gave just before);
//! - `VKB_TLCAP=1` only (not `log`): a copy of every UAV image of a run of target-less draws before the run
//!   (at its first draw that binds it) and after it, per frame: `tlcap-markN-f<F>-<seq>-<before|after>-<id>.bin`
//!   (mip 0, every layer, tightly packed), named in a `copy` line. Reader: greenfield/tools/tlcap.py.
//!
//! - look-back (any `VKB_TLCAP`): present/lookback.rs keeps the last 60 shown frames; with `1` also a stage ring
//!   here keeps the last 60 presents' target-less images (`tl_stage_op`); F9 dumps both (`tlring-markN.*`,
//!   `tlstage-markN.*`), the frames before the press. Reader: tlcap.py `--ring`.
//!
//! The copies perturb what they look at: each adds a barrier (writes before -> copy) and ends the open render
//! pass, which can hide a missing-barrier race; `VKB_TLCAP=log` records without copies.
//!
//! Threads (rule 31): the hooks run on the renderer (slot reads, ops, barriers, present) and only push to a
//! thread-local state and a bounded queue; the copies ride in the list's own command buffer and are polled at
//! later presents without waiting (timeline value); the `vkback-tlcap` thread writes every file and frees the
//! readback buffer. A full queue drops and counts. One readback buffer of `BUDGET` is made at the mark (its
//! allocation time is logged); copies past it are dropped and counted.
use ash::vk;
use std::cell::RefCell;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, OnceLock};

use crate::{HashMap, HashSet, VulkanBackend};

/// Frames recorded per mark.
const FRAMES: u32 = 3;
/// Readback memory per mark (host-cached).
const BUDGET: u64 = 384 << 20;
/// Messages the writer thread may hold before new ones are dropped.
const QUEUE: usize = 1 << 16;

static ARMED: AtomicBool = AtomicBool::new(false);
static DROPPED: AtomicU64 = AtomicU64::new(0);
/// The title present number of the frame being recorded (`tlcap_present`), for the look-back rings.
static PRESENT: AtomicU64 = AtomicU64::new(0);

/// Look-back stage ring (`VKB_TLCAP=1`): per title present the UAV images of its target-less runs, the last
/// `STAGE_FRAMES` presents; an F9 mark dumps it (`tl_stage_dump`). Images past `STAGE_BYTES` a frame are left
/// out (counted in the dump's header).
const STAGE_FRAMES: usize = 60;
const STAGE_BYTES: u64 = 192 << 10;
/// The stage ring is being dumped: nothing is copied into it.
static STAGE_FROZEN: AtomicBool = AtomicBool::new(false);

/// One copy in the stage ring: image id, format, width, height, layers, bytes per texel, offset, length.
type StageEntry = (u64, vk::Format, u32, u32, u32, u32, u64, u64);

struct StageRing {
    big: Arc<Big>,
    entries: Vec<(u64, Vec<StageEntry>)>,
    slot: usize,
    off: u64,
    run: Vec<u64>,
    left_out: u64,
}

/// The title present number the renderer is on (present/lookback.rs).
pub(crate) fn present_no() -> u64 {
    PRESENT.load(Relaxed)
}

/// The switch: `1` = log and copies, `log` = log only.
pub(crate) fn on() -> bool {
    crate::envc!("VKB_TLCAP").is_ok()
}
fn copies_on() -> bool {
    crate::envc!("VKB_TLCAP").is_ok_and(|v| v != "log")
}

/// What a slot was last written with (kept while the switch is on, armed or not).
#[derive(Clone, Copy)]
struct SlotInfo {
    uav: bool,
    image_view: bool,
    resource: u64,
}

/// The first write a target-less draw made to an image, until an op reads it.
struct Open {
    frame: u32,
    draw: u32,
    list: u64,
    run: u32,
    barriers: u64,
    lists: u64,
    named: bool,
}

/// A copy recorded, not yet done.
struct Pending {
    serial: u64,
    off: u64,
    len: u64,
    file: String,
}

struct Armed {
    mark: u32,
    frame: u32,
    present0: u64,
    draws: u32,
    run: u32,
    in_run: bool,
    run_images: Vec<u64>,
    run_copied: HashSet<u64>,
    open: HashMap<u64, Open>,
    barriers: u64,
    lists: u64,
    last_list: u64,
    nulls_seen: HashSet<(u32, u64)>,
    pipes: HashSet<u64>,
    copy_seq: u32,
    dropped_copies: u32,
    reads: u32,
    /// UAV images of an op that read a target-less draw's image, copied at the next op; (frame, image) done.
    consumer: Vec<u64>,
    consumer_copied: HashSet<(u32, u64)>,
}

#[derive(Default)]
struct State {
    slots: crate::fx::FxMap<u64, SlotInfo>,
    nulled: crate::fx::FxMap<u64, (String, u64, u64)>,
    cur_write: (u64, u64),
    last_kind: String,
    reads: Vec<u64>,
    call: String,
    armed: Option<Armed>,
    buf: Option<Arc<Big>>,
    used: u64,
    pending: Vec<Pending>,
    dir: Option<std::path::PathBuf>,
    reverse: HashMap<u64, u64>,
    stage: Option<StageRing>,
}

thread_local! {
    static ST: RefCell<State> = RefCell::new(State::default());
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

/// The readback buffer of a mark, freed when the writer thread let go of its last copy.
struct Big {
    buf: crate::dev::Buf,
    dev: ash::Device,
}
// SAFETY: the mapped pointer is read by the writer thread only for ranges whose copies the GPU finished
// (polled on the timeline before the range is sent); nothing records into a range after that.
unsafe impl Send for Big {}
unsafe impl Sync for Big {}
impl Drop for Big {
    fn drop(&mut self) {
        // SAFETY: the last Arc goes once every copy into the buffer is done and written.
        unsafe {
            self.dev.destroy_buffer(self.buf.buf, None);
            self.dev.free_memory(self.buf.mem, None);
        }
    }
}

enum Msg {
    Open(std::path::PathBuf),
    Line(String),
    Tex(std::path::PathBuf, Arc<Big>, u64, u64),
}

fn writer() -> Option<&'static SyncSender<Msg>> {
    static TX: OnceLock<Option<SyncSender<Msg>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Msg>(QUEUE);
        let t = std::thread::Builder::new().name("vkback-tlcap".into()).spawn(move || {
            use std::io::Write;
            let mut out: Option<std::io::BufWriter<std::fs::File>> = None;
            for m in rx {
                match m {
                    Msg::Open(p) => {
                        if let Some(o) = out.as_mut() {
                            let _ = o.flush();
                        }
                        out = std::fs::File::create(&p).ok().map(std::io::BufWriter::new);
                    }
                    Msg::Line(l) => {
                        if let Some(o) = out.as_mut() {
                            let _ = writeln!(o, "{l}");
                            let _ = o.flush();
                        }
                    }
                    Msg::Tex(p, big, off, len) => {
                        // SAFETY: `off..off+len` lies in the mapped buffer and its copy is done (`Big`).
                        let bytes = unsafe { std::slice::from_raw_parts(big.buf.ptr.add(off as usize), len as usize) };
                        if let Err(e) = std::fs::write(&p, bytes)
                            && let Some(o) = out.as_mut()
                        {
                            let _ = writeln!(o, "ERROR {}: {e}", p.display());
                        }
                    }
                }
            }
        });
        t.is_ok().then_some(tx)
    })
    .as_ref()
}

fn send(m: Msg) {
    match writer().map(|tx| tx.try_send(m)) {
        Some(Ok(())) => {}
        Some(Err(TrySendError::Full(_) | TrySendError::Disconnected(_))) | None => {
            DROPPED.fetch_add(1, Relaxed);
        }
    }
}

fn line(s: String) {
    send(Msg::Line(s));
}

// ---- hooks that run whenever the switch is on (null-slot bookkeeping) ----

/// A slot write starts (slotwrite.rs `write_slot_uncounted`): what it names.
pub(crate) fn write_start(addr: u64, resolved: &frame::views::ResolvedRef<'_>) {
    use frame::views::ViewRef as V;
    let frame::views::ResolvedRef::View(v) = resolved else {
        with(|s| {
            s.slots.remove(&addr);
            s.cur_write = (addr, 0);
        });
        return;
    };
    let (uav, image_view, resource) = match *v {
        V::Shader { resource, desc } => (false, desc.is_none_or(|d| d[1] != 1), resource),
        V::Unordered { resource, desc, .. } => (true, desc.is_none_or(|d| d[1] != 1), resource),
        V::Placed { unordered, address, resource, .. } => (unordered, resource[0] != 1, address),
        _ => (false, false, 0),
    };
    with(|s| {
        s.slots.insert(addr, SlotInfo { uav, image_view, resource });
        s.cur_write = (addr, resource);
    });
}

/// The slot at `addr` is null for a cause that passes (`hold_new`, `Exit::Retry`); `cause` None = the
/// last note kind the write path gave.
pub(crate) fn nulled(addr: u64, cause: Option<&str>, frame: u64) {
    with(|s| {
        let res = if s.cur_write.0 == addr { s.cur_write.1 } else { 0 };
        let c = cause.map_or_else(|| s.last_kind.clone(), str::to_owned);
        s.nulled.insert(addr, (c, res, frame));
    });
}

/// The slot at `addr` was written (it shows what its words name now).
pub(crate) fn cleared(addr: u64) {
    with(|s| {
        s.nulled.remove(&addr);
    });
}

/// A note or rule-32 error kind (notes.rs): the cause a following `Exit::Retry` is logged with.
pub(crate) fn last_kind(cat: &str) {
    with(|s| {
        if s.last_kind != cat {
            s.last_kind.clear();
            s.last_kind.push_str(cat);
        }
    });
}

/// A draw's arguments (lib.rs `draw_call_inner`, before its `pre_op`), for its line while armed.
pub(crate) fn call(c: &dyn std::fmt::Debug) {
    if ARMED.load(Relaxed) {
        with(|s| s.call = format!("{c:?}"));
    }
}

/// A slot read (slotwrite.rs `slot_read_at`); kept only while armed, for the next op.
#[inline]
pub(crate) fn slot_read(addr: u64) {
    if ARMED.load(Relaxed) {
        with(|s| s.reads.push(addr));
    }
}

impl VulkanBackend {
    /// F9 mark `n` (live.rs `mark`): the next `FRAMES` frames are recorded.
    pub(crate) fn tlcap_arm(&mut self, n: u32, present: u64) {
        if !on() {
            return;
        }
        let Some(dir) = crate::envc!("VKB_LIVE_SHOT").ok().and_then(|p| std::path::Path::new(p).parent().map(|d| d.to_path_buf())) else {
            crate::hotkey::log("vkback tlcap: ERROR VKB_TLCAP needs VKB_LIVE_SHOT (the run folder); nothing recorded");
            return;
        };
        if with(|s| s.armed.is_some()) {
            crate::hotkey::log(&format!("vkback tlcap: mark {n} not recorded, the previous mark's frames are still being recorded"));
            return;
        }
        self.tl_stage_dump(n, &dir);
        send(Msg::Open(dir.join(format!("tlcap-mark{n}.txt"))));
        let mut alloc = String::new();
        if copies_on() && with(|s| s.buf.is_none()) {
            let t0 = std::time::Instant::now();
            match self.d.buffer_readback(BUDGET, vk::BufferUsageFlags::TRANSFER_DST) {
                Ok(b) => with(|s| {
                    s.buf = Some(Arc::new(Big { buf: b, dev: self.d.dev.clone() }));
                    s.used = 0;
                }),
                Err(e) => alloc = format!("; readback buffer not made ({e}): no copies"),
            }
            let _ = write!(alloc, "; readback buffer {} MiB made in {:.1} ms", BUDGET >> 20, t0.elapsed().as_secs_f64() * 1e3);
        }
        line(format!("mark {n}: armed at title present {present}; copies {}{alloc}", if copies_on() { "on" } else { "off (VKB_TLCAP=log)" }));
        with(|s| {
            s.dir = Some(dir);
            s.reads.clear();
            s.armed = Some(Armed {
                mark: n, frame: 0, present0: present, draws: 0, run: 0, in_run: false, run_images: vec![], run_copied: HashSet::default(),
                open: HashMap::default(), barriers: 0, lists: 0, last_list: 0, nulls_seen: HashSet::default(), pipes: HashSet::default(),
                copy_seq: 0, dropped_copies: 0, reads: 0, consumer: vec![], consumer_copied: HashSet::default(),
            });
        });
        ARMED.store(true, Relaxed);
        line("frame 0 begins".into());
    }

    /// At every present (live/present.rs), before the mark: the frame count, and finished copies to the writer.
    pub(crate) fn tlcap_present(&mut self, present: u64) {
        if !on() {
            return;
        }
        PRESENT.store(present, Relaxed);
        if copies_on() && !STAGE_FROZEN.load(Relaxed) {
            if with(|s| s.stage.is_none()) {
                match self.d.buffer_readback(STAGE_BYTES * STAGE_FRAMES as u64, vk::BufferUsageFlags::TRANSFER_DST) {
                    Ok(b) => {
                        crate::hotkey::log(&format!("vkback tlcap: stage ring of the last {STAGE_FRAMES} presents' target-less images ({} MiB host-cached, F9 dumps it)", (STAGE_BYTES * STAGE_FRAMES as u64) >> 20));
                        let big = Arc::new(Big { buf: b, dev: self.d.dev.clone() });
                        with(|s| s.stage = Some(StageRing { big, entries: vec![(0, vec![]); STAGE_FRAMES], slot: 0, off: 0, run: vec![], left_out: 0 }));
                    }
                    Err(e) => crate::hotkey::log(&format!("vkback tlcap: ERROR stage ring not made ({e})")),
                }
            }
            with(|s| {
                if let Some(r) = s.stage.as_mut() {
                    r.slot = (present % STAGE_FRAMES as u64) as usize;
                    r.entries[r.slot] = (present, vec![]);
                    r.off = 0;
                }
            });
        }
        let done = unsafe { self.d.dev.get_semaphore_counter_value(self.timeline) }.unwrap_or(0);
        with(|s| {
            let big = s.buf.clone();
            let dir = s.dir.clone();
            s.pending.retain(|p| {
                if p.serial > done {
                    return true;
                }
                if let (Some(b), Some(d)) = (big.as_ref(), dir.as_ref()) {
                    send(Msg::Tex(d.join(&p.file), b.clone(), p.off, p.len));
                }
                false
            });
            if s.pending.is_empty() && s.armed.is_none() {
                s.buf = None;
            }
            let Some(a) = s.armed.as_mut() else { return };
            frame_end(a);
            a.frame += 1;
            if a.frame < FRAMES {
                line(format!("frame {} begins (title present {present})", a.frame));
                return;
            }
            line(format!(
                "mark {}: done after {FRAMES} frames (title presents {}..{present}); target-less draws {}, reads of their images {}, copies dropped past the budget {}, messages dropped so far {}",
                a.mark, a.present0, a.draws, a.reads, a.dropped_copies, DROPPED.load(Relaxed)
            ));
            s.armed = None;
            ARMED.store(false, Relaxed);
        });
    }

    /// A title barrier (lib.rs `barrier`).
    pub(crate) fn tlcap_barrier(&mut self, b: &[frame::d3d::ResBarrier]) {
        if !ARMED.load(Relaxed) {
            return;
        }
        use frame::d3d::ResBarrier as B;
        let list = self.tl_list();
        with(|s| {
            let Some(a) = s.armed.as_mut() else { return };
            a.barriers += 1;
            let mut named = vec![];
            for x in b {
                let (r, what) = match *x {
                    B::Uav { resource } => (resource, "uav".to_string()),
                    B::Transition { resource, before, after, flags, .. } => (resource, format!("transition {before:#x}->{after:#x} flags {flags}")),
                    B::Aliasing { after, .. } => (after, "aliasing".into()),
                    B::Other(_) => continue,
                };
                if r == 0 && what == "uav" {
                    a.open.values_mut().for_each(|o| o.named = true);
                    named.push("uav(all)".to_string());
                } else if let Some(o) = a.open.get_mut(&r) {
                    o.named = true;
                    named.push(format!("{what} on {r:#x}"));
                }
            }
            if !named.is_empty() {
                line(format!("barrier f{} list {list:#x}: {}", a.frame, named.join(", ")));
            }
        });
    }

    /// Enhanced barriers and title syncs (lib.rs `barrier_groups`, `sync`): counted as barriers; texture and
    /// buffer barriers naming an open write are named.
    pub(crate) fn tlcap_groups(&mut self, g: &[frame::d3d::BarrierGroup]) {
        if !ARMED.load(Relaxed) {
            return;
        }
        use frame::d3d::GroupBarrier as G;
        let list = self.tl_list();
        with(|s| {
            let Some(a) = s.armed.as_mut() else { return };
            a.barriers += 1;
            let mut named = vec![];
            for b in g.iter().flat_map(|g| &g.barriers) {
                match *b {
                    G::Global { .. } => {
                        a.open.values_mut().for_each(|o| o.named = true);
                        named.push("global".to_string());
                    }
                    G::Texture { resource, layout, .. } => {
                        if let Some(o) = a.open.get_mut(&resource) {
                            o.named = true;
                            named.push(format!("texture {resource:#x} layout {}->{}", layout[0], layout[1]));
                        }
                    }
                    G::Buffer { resource, .. } => {
                        if let Some(o) = a.open.get_mut(&resource) {
                            o.named = true;
                            named.push(format!("buffer {resource:#x}"));
                        }
                    }
                }
            }
            if !named.is_empty() {
                line(format!("barrier group f{} list {list:#x}: {}", a.frame, named.join(", ")));
            }
        });
    }

    fn tl_list(&self) -> u64 {
        self.status.last().map_or(0, |s| s.list)
    }

    /// A list ends (lib.rs `end_list`): a run of target-less draws open in it ends (its after-copies).
    pub(crate) fn tlcap_list_end(&mut self) {
        if copies_on()
            && let Some(cb) = self.cb
        {
            self.tl_stage_op(cb, "list end");
        }
        if !ARMED.load(Relaxed) {
            return;
        }
        if let Some(cb) = self.cb {
            self.tl_run_end(cb);
        }
    }

    /// Before every op (sync.rs `pre_op_precise`): the slots it read, matched against the open writes;
    /// a target-less draw is recorded (and its run's before-copies made).
    pub(crate) fn tlcap_op(&mut self, cb: vk::CommandBuffer, class: &'static str) {
        if copies_on() {
            self.tl_stage_op(cb, class);
        }
        if !ARMED.load(Relaxed) {
            return;
        }
        let list = self.tl_list();
        let pipe = self.rec.cur_pipeline;
        let targetless = class == "op: draw" && self.rec.targets.is_empty() && self.rec.depth_target.is_none();
        let reads = with(|s| std::mem::take(&mut s.reads));
        // The previous op read a target-less draw's image: its own UAV images, after it ran.
        let due = with(|s| s.armed.as_mut().map(|a| std::mem::take(&mut a.consumer)).unwrap_or_default());
        if !due.is_empty() && copies_on() {
            self.end_pass(cb);
            for id in due {
                self.tl_copy(cb, id, "consumer");
            }
        }
        // Slot -> (index, info, image id) for image slots; null slots with their cause.
        let mut uav_imgs: Vec<u64> = vec![];
        let mut srv_imgs: Vec<u64> = vec![];
        let mut uav_bufs: Vec<u64> = vec![];
        let mut nulls: Vec<String> = vec![];
        let frame = with(|s| s.armed.as_ref().map_or(0, |a| a.frame));
        for &addr in &reads {
            let index = self.slot_index(addr);
            let (info, null) = with(|s| (s.slots.get(&addr).copied(), s.nulled.get(&addr).cloned()));
            if let Some((cause, res, since)) = null {
                let first = with(|s| s.armed.as_mut().is_some_and(|a| a.nulls_seen.insert((frame, addr))));
                if first {
                    nulls.push(format!("slot {} res {res:#x} null since frame_no {since}: {cause}", index.map_or(-1, i64::from)));
                }
                continue;
            }
            let Some(info) = info else { continue };
            if !info.image_view {
                if info.uav {
                    uav_bufs.push(info.resource);
                }
                continue;
            }
            let id = if self.images.contains_key(&info.resource) {
                Some(info.resource)
            } else {
                index.and_then(|i| self.shown.0.get(i as usize).copied()).filter(|&h| h != 0).and_then(|h| self.tl_image_of(h))
            };
            let Some(id) = id else { continue };
            let v = if info.uav { &mut uav_imgs } else { &mut srv_imgs };
            if !v.contains(&id) {
                v.push(id);
            }
        }
        if !nulls.is_empty() {
            line(format!("null f{frame} list {list:#x} {class} pipe {pipe:#x}: {}", nulls.join("; ")));
        }
        // List starts are full barriers (direct mode, `begin_list`).
        with(|s| {
            if let Some(a) = s.armed.as_mut()
                && a.last_list != list
            {
                a.last_list = list;
                a.lists += 1;
            }
        });
        // Reads of open writes (UAV or SRV slot alike), the reader's own writes excepted.
        let in_run_reader = targetless && with(|s| s.armed.as_ref().is_some_and(|a| a.in_run));
        let mut consumed = false;
        for &id in uav_imgs.iter().chain(srv_imgs.iter()) {
            let hit = with(|s| {
                let a = s.armed.as_mut()?;
                let o = a.open.get(&id)?;
                if targetless && uav_imgs.contains(&id) && o.run == a.run && in_run_reader {
                    return None;
                }
                let o = a.open.remove(&id)?;
                a.reads += 1;
                Some(format!(
                    "read f{} list {list:#x} {class} pipe {pipe:#x} reads {id:#x} as {} ({}): written by draw f{}.{} list {:#x}; since then title barriers {} (naming it or all UAVs: {}), list starts {}, same target-less run {}",
                    a.frame,
                    if uav_imgs.contains(&id) { "UAV" } else { "SRV" },
                    if targetless { "target-less draw" } else { "other op" },
                    o.frame, o.draw, o.list, a.barriers - o.barriers, o.named, a.lists - o.lists, in_run_reader && o.run == a.run
                ))
            });
            if let Some(l) = hit {
                line(l);
                consumed = true;
            }
        }
        // A reader (dispatch or draw with targets) of a target-less draw's image: its UAV images are copied once it
        // ran (at the next op), once per frame each.
        if consumed && !targetless {
            let mut out = uav_imgs.clone();
            let stage = if class == "op: dispatch" { frame::backend::Stage::Compute } else { frame::backend::Stage::Graphics };
            for id in self.tl_table_uavs(stage) {
                if !out.contains(&id) {
                    out.push(id);
                }
            }
            let names: Vec<String> = out.iter().map(|i| format!("{i:#x}")).collect();
            line(format!("consumer f{frame} list {list:#x} {class} pipe {pipe:#x}: its UAV images [{}] copied after it", names.join(" ")));
            with(|s| {
                if let Some(a) = s.armed.as_mut() {
                    let f = a.frame;
                    let new: Vec<u64> = out.into_iter().filter(|&i| a.consumer_copied.insert((f, i))).collect();
                    a.consumer.extend(new);
                }
            });
        }
        if !targetless {
            self.tl_run_end(cb);
            return;
        }
        // A target-less draw.
        self.tl_pipe_once(pipe);
        let lim = &self.d.limits;
        let ext = vk::Extent2D { width: lim.max_framebuffer_width, height: lim.max_framebuffer_height };
        let (vp, sc) = crate::viewport::rects(&self.rec.viewports, &self.rec.scissors, ext);
        // No UAV image among the slots this op brought (its table's slots came with an earlier call or the
        // Execute's index slots): the UAV images its descriptor tables show (`tl_table_uavs`), named as such.
        let from_tables = uav_imgs.is_empty();
        if from_tables {
            uav_imgs = self.tl_table_uavs(frame::backend::Stage::Graphics);
        }
        let desc = |b: &Self, id: u64| b.images.get(&id).map_or(format!("{id:#x} (gone)"), |i| format!("{id:#x} {:?} {}x{}x{}", i.fmt, i.desc.width, i.desc.height, i.layers));
        let uavs: Vec<String> = uav_imgs.iter().map(|&i| desc(self, i)).collect();
        let srvs: Vec<String> = srv_imgs.iter().map(|&i| desc(self, i)).collect();
        let vps: Vec<String> = vp.iter().map(|v| format!("{}+{},{}+{} z{}..{}", v.x, v.width, v.y, v.height, v.min_depth, v.max_depth)).collect();
        let scs: Vec<String> = sc.iter().map(|r| format!("{},{} {}x{}", r.offset.x, r.offset.y, r.extent.width, r.extent.height)).collect();
        let topo = self.rec.topology;
        let (n, run, start) = with(|s| {
            let a = s.armed.as_mut().unwrap();
            let start = !a.in_run;
            if start {
                a.run += 1;
                a.in_run = true;
                a.run_images.clear();
                a.run_copied.clear();
            }
            a.draws += 1;
            for &id in &uav_imgs {
                if !a.run_images.contains(&id) {
                    a.run_images.push(id);
                }
                let (frame, run, barriers, lists, draw) = (a.frame, a.run, a.barriers, a.lists, a.draws);
                a.open.entry(id).or_insert(Open { frame, draw, list, run, barriers, lists, named: false });
            }
            (a.draws, a.run, start)
        });
        line(format!(
            "draw f{frame}.{n} run {run}{} list {list:#x} pipe {pipe:#x} {} topology {topo} viewports [{}] scissors [{}] area {}x{} slots read {}: uav images{} [{}] srv images [{}] uav buffers [{}]",
            if start { " (starts)" } else { "" },
            with(|s| std::mem::take(&mut s.call)),
            vps.join("; "), scs.join("; "), ext.width, ext.height, reads.len(), if from_tables { " (none among its slots: from its descriptor tables)" } else { "" }, uavs.join("; "), srvs.join("; "),
            uav_bufs.iter().map(|r| format!("{r:#x}")).collect::<Vec<_>>().join(" ")
        ));
        // Before-copies of images this run had not copied yet.
        let new: Vec<u64> = with(|s| {
            let a = s.armed.as_mut().unwrap();
            uav_imgs.iter().copied().filter(|&i| a.run_copied.insert(i)).collect()
        });
        if !new.is_empty() && copies_on() {
            self.end_pass(cb);
            for id in new {
                self.tl_copy(cb, id, "before");
            }
        }
    }

    /// Stage ring: a target-less draw adds its tables' UAV images to the open run; the next other op copies them.
    fn tl_stage_op(&mut self, cb: vk::CommandBuffer, class: &str) {
        if STAGE_FROZEN.load(Relaxed) || with(|s| s.stage.is_none()) {
            return;
        }
        if class == "op: draw" && self.rec.targets.is_empty() && self.rec.depth_target.is_none() {
            let ids = self.tl_table_uavs(frame::backend::Stage::Graphics);
            with(|s| {
                let r = s.stage.as_mut().unwrap();
                for id in ids {
                    if !r.run.contains(&id) {
                        r.run.push(id);
                    }
                }
            });
            return;
        }
        let run = with(|s| std::mem::take(&mut s.stage.as_mut().unwrap().run));
        if run.is_empty() {
            return;
        }
        self.end_pass(cb);
        for id in run {
            let Some(img) = self.images.get(&id) else { continue };
            let (w, h, layers, bpp, fmt, image) = (img.desc.width as u32, img.desc.height.max(1), img.layers.max(1), img.bpp, img.fmt, img.image);
            let len = u64::from(w) * u64::from(h) * u64::from(layers) * u64::from(bpp);
            let got = with(|s| {
                let r = s.stage.as_mut().unwrap();
                let off = r.off.next_multiple_of(256);
                if bpp == 0 || len == 0 || off + len > STAGE_BYTES {
                    r.left_out += 1;
                    return None;
                }
                r.off = off + len;
                let at = r.slot as u64 * STAGE_BYTES + off;
                r.entries[r.slot].1.push((id, fmt, w, h, layers, bpp, at, len));
                Some((r.big.buf.buf, at))
            });
            let Some((buf, at)) = got else { continue };
            self.tl_record_copy(cb, image, (w, h, layers), buf, at);
        }
    }

    /// F9: the stage ring (presents before the press) to `<dir>/tlstage-markN.{bin,txt}` on a `vkback-tlstage`
    /// thread, which waits 300 ms for the copies in flight; the ring records nothing meanwhile.
    fn tl_stage_dump(&mut self, n: u32, dir: &std::path::Path) {
        let Some((big, mut entries, slot, left_out)) = with(|s| s.stage.as_ref().map(|r| (r.big.clone(), r.entries.clone(), r.slot, r.left_out))) else { return };
        if STAGE_FROZEN.swap(true, Relaxed) {
            return;
        }
        entries.rotate_left((slot + 1) % STAGE_FRAMES);
        let dir = dir.to_path_buf();
        let t = std::thread::Builder::new().name("vkback-tlstage".into()).spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            let mut bytes: Vec<u8> = vec![];
            let mut txt = format!("# present image format WxH layers bpp offset length (into tlstage-mark{n}.bin); images left out past {STAGE_BYTES} bytes a frame so far {left_out}\n");
            for (present, list) in entries.iter().filter(|e| e.0 != 0) {
                for &(id, fmt, w, h, layers, bpp, at, len) in list {
                    let _ = writeln!(txt, "{present} {id:#x} {fmt:?} {w}x{h} {layers} {bpp} {} {len}", bytes.len());
                    // SAFETY: the range lies in the mapped buffer; frozen, nothing writes it and the copies had 300 ms.
                    bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(big.buf.ptr.add(at as usize), len as usize) });
                }
            }
            STAGE_FROZEN.store(false, Relaxed);
            let r = std::fs::write(dir.join(format!("tlstage-mark{n}.bin")), &bytes).and_then(|_| std::fs::write(dir.join(format!("tlstage-mark{n}.txt")), txt));
            if let Err(e) = r {
                crate::hotkey::log(&format!("vkback tlcap: ERROR stage dump of mark {n}: {e}"));
            }
        });
        if t.is_err() {
            STAGE_FROZEN.store(false, Relaxed);
        }
    }

    /// The open run of target-less draws ends: the after-copies of its images.
    fn tl_run_end(&mut self, cb: vk::CommandBuffer) {
        let imgs = with(|s| {
            let a = s.armed.as_mut()?;
            if !a.in_run {
                return None;
            }
            a.in_run = false;
            Some(std::mem::take(&mut a.run_images))
        });
        let Some(imgs) = imgs else { return };
        if imgs.is_empty() || !copies_on() {
            return;
        }
        self.end_pass(cb);
        for id in imgs {
            self.tl_copy(cb, id, "after");
        }
    }

    /// Records a copy of image `id` (mip 0, every layer) into the readback buffer, in this list's command buffer.
    fn tl_copy(&mut self, cb: vk::CommandBuffer, id: u64, when: &str) {
        let Some(img) = self.images.get(&id) else { return };
        let (w, h, layers, bpp, fmt, image) = (img.desc.width as u32, img.desc.height.max(1), img.layers.max(1), img.bpp, img.fmt, img.image);
        let len = u64::from(w) * u64::from(h) * u64::from(layers) * u64::from(bpp);
        let serial = self.serial + 1;
        let got = with(|s| {
            let a = s.armed.as_mut()?;
            let big = s.buf.clone()?;
            let off = s.used.next_multiple_of(256);
            if bpp == 0 || len == 0 || off + len > big.buf.size {
                a.dropped_copies += 1;
                line(format!("copy f{} {when} {id:#x}: dropped ({len} bytes; budget left {})", a.frame, big.buf.size.saturating_sub(off)));
                return None;
            }
            s.used = off + len;
            a.copy_seq += 1;
            let file = format!("tlcap-mark{}-f{}-{:03}-{when}-{id:x}.bin", a.mark, a.frame, a.copy_seq);
            line(format!("copy f{} run {} {when} {id:#x} {fmt:?} {w}x{h} layers {layers} bpp {bpp} file {file}", a.frame, a.run));
            s.pending.push(Pending { serial, off, len, file });
            Some((big.buf.buf, off))
        });
        let Some((buf, off)) = got else { return };
        self.tl_record_copy(cb, image, (w, h, layers), buf, off);
    }

    /// Records a copy of `image` (mip 0, `layers` layers of `w`x`h`) to `buf` at `off`, between barriers, in `cb`.
    fn tl_record_copy(&mut self, cb: vk::CommandBuffer, image: vk::Image, (w, h, layers): (u32, u32, u32), buf: vk::Buffer, off: u64) {
        let pre = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::COPY)
            .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)];
        let post = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST | vk::PipelineStageFlags2::ALL_COMMANDS)
            .dst_access_mask(vk::AccessFlags2::HOST_READ)];
        let region = vk::BufferImageCopy::default()
            .buffer_offset(off)
            .image_subresource(vk::ImageSubresourceLayers { aspect_mask: vk::ImageAspectFlags::COLOR, mip_level: 0, base_array_layer: 0, layer_count: layers })
            .image_extent(vk::Extent3D { width: w, height: h, depth: 1 });
        // SAFETY: the image lives at least until this list's batch is done (images go after the batches that use them).
        unsafe {
            self.vk.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().memory_barriers(&pre));
            self.vk.cmd_copy_image_to_buffer(cb, image, vk::ImageLayout::GENERAL, buf, &[region]);
            self.vk.cmd_pipeline_barrier2(cb, &vk::DependencyInfo::default().memory_barriers(&post));
        }
    }

    /// The UAV images the current pipeline's descriptor tables show: the first `TABLE_SCAN` slots of every table
    /// its programs read (user words of kind 2), from what each slot was last written with. Slot reads of an
    /// Execute's index slots or an earlier call do not come with the op; the tables say what it can reach.
    fn tl_table_uavs(&mut self, stage: frame::backend::Stage) -> Vec<u64> {
        const TABLE_SCAN: u64 = 16;
        let Some(trs) = self.built.get(&self.rec.cur_pipeline).map(|b| b.trs.clone()) else { return vec![] };
        let tables: Vec<u64> = trs.iter().flat_map(|t| t.user_words.iter()).filter(|u| u.root == 2).map(|u| self.rec.root_table(stage, u.slot)).filter(|&t| t != 0).collect();
        let mut out = vec![];
        for t in tables {
            for k in 0..TABLE_SCAN {
                let addr = t + k * 32;
                let Some(info) = with(|s| s.slots.get(&addr).copied()) else { continue };
                if !info.uav || !info.image_view {
                    continue;
                }
                let id = if self.images.contains_key(&info.resource) {
                    Some(info.resource)
                } else {
                    self.slot_index(addr).and_then(|i| self.shown.0.get(i as usize).copied()).filter(|&h| h != 0).and_then(|h| self.tl_image_of(h))
                };
                if let Some(id) = id
                    && !out.contains(&id)
                {
                    out.push(id);
                }
            }
        }
        out
    }

    /// The image id of a raw image handle (placed views name no resource object).
    fn tl_image_of(&mut self, handle: u64) -> Option<u64> {
        use vk::Handle;
        if let Some(id) = with(|s| s.reverse.get(&handle).copied())
            && self.images.get(&id).is_some_and(|i| i.image.as_raw() == handle)
        {
            return Some(id);
        }
        let map: HashMap<u64, u64> = self.images.iter().map(|(&id, i)| (i.image.as_raw(), id)).collect();
        let id = map.get(&handle).copied();
        with(|s| s.reverse = map);
        id
    }

    /// The pipeline's shaders, rasterizer state and SPIR-V counts, once per mark.
    fn tl_pipe_once(&mut self, pipe: u64) {
        if !with(|s| s.armed.as_mut().is_some_and(|a| a.pipes.insert(pipe))) {
            return;
        }
        let g = self.pipelines.get(&pipe).and_then(|p| p.graphics.as_deref()).map_or("no graphics state".to_string(), |g| {
            format!(
                "samples {} forced_samples {} conservative {} multisample {} cull {} fill {} sample_mask {:#x} topology {}",
                g.samples, g.forced_samples, g.conservative, g.multisample, g.cull_mode, g.fill_mode, g.sample_mask, g.topology
            )
        });
        line(format!("pipe {pipe:#x} {} | {g}", self.pipeline_desc(pipe)));
    }
}

/// A frame ends: writes no op of the frame read.
fn frame_end(a: &mut Armed) {
    let unread: Vec<String> = a.open.iter().filter(|(_, o)| o.frame == a.frame).map(|(id, o)| format!("{id:#x} (draw f{}.{})", o.frame, o.draw)).collect();
    line(format!("frame {} ends: target-less draws so far {}, writes not read in this frame [{}]", a.frame, a.draws, unread.join(", ")));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_slots_are_kept_until_written_with_their_cause() {
        last_kind("view creation failed");
        nulled(0x40, None, 7);
        nulled(0x60, Some("show_new_later"), 8);
        with(|s| {
            assert_eq!(s.nulled[&0x40].0, "view creation failed");
            assert_eq!(s.nulled[&0x60].0, "show_new_later");
        });
        cleared(0x40);
        with(|s| assert!(!s.nulled.contains_key(&0x40)));
    }
}
