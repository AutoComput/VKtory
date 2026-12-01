# vkback live: where the renderer thread's CPU time goes (world, standalone)

## Current state (2026-12-01)

- History of the renderer-CPU work from 419 ms (w10) to about 50 ms p50 (g29/g30) on
  greenfield/live3-cpu and greenfield/main-cpu, then PR #116 (`ViewTable::resolve_ref`,
  `Paged::slot_mut`), PR #48 (`NotAView` cached), and the primary-heap `slot_reads` fast
  path (below: renderer CPU 38.1 -> 31.4 ms/frame and 18.4 -> 20.3 fps in the house dock save).
- Lessons still in force: time batches, count per event; a hash map per slot read is a cache
  miss per read (paged array, Fx with the final rotate); vkQueueSubmit is 1.1-1.5 ms in the
  kernel, so a submission thread sends it; an instrument on the measured thread can be the
  spike it shows; live makes objects at first use, so "at creation" work hooks the creation
  event in `Live`.
- How to profile: perf from `<scratch>/cpu/perfpkg/root` with `--user-callchains` ("perf
  works on the title's threads" below; frame-pointer builds in perf-spikes.md); `VKB_LAT` +
  `latchart.py` for the latency chain.
- Corrected later: the standalone Execute resend of changed slots (d8b59557, below) does not
  run since the standalone binding (9780f6c3): heap-sync.md.

Branch `greenfield/live3-cpu` (worktree `<checkout>`), 2026-11-26. Runs in
`<scratch>/cpu/p*`: `run.sh <dir> <prev-dir>` (60 s in the world, GPU lock,
`SO=` picks the .so, `PERF="after secs"` records a perf profile of `vkback-live`), `stats.sh`
(medians of the per-second lines), `fps.sh` (presents per wall-clock second), `threads.sh`
(per-thread CPU % from /proc, no stopping). World figures are one run each (*inconclusive*
individually); the scene changes from run to run (4,600 to 7,600 draws+dispatches a frame), so
compare "preparing per 1000 ops" next to fps.

## Results

| Run | Change | World fps (wall) | ms/frame | renderer ms per 1000 ops |
| --- | --- | --- | --- | --- |
| w10 (live4) | before | 2.4 | 419 | 47.6 |
| p5 | live3 at bfa94b3d (tex merged), before | 1.69 | 591 | 94.4 |
| p6 | + per-op costs, direct descriptors | 2.13 | 469 | 27.0 |
| p8 | + standalone resync without host descriptors (PE) | 6.08 | 164 | 23.5 |
| p10 | + paged slot cache | 9.40 | 106 | 18.4 |
| p11 | + merged submissions | 11.17 | 90 | 14.4 |
| p12 | + Fx maps throughout, fewer timers | 11.90 | 84 | 13.0 |
| p13 | the same rebased on live3 211d763f | 12.06 | 83 | 11.1 |
| p14 | + directory rewritten by changed blocks (umem) | 11.90 | 84 | 11.5 (renderer 82 % busy) |
| p15 | + dense slot-to-image, view heap list | 12.46 | 80 | 11.0 (81 %) |
| p16 | + inline list-call args, obj fast path | 13.40 | 75 | 9.7 (72 %, GPU 47 %) |
| p24 | rebased on de60f107, latency trace on | 11.90 | 84 | 12.0 |
| p25 | + submission thread | 14.17 | 71 | 9.5 (75 %) |
| p27 | + slot reads deduplicated within a list (PE) | 11.98 | 83 | 9.6 (69 %) |
| p28 | + one SLOTS event per call unit, push words in place | 11.79 | 85 | 10.1 (64 %) |
| p29 | + answered toggles removed (same code paths) | 14.19 | 70 | 9.3 (71 %, GPU 57 %) |

## Findings

- **The profile line misled: `pre_op` is inside "draw/dispatch recording".** *Solid.* The w10
  breakdown (recording 81 ms + pre_op 74 ms + ...) double-counted; the unattributed part was
  about 170 ms a frame, not 100. Nested timers must say so in their label.
- **A timer per event is a cost of its own.** *Solid.* 4-6 million events per 5 s (mostly 20-byte
  slot reads, ~310,000 a frame); a `pf` per event (two clock reads plus a string-keyed BTreeMap
  insert) was several % of the thread. Time batches, count per event. Later perf: clock_gettime
  was still 6 % from per-write and per-op timers; write_view and pre_op are now counted only.
- **perf works on the title's threads with `--user-callchains`.** *Solid.* `perf_event_paranoid`
  is 2: `perf record -g`/`--call-graph dwarf` on another process fails ("Failure to open any
  events") unless kernel callchains are excluded with `--user-callchains`; plain sampling works
  without it. perf is not installed: the Arch package unpacked into
  `<scratch>/cpu/perfpkg/root` runs with `LD_LIBRARY_PATH=.../root/usr/lib`. Use
  `--proc-map-timeout 60000` (Wine's map is huge) and save `/proc/<pid>/maps`. DWARF unwinding
  through vkback still breaks, so read the flat profile (`--no-children --sort dso,sym`).
  eu-stack on the whole process takes ~2 s per sample and stalls every thread: it halved fps.
- **Descriptor writes straight into BAR buffers, as vkd3d-proton does.** *Solid.* vkd3d-proton's
  heaps are mapped descriptor-buffer memory; a copy is a memcpy at CPU time (resource.c,
  `d3d12_desc_copy`). With live writing blobs into host-visible dbuf0/dbuf1/strides at record time,
  the staging copies, the epoch prologue command buffers and the descriptor-conflict epochs go:
  pre_op 1116 -> 13 ms per 5 s, one command buffer per list. Title barriers are recorded in line;
  ExecuteIndirect clamps run before their op behind a compute-to-indirect barrier.
  `VKB_DESC_DIRECT=0` restores staging. The 2D screens render as before (p8 shots).
- **After that the title's submission thread was the limit, not vkback.** *Solid* (p6/p7:
  threads.sh showed one title thread at 97 %, vkback-live at 38 %; `VICTORY_STACKS` dumps
  symbolised with `llvm-symbolizer --obj=victory.exe --pdb=victory.pdb --relative-address`).
  `queue::execute -> descriptor::resync_title_writes -> HostHeap::mirror`: at every Execute the
  PE side made D3D12 descriptors for every slot of every written heap page, for a host device
  that never runs in standalone. Standalone now only sends the words (`HostHeap::resend`):
  2.1 -> 6.1 fps.
- **A hash map per slot read is a cache miss per slot read.** *Solid* (perf p9: 29 % of the
  thread on one load in `slot_reads`). Slots are 16/32 bytes apart and a draw reads neighbours:
  a paged array per 4 KiB of slot addresses (`slotcache.rs`) took it off the profile.
  Same lesson for an aligned-key Fx hash: multiply-only Fx leaves the low bits of 32-aligned keys
  zero and hashbrown indexes by the low bits, so add the final rotate (rustc-hash 2 does);
  without it pre_op got slower.
- **vkQueueSubmit costs 1.1-1.5 ms here, almost all in the kernel.** *Solid* (user-space perf
  shows little RADV time; the profile line does). Merging an Execute's command buffers with the
  next ones until the renderer catches up (or a present, or anything that waits) cut 687 submits
  per 5 s to 73. The watcher waiting on a serial not submitted yet is a legal timeline
  wait-before-signal. Its GPU-busy figure now counts from the Execute, not the real submission.
- **Merging still pays at p16** (p17, `VKB_SUBMIT_MERGE=0`: 12.1 fps, renderer back to 94 %,
  vkQueueSubmit 1557 ms/1020 per 5 s); a smaller cap (p18, 24 command buffers) was no better.
- **From p16 the renderer is no longer the limit.** *Inconclusive* (one run): vkback-live 72 %,
  the two busiest title threads 70 % and 59 %, `gpu_busy_percent` 47 % (`gpubusy.sh`, 0.5 s
  samples), yet 75 ms a frame: a hand-off chain, not one busy thread. vkback's own per-60-frame
  medians swing 52-108 ms with the scene. Slot reads are now about 280,000 a frame (3.5 million
  a second) and 43,000 writes; deduplicating them on the PE side would be the next renderer cut,
  but the depth-twin bookkeeping (`twin_read`, per op) needs every read.
- **Earlier next costs (p12 perf, renderer ~91 % busy, 78 of 85 ms per frame):** `directory_copy` 13.5 %,
  `decode_call` 5 %, then slot reads (cache, read notes) and write_view. In detail: slot reads and write_view (about 3.3
  million writes per 5 s: the PE resend sends every view slot of each written page, and most
  differ from the cache), the directory rewrite (`umem::directory_copy` rewrites all 2^21
  entries, 16 MB of write-combined memory, ~40 times a second: 6 % of the thread; needs dirty
  tracking in umem), `decode_call` (lists are decoded at record and replay), the views scan per
  destroyed/evicted image (`views.keys().filter(image)`, 2 %).

## The latency chain (2026-11-26, `VKB_LAT`, `tools/latchart.py`)

`VKB_LAT=<file>` timestamps (CLOCK_MONOTONIC) every batch received from the title, renderer
start/end, Execute, queue signal, vkQueueSubmit, GPU start/end (timestamp queries around each
submission), timeline reached, fences handed to the title, present. `latchart.py <run-dir>`
prints per-frame medians and draws six frames (`lat.html`; p25 below).


| p25, 382 frames | median per frame |
| --- | --- |
| frame (present to present) | 75.0 ms |
| renderer busy | 61.9 ms (slot reads ~25, list replay and recording ~20, the rest present, fences, intake) |
| renderer idle | ~13-16 ms, of which ~3 ms ended by a batch the title sent right after a fence was handed |
| GPU busy (timestamps) | 38.7 ms, overlapped with the renderer |
| batch queued before the renderer takes it | 9.9 ms (p90 25) |
| Execute processed -> submitted | 1.8 ms (p90 3.5) |
| submitted -> GPU starts | 3.5 ms |
| timeline reached -> fences handed to the title's watcher | 0.01 ms |

- **The fence path is not slow.** *Solid.* Watcher to the title's fence thread is 10 µs; the
  D3D12 path (victory-gpu `fence.rs`) sets the same `Fence::value` and events (`reach` -> `set`).
  The title paces only on fences: in standalone its Present returns at once (no host swapchain),
  and `blocking waits` stay 0; it polls fence memory (`gpu_address`) instead.
- **Merged submissions held the GPU back.** *Solid* (p24): merging until the renderer caught up
  meant Execute -> submitted 5.8 ms median, 29 ms p90, and the title sat waiting for fences of
  work the GPU had not started. A submission thread (as vkd3d-proton's
  `d3d12_command_queue_submission_worker_main`) takes the 1.5 ms vkQueueSubmit off the renderer
  and sends each Execute at once, merging only what queues up meanwhile: 84 -> 71 ms (one run).
- **`VICTORY_VKBACK_EARLY_SIGNAL=1` is not a pacing test in the world:** the title crashed at the
  world switch (it reads GPU results behind the fences).
- **An intermittent title crash in the world on live3** (2026-11-26, not caused by this branch):
  `unhandled exception 0xc0000005 at victory-image+0x4e9b54a/0x4e9b578` in p21 and p25 here and in
  the live agent's live4/w27; p22-p24 and w28/w29 the same builds ran clean. Timing-dependent.
- **Slot-read dedupe within a list: correct but small.** *Solid* (p26, `VICTORY_VKBACK_DEDUPE=check`:
  11,958,258 reads left out, vkback verified each: 0 would have written a descriptor, 0 would
  have touched a depth twin). Twin slots and views of depth-capable textures are never left
  out. But only ~4 % of all reads repeat within one list: the repetition vkback's slot cache
  sees (85 % hits) is across lists and frames. Leaving those out is not safe while lists run in
  another order than they were recorded (a later list could miss the words it read).
- Packing a call unit's slot reads into one `SLOTS` event removed a header and a dispatch per
  read; within noise on the frame (the renderer is no longer the limit).
- **Where it stands (p29):** 70 ms by wall clock, renderer busy 56 ms of 74, the busiest title
  thread 69 %, GPU 57 % busy. No single thread is saturated: the next gains are in the title's
  threads (PE side) and in overlapping renderer and title, not in more renderer cuts.
- umem's `gpu_run` (vkback-unix, title threads) submitted on the renderer's queue without any
  lock; `dev::queue_lock` now serialises every submitter.

## On greenfield/main (avatarmanz base), 2026-11-26

- live3-cpu's commits since 800386e2 ported as `greenfield/main-cpu` (worktree
  `<checkout>`); runs `<scratch>/cpu/g*` (`run-gf.sh`, `inner-gf.sh`).
- g1/g2 (one run each, 40-45 s in the world): no ring timeouts in the kernel log; the GE1 page
  faults at address 0 still come (28 and 25 lines, `journalctl -k`), now attributed to the
  vkback-submit thread (the submitter of the faulting work). The world runs at 1.6-1.8 fps
  (545-620 ms) with vkback's renderer 10 % busy and the GPU 8 %: the limit is elsewhere. In g2
  the busiest threads were two `victory-pipelines-N` (63 %, 60 %): victory-gpu compiles host
  D3D12 pipelines in standalone, where host lists never run. *Inconclusive* (two runs).
- The PE side never calls `OP_DIR_COPY` (only umem-test does), so `directory_copy_since` is not
  needed there.
- **The 545-620 ms world frames on greenfield/main were the host pipeline wait.** *Solid* (g4: 10
  stack dumps in the world, a title recording thread in `pipeline::make::ready`'s wait in every
  one, behind six host pipelines "being made" for over 100 s while the workers idled; the
  per-frame budget is 500 ms). live3 had the same budget but no stuck host pipelines. In
  standalone the budgets are now zero (ea899bff): host lists never run and every changed slot
  reaches vkback at Execute (d8b59557). *Superseded 2026-11-27 for the slots:* since
  9780f6c3 the HostHeap is never made in standalone, so that resend never runs; only slots a
  table read names reached vkback until greenfield/heap-sync (heap-sync.md). g5 (one run): 10.3 fps by wall clock, per-frame median
  55-61 ms (spikes pull the mean to 97 ms), renderer 54 %, GPU 44 %, no ring timeouts, GE1
  faults at address 0 still (20 kernel-log lines).
- Not chased: why six host pipelines stay "being made" with idle workers on greenfield/main
  (pipeline/make.rs queue state), and the busiest title thread in g4 was audio (opus decoding in
  `victory_hle::modules::apu`, 41 %).
- **Stuck host pipelines on greenfield/main are translator stack overflows, not panics.** *Solid*
  (g4-g7 logs: six "thread 'victory-pipelines-N' has overflowed its stack" per run, no
  "panicked at"; fxceless 46da5eec's catch_unwind would not catch them). live3's 32 MiB worker
  stacks (c40f550e) were lost in the port and are back (2433f623), but the same six still
  overflow with 32 MiB and with 256 MiB (g7, where the overflowing stacks then took enough RAM
  for memguard to end the run): unbounded recursion on six programs, **not in the translator but in vkd3d-proton 3.2's dxil-spirv 114e664e** (cause, upstream fix and reproduction in shaders-dxil-spirv.md) (PE
  keys 32ed072b9f845048, a1b20bc47e3c9597, 17829ac71aab4e8d, e8c962358d862e3f, afeea48bbb9913ad,
  559d9f0184e15fe3; shader hashes bda9fee1..., 9ba3897d..., f2669872..., b76eb6a5...,
  4cb6add1..., bdd744e4...).
- **Frame spikes (VKB_LAT, `spikes.py`):** each slow frame hangs on one renderer batch. In g5,
  43 of 353 frames above 1.5x the median, mean 301 ms, longest batch 194 ms: the renderer reading
  translated SPIR-V (~17 ms a pipeline, 524 MB of cache) and waiting for its pipelines. With the
  SPIR-V read moved to the pipeline maker (f51710d2), g6: 47 of 412 slow, mean 207 ms, longest
  batch 119 ms, translate lookups 0-3 ms per window; what is left is vkback's pipeline wait
  budget (VKB_PIPE_BUDGET_MS, 500 ms a frame, as the D3D12 path's) on first-use pipelines.
- **Pipeline warm-up (greenfield/main-cpu ec5e786a, 6f2608a2), measured in the first world minute
  (`waits.py`, `spikes.py`), one run each:**

  | Run | warm-up list | pipeline waits | slow frames (>1.5x median) | wall fps |
  | --- | --- | --- | --- | --- |
  | g8 | empty (cold list; the Vulkan and RADV caches warm) | 9.6 s in 2,426 | 71 of 411, mean 456 ms | 6.5 |
  | g9 | 2,062 keys, but started at first use (bug) | 11.6 s in 2,879 | 117 of 722, mean 228 ms | 11.1 |
  | g10 | 2,062 keys, started at the title's creation | 1.9 s in 396 | 76 of 826, mean 267 ms | 13.1 |

  g10: 2,236 pipelines started early, 2,144 first draws found theirs built or being made.
  Lesson: live makes backend objects at their first use (`Live::obj`), so anything meant to
  happen "when the title creates X" must hook the creation event in `Live`, not
  `create_object`. g8's low fps is the merge of b39488dd (indexed indirect draws now draw).
- What is left of the spikes after the warm-up (g10: 76 slow frames, longest batch 173 ms) is not
  pipeline waits alone (1.9 s in the minute); not split further yet.
- **Memory at the world switch (greenfield/main-cpu after 1db325b8, g14-g17, `memsample.sh`: GTT,
  VRAM, title RSS, MemAvailable every second).** *Solid* for the shape, one run each.
  - The biggest share is fixed from boot: GTT used goes 1.7 -> 14.0 GB within 4 s of the start
    (the umem page pool, `VICTORY_UMEM_POOL_KIND=gtt`, `VICTORY_UMEM_POOL_MAX_MB=16384` in the run
    config). With it MemAvailable is ~5-6 GB before the world.
  - At the switch the title's anonymous memory jumps by 1.3-2.5 GB for a few seconds (4 -> 7 GB),
    which is what crosses memguard's 3 GB line. VRAM climbs to 14 GB.
  - A/B without host pipelines in standalone (g15/g17): VRAM peaks at 8 GB instead of 14, the
    anonymous spikes stay (+1.6 GB), 27 fps, but **the picture is black** (the shot reads all zeros):
    vkback still needs the slot reads that host draws make in `bind`/`tables`. Skipping host
    pipelines is not viable as is.
- **The real frame after 1db325b8 (g16):** 15 fps by wall clock; frame p50 57.6 ms, p90 91.7, p99
  193.8; renderer 80 % (busy 54 of 56 ms in normal frames, 9.3 ms per 1000 ops), GPU 63 %, busiest
  title thread 70 %: renderer-bound, the GPU next.
- **Standalone host binding sends slot reads only (greenfield/main-cpu 9780f6c3).** In standalone,
  host pipelines get no pipeline state and `State::bind` only sends the slot words the shaders
  read through tables (`standalone_reads`). Proof: `VICTORY_VKBACK_HOST_BIND=check` (full host
  binding, its slot reads compared per draw): 700,000 draws, one bake draw with 11 slots missing
  (its host texture pass's upload reads); cutscene shots the same before and after. World (one run
  each, g16 -> g22): VRAM peak 14.1 -> 8.0 GB, MemAvailable low 3.1 -> 3.9 GB, frame p50 57.6 ->
  51.8 ms, p90 91.7 -> 69.2 ms, p99 194 -> 615 ms (spikes; one run), renderer 9.3 -> 8.7 ms per
  1000 ops. First version without the per-epoch skip of repeated constant-buffer tables (g20)
  sent 143 million reads the dedupe then dropped and was slower (p50 80.8 ms).
- **umem is not oversized.** The 14 GB GTT are the title's own memory: umem blocks 4.6 GB plus
  the pool's three allocations of 7.1 GB (backed 7.1 GB), the same from boot through the world;
  `VICTORY_UMEM_POOL_MAX_MB=16384` is a cap, not a reservation. Lowering it frees nothing.
- **The p99 spikes after the standalone binding were mostly file writes on the renderer and the
  window's blit wait, not the binding.** *Solid* (per-batch profile split in the latency trace,
  g22-g28). In the slowest batches: `VKB_LAT`'s own file append (up to 580 ms when the disk was
  busy), the vkback window waiting for the previous blit's fence behind a slow GPU frame (up to
  1.8 s), the 60-frame summary appended line by line to vk.log (240-550 ms), then pipeline waits
  (one slow pipeline waited 500 ms in several frames in a row) and texture creation bursts with
  CPU detile at the world switch (500-800 ms). Fixes: the trace and the log are written by
  threads of their own, the window skips a frame instead of waiting (9245f0d3, bfab02b4,
  ef021d00). Two runs each: before g23/g24 p99 275 / 3,706 ms, 14.2 / 11.2 fps; after g29/g30
  p99 146 / 121 ms, max 652 / 191 ms, p50 50.5 / 49.2 ms, 20.0 / 20.0 fps.
- Lesson: an instrument on the measured thread can be the spike it shows; time the instrument too.

## Slots that are no view, cached (2026-12-01)

- **Cause (code read).** live/slots.rs cached only slots that resolved to a view, so every read of a slot whose
  words are no view (`Resolved::NotAView`: the tag is not `vVIE`, e.g. a render-target record) was resolved,
  noted and nulled again (~11.5k index slots a present, prison30.md). `NotAView` comes from the words alone
  (frame views.rs `resolve` checks the tag before the table) and its write is the same null each time, so it is
  cached like a view; answers that depend on the table (stale generation, past the table, bad shape) are not.
  The backend's own writes to a slot uncache it as before (`forget_slots`).
- **Measured (two pairs, one run a side each; RX 9070 XT 16 GB, Ryzen 5 9600X, Mesa 26.3.1, the player's own
  save left standing, 180 s after a 120 s load):** recording and submitting lists 13.7/13.7 -> 12.3/13.2 ms a
  frame (vk.log 5 s lines); renderer thread 77.8/77.2 -> 73.6/76.1 % of a core; fps 27.9/26.7 -> 29.5/26.9
  (inside the run-to-run spread). A small renderer saving, not a frame-rate change by itself.
- **What is left (counted, house scene, two more runs of the same build):** of ~23M slot reads per 5 s, 66 % hit
  the cache. ~2.2M per 5 s still resolve to no view, and all of them lie inside the view heaps (a counter at the
  insert: 2,231,203 of 2,231,862 in one window). They miss although they are cached, so their words differ from
  the last read or the address is new (sampled words: float triples, small counters, `ffffffff` fills). No cache
  holds those; only fewer reads would (the descriptor heap as one array, TASKS.md).

## Primary-heap fast path, fused null/stride jobs, and move-to-front Issues (2026-12-01)

- **Targets (code reading + house dock baseline `ab7b4e6`):** even at 66 % cache hits (~20-23M slot reads and
  ~6.2-7.6M descriptor writes per 60 presents), `slot_reads at Execute` took ~12.9 ms/f and `slot_reads in lists`
  ~4.9 ms/f because every primary-heap lookup still hashed through `Paged`'s page table + recent ring,
  `NotAView`/`addr==0` nulls emitted separate `Job::Bytes` stride updates, `Issues` hashed string keys per
  write (`"slot is not a view"` ~1.85M/60f, `"ExecuteIndirect..."`, `"buffer view of address 0"` ~96k/60f), and
  `ViewRef::Placed` packed `[u32; 14]` into `[u8; 56]` for `ResourceDesc::parse` and timed five sub-labels per slot.
- **Change:**
  1. `Paged<T>` (`slotcache.rs`): flat 32-byte-strided `primary: Vec<T>` covering `[primary_start, primary_end)`
     (synced via `set_primary`), used by `slot_cache` in `slot_reads_inner` and `view_addr` in `rebuild_view_heaps`.
  2. `descjob.rs` + `slotwrite.rs` + `bufview.rs`: fused optional stride+address write into `Job::Null`, merged
     `aside.borrow_mut()` in `run_job`, skipped empty pushes via `Aside::collect_null` / `aside_null_slot`, and
     routed `addr == 0` buffer views + `stride_owed` zeros through `write_null_slot_with_stride`.
  3. `notes.rs`: move-to-front `Vec<(Cow<'static, str>, Issue)>` for `Issues` instead of `FxMap<String, Issue>`.
  4. `live/slots.rs` + `slotwrite.rs`: precomputed primary-heap `index` passed into `slot_read_at_index`,
     `write_slot_uncounted_at`, and `slot_retry_*_at`; batched `ev_counts` updates.
  5. `frame/d3d.rs` + `slotwrite.rs`: `ResourceDesc::from_words` and `flags_of_words`, evaluated lazily only when
     `targets.at(address)` or missing `!images.contains_key(&id)` needs them, dropping the 56-byte pack and unused
     sub-label timers.
- **Measured (interleaved A/B/B/A on `boat-sarc0`, House dock, RX 9070 XT, Mesa 26.3.1, base `ab7b4e6`, steady
  60-present windows `shown >= 1150`):**
  - `live: slot_reads at Execute`: `12.76 / 13.05 ms/f` (A mean `12.91`) -> `9.72 / 9.09 ms/f` (B mean `9.41 ms/f`, `-27.1%`)
  - `live: slot_reads in lists`: `5.04 / 4.81 ms/f` (A mean `4.93`) -> `4.37 / 3.91 ms/f` (B mean `4.14 ms/f`, `-16.0%`)
  - Unit slot cost `(idx + list) / reads`: `46.5 / 53.0 ns` -> `41.5 / 40.5 ns` (`-17.6%`)
  - `renderer thread on CPU`: `38.92 / 37.23 ms/f` (mean `38.08`) -> `31.98 / 30.87 ms/f` (mean `31.43 ms/f`, `-17.5%`)
  - `aside` helper / submit wait: `10.19 / 9.78` -> `9.17 / 8.17 ms/f`; wait `1.97 / 1.22` -> `1.12 / 0.79 ms/f`
  - Frame rate / median: `17.89 / 18.91 fps` (`55.87 / 52.95 ms`) -> `20.04 / 20.51 fps` (`50.01 / 48.79 ms`, `+10.2% fps`).
