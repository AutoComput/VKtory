# The live bridge: the running title driving vkback

## Current state (2026-11-27)

- **Renderer failure:** the PE fence watcher receives a stopped-renderer result from
  `OP_LIVE_DONE`. It closes the Unix call gate before ending the process with status 6.
  The renderer writes the reason to the run log. Tested under Proton with an unusable shader
  translator, which previously left the title waiting for fences (issue #213).

- This file is the dated log of bringing the live bridge up (2026-11-26 to the morning of
  2026-11-27): recorder hooks, the umem page pool, standalone mode (`VICTORY_VKBACK=2`), the
  first picture, and the black world. The black world's cause was vkback reading every SRV
  description's union one word early (fixed in 1db325b8, "the black world's cause" below).
  Many entries are corrected further down; corrections are marked in place.
- Where each thread continues now: buildings and culling in geometry.md; the title crash in
  title-crash.md; the Bink intro in bink.md; heap slots in standalone in heap-sync.md; renderer
  CPU in vkback-live-cpu.md and perf-spikes.md; textures and pipelines in
  vkback-live-textures-pipelines.md; views not on 4 bytes in d3d12-path-gaps.md.
- Lessons still in force: read the D3D12 path first (AGENTS.md rule 9; "Lesson: read the D3D12
  path first" below); diff the decoded ranges each side binds, not the descriptions; run
  standalone with the pool and placement in GTT (`VICTORY_UMEM_POOL_KIND=gtt UMEM_PLACE=gtt`).
- Not known to be fixed: a failed `queue_submit` bumps the serial and stalls every fence (Fable
  #3, live4 below).

Branch `greenfield/live`: the recorder of `capture/step1-probes` streams its events
(the VICREC02 format) into the unix library (`greenfield/wine/vkback-unix`, a
superset of umem-unix), where `vkback::live::Live` replays them on umem's device
and shows the present source in its own X11 window.

## 2026-11-26: first live run (live-vk1)

- **The bridge works end to end.** *Solid.* The vkback window opened and showed
  1860 presents at the title's 30 fps during boot; 9153 lists ran with one submit per
  op and nothing dropped; renderer lag stayed at 0 MB. Shown at 3-8 ms/frame of list
  work during boot. Log: `<tmp>/live-vk1/vk.log`.
- **The picture is black because the title's GPU-read memory is in the page pool.**
  *Solid.* The descriptor heap (0xaf7dec0), the root CBV upload ring (0xaedff80),
  copy sources (0xbcdffa0) and the 182 MB buffer at 0xaea0000 all sit in one
  `/memfd:wine-mapping` section view, 0xa3a0000-0xc9a0000 (`/proc/<pid>/maps`,
  mapped `r--s` because the guards hold it read-only). umem-game left the physical
  page pool on sections, so `umem::locate` misses and vkback binds null/zero
  buffers. In 4 minutes: 15.6k buffer views, 2.0k root views and 2.7k memory copies
  over memory umem does not own. The fix is the pool on umem
  (`greenfield/umem-pool`), not anything in the bridge.
- **Host-pointer import is no stopgap for the pool.** *Solid (from libdrm source,
  not run).* RADV's `VK_EXT_external_memory_host` goes through
  `amdgpu_create_bo_from_user_mem`, which sets `AMDGPU_GEM_USERPTR_ANONONLY`: Wine's
  section views are shared memfd mappings and would be refused. The fd is not kept
  by the process either, so it cannot be imported as a dma-buf.
- **Slots name table entries that were made at other addresses.** *Solid.* The
  title copies descriptor words in memory (CPU heap to GPU heap) without a
  `CopyDescriptors*` call, so a slot read `[vVIE, 0x3f, 1]` at 0xaf7dec0 has no
  creation at that address (6.3k "slot is not a view" in the run). The capture
  replay has `views.bin` (the table) for this; live there is none. The fix in
  `Live::learn_entries`: after each creating call, read the words the call left at
  its handle and remember the entry number with its view. Not yet measured in a
  run. *Superseded 2026-11-26:* reading the words at the handle lost entries (live3, cause 1);
  the view table is now sent from the PE side ("descriptors made exact", live3-views).
- **Recorder hooks that must change for live use.** *Solid.* (1) Device-level
  calls and creations are only recorded inside the window (`active()`); live needs
  them from process start. (2) The arena (`recording()`) must stay off live: arena
  memory is not umem, so committed resources would become unreachable. Live mode
  therefore notes the title-allocator address of committed resources and the
  address of unplaced descriptor heaps itself (`record::noted`). (3) The large
  MEMORY events (title memory the GPU layer reads) are skipped live: the memory is
  the GPU's own.
- **The capture branch's own D3D12 path is very slow in the world.** *Solid, one
  run.* With umem on: 7000 ms/frame (2244 ms copies 160 MB, 4549 ms copying back
  93 MB), 2256 draws/frame, 3402 dropped without a host pipeline. Boot and the
  loading screen ran at 26-30 fps. Compare timing against linux/avatarmanz, not
  this branch.

## 2026-11-26: live2 (greenfield/live2: live + umem-pool + vulkan batching)

- **live-vk1's `UMEM_PLACE=gtt` was ignored.** *Solid (from code).* The live line's
  `greenfield/umem` predates `force_kind`, so 0x801/0x2404 went to VRAM while vkd3d read them
  with the CPU (0.02 GB/s): that alone explains most of its 7000 ms/frame. live2 adds
  `force_kind` back (commits only; pools take their kind from `VICTORY_UMEM_POOL_KIND`).
- **The pool on umem works under the recorder's (older) xmem.** *Solid, two runs.* Ported onto
  capture's xmem.rs: pool views are `VirtualAlloc2(MEM_REPLACE_PLACEHOLDER, PAGE_NOACCESS)`
  commits, umem `pool_show`, then `VirtualProtect(RW)`; DirectStorage writes go through the
  pool's window. Loading screen: 3 allocations 7136 MB, 218k views shown, 80k hidden, 0 pool
  errors; the live renderer's "view over memory that is not committed" issues dropped from
  15.6k to 17 (one 0xb0ca00000 range).
- **Shadow mode with everything in GTT does not fit 31 GB.** *Solid, one run (live2-a).*
  MemAvailable fell from 19 to 4.2 GB in the loading screen (pool 7.1 GB + heaps 4.6 GB GTT +
  vkd3d + the event queue); the run was stopped. Go standalone instead.
- **With the pool on umem, the directory generation changes on nearly every op.** *Solid.*
  vkback's `sync_memory` then waited for the GPU and re-queued two descriptors per copy (1782
  chunks) before every op: live2-a's renderer stopped presenting a minute into the loading
  screen. Live now refreshes the directory once per list, without a GPU wait, and writes only
  copies that changed.
- **Standalone (`VICTORY_VKBACK=2`) boots.** *Solid, one run (live2-b).* `host()` returns
  None (no vkd3d device at all), queue Signal/Wait return at once, vkback-unix waits per submit
  on its timeline and hands reached (fence, value) pairs to a PE watcher thread
  (`OP_LIVE_DONE`, 50 ms long poll) that moves the fences and sets their events. The title runs
  its boot at 30 fps with MemAvailable 18 GB. victory-gpu still translates every shader for
  the absent host (CPU waste, not yet skipped).
- Screenshots of the vkback window: `VKB_LIVE_SHOT=<path>`, then `touch <path>.req`; the next
  frame is read back from the swapchain to `<path>-N.ppm` (no desktop capture needed).
- **Standalone without a host device gives vkback no descriptor tables.** *Solid, run live2-h
  vs live2-i.* The recorder's slot reads (`probe::slot_read`) happen while victory-gpu records
  host lists. With `host()` None nothing is recorded, so vkback never saw a table slot
  ("slot is not a view" vanished from the issues because no slots came). Standalone now keeps
  the host device and its list recording, and drops the lists at Execute.
- **The black window, triaged (live2-c..k, boot and Bink intro).** *Solid.* The present path
  works: a magenta clear through the swapchain reads back as 1,0,1. The present source
  (3840x2160 RGBA8) is all zeros. The frame is ClearRtv, then 2-6 draws. With per-op sync and
  `VKB_STATS`, the composite draw into the present target rasterizes nothing (clip 1, fragments
  0), while earlier draws into an intermediate target do get fragments (2.07M, 4.15M). The
  Present call's resource and the target with the final barrier (layout 31) are the same image.
  The capture also uses topology 17 (console rect list: v3 = v1 + v2 - v0), now emulated as a
  4-vertex strip. Still open: why the composite draw gets no fragments. Next: the RenderDoc
  capture `<scratch>/live2-k/shot-rdc_capture.rdc` (boot frame, 3 draws, opens in qrenderdoc;
  `qrenderdoc --python` never ran its script here, it seems to wait on debugpy).
  *Superseded 2026-11-26:* solved in live3 (three causes, "the first picture" below); headless
  RenderDoc works with a UI.config (same section).
- **Validation** (`VK_LOADER_LAYERS_ENABLE=*khronos_validation*`, live2-j): no draw-time errors.
  vkback's pipeline layouts exceed the storage-buffer limits by 2 (8388608 vs 8388606, the
  2^22 raw-twin arrays), and `vkGetDescriptorEXT` of a null UBO passes range 0 instead of
  VK_WHOLE_SIZE. The 2048-embedded-sampler error comes from vkd3d's device.
- **Standalone stalls in the Bink intro.** *Solid, three runs.* After boot (30 fps, 3
  draws/frame), the intro runs at 0.2-3 fps with BinkAsy0/1 at about 90 % CPU each, 0 blocking
  fence waits and every queue signal reached. The title is not waiting on our fences, so Bink is
  waiting on something else (suspects: query or timestamp results vkback never writes,
  `ResolveQueries`). 13 minutes did not reach the world, so no world frame time yet.
  Followed up in live3: with ResolveQueries results and GPU timestamps the intro ran at 30 fps
  (*inconclusive*, one run).

## 2026-11-26: live3, the first picture (greenfield/live3 e1ef9ca5)

- **The black composite had three causes; the fourth corner made it look like a raster bug.**
  *Solid* (runs live3-a..g). (1) Every kind-0 descriptor entry (SRVs, UAVs) resolved to
  `BeyondTable`: live learned entries by reading the words at the creating call's handle when it
  processed the event, but the title makes views at reused staging slots and copies the words
  into the shader-visible heap with plain stores, so by then the slot held another entry.
  victory-gpu now sends the words a creation left (`record::slot` in `descriptor::record`, live
  only); device calls are written before they run, so those words are the MEMORY event right
  after the call. "slot is not a view" went from 216-2983 per log to 0. (2) The rect-list
  fourth corner is v0 + v2 - v1 (v1 is the corner between the others, victory-gpu
  primitive.rs), not v1 + v2 - v0; RenderDoc's post-VS data showed (1,-3) for the corner.
  As a strip: v1, v2, v0, v3 (Vulkan's second strip triangle is (b, d, c)). (3) The
  `[stats]` fragment counts were NOT_READY reads, so the "0 fragments" was partly noise.
  After the fixes the "press A" screen shows in the vkback window (user-confirmed, live3-g).
- **Headless RenderDoc works** once `~/.local/share/qrenderdoc/UI.config` exists (it is made by
  opening the GUI once): `QT_QPA_PLATFORM=offscreen qrenderdoc --python /abs/script.py`, script
  ends with `os._exit(0)`. Post-VS positions, viewport, raster and blend state per draw:
  `<scratch>/live3-rd/vs.py` (`RDC=<capture> RDOUT=<out>`). *Solid.*
- **Bink intro is uniform green (0,193,0)**: the YUV planes read zero. 531 textures report
  "title memory unreadable or unchanged": `read_self` uses `process_vm_readv`, which cannot read
  umem's VRAM (PFN/IO) mappings, the same reason the trace never printed vertex data.
  *Solid* for the symptom; the fix is to read umem ranges through their own mapping.
- With ResolveQueries results and process-relative GPU timestamps (as the D3D12 path writes
  them), the intro ran at 30 fps with 13 draws/frame instead of 0.2-3 fps. *Inconclusive*
  (one run, and the 1-fps phase may also have been skipped by the autorun's Enter presses).
- Short diagnosis cycle: `<scratch>/cyc.sh <run-dir> [prev-run-dir]` (copies the build, shot
  and trace at `SHOT_AT` presents or once `MIN_DRAWS` draws/frame, then ends the run itself).

## 2026-11-26: live3, the boot delay and the slow intro

- **The black minutes before press A were CPU reads of the VRAM page pool.** *Solid* (live3-m,
  -n vs -w1, one run each, plus stack dumps). `VICTORY_STACKS=40,70,...` showed the dstorage
  workers in miniz_oxide `apply_match`/adler32 (zlib decoding in place into pool pages) and
  title workers in the title's own decompressor, both reading memory that umem had put in VRAM
  (`VICTORY_UMEM_POOL_KIND=vram`). With `VICTORY_UMEM_POOL_KIND=gtt UMEM_PLACE=gtt` the ~16k
  pipeline creations finish 7 s after start (D3D12 path: 5 s) and the intro starts after 31 s
  (before: 100-141 s; D3D12 path about 22 s). dstorage now decodes into RAM and copies
  (19dbfa28), but the title's own CPU work on loaded data still needs that memory CPU-readable.
  Cost: the pool in GTT is RAM (MemAvailable 10 GB in the intro, from 18).
- **The intro is still 1-2 fps on vkback standalone, 30 fps on the D3D12 path in the same build
  and env** (live3-d12: `MODE=0` through cyc.sh). *Solid* (one run each). Everyone is idle:
  vkback's profile is about 250 ms per 5 s, and the title threads sit in waits. title-main
  loops through `Sleep(33)` (`call 0x14092eca0` with ecx=0x21 at title rva 0x21b70a0, when the
  check at rva 0x41e8c0 fails). A diagnostic that moves fences at Signal
  (`VICTORY_VKBACK_EARLY_SIGNAL=1`) changed the title's behaviour (0 draws/frame), so it is no
  clean test. Still open; candidates are fence latency, the standalone `execute` early return
  (no `unmet_waits`/list cuts at `WaitValue`), and present pacing.

## Lesson: read the D3D12 path first (2026-11-26)

- **Correction / lesson:** most of the day's vkback debugging rediscovered things victory-gpu's
  D3D12 path already handles: the ray-tracing structure builder is off there (`of_builder`),
  ResolveQueries results and the timestamp base, descriptor words taken at view creation
  (staging slots are reused right after), dispatches over 65,535 groups (fxceless spread),
  and descriptor index clamps (vkd3d's UMin). Each cost an hour or more found by symptom.
- **Rule:** before implementing or debugging a D3D12-boundary call in vkback, read how
  victory-gpu (and vkd3d-proton for the D3D12-to-Vulkan part) handles it, and mirror it.
- **Better still: differential testing.** Shadow mode runs both paths on the same calls; diff
  per draw (bound descriptors, resources, viewport, blend, outputs) between the D3D12 path
  and vkback, so every divergence names a missing piece, instead of waiting for a black screen.
  Shadow mode needs RAM (the pool in GTT); run it with a short capture or a smaller pool cap.

## 2026-11-26: descriptors made exact (greenfield/live3-views)

- **The view table is sent, not inferred.** *Solid (from code; unit tests in frame).* victory-gpu
  emits `ViewEntry` (313: i, generation, one view in the `views.bin` encoding), `ViewShape` (314)
  and `ViewForget` (315) from `Views::entry`/`shape`/`forget` while it holds the VIEWS lock, so the
  stream order is the table order; live applies them to `ViewTable` and resolves slot words as
  `view_at` does. The inference it replaces (`entries`, `last_created`, the creation's words via
  `record::slot`, the direct map) lost entries whenever another thread's events came between a
  creation and its words: `record_call` and `record::slot` take separate locks. Lesson: when the
  PE side has the answer under a lock, send it from under that lock instead of reconstructing it
  from event adjacency.
- **Slots picked by index need the sync_heaps equivalent.** *Solid (from code).* Table reads at
  draws only cover slots a root table names; shaders that index the heap read slots no draw
  reports. Live now runs `resync_title_writes` before recording the Execute (standalone too),
  `HostHeap::mirror` reports every slot it makes (not only `for_draw`), and reads made outside a
  list call collect per slot (latest words) and go in the same `write_all` as the next Execute.
  vkback writes them before running the Execute's lists (it used to drop an Execute's slots).
- **A 32-byte heap description is not a placement.** *Solid (from code).* `objects.rs` took the
  u64 after the 16-byte description as the start whenever 32 bytes were recorded; victory-gpu
  places a heap only when the address is not 0 and size == stride * count
  (`objects::placed_heap_start`).
- **Target records go with the call.** *Solid (from code).* Targets/ClearRtv/ClearDsv carry the
  40-byte records they read (MEMORY events of 40 bytes inside the call's unit); reading the slot at
  Execute raced with the title rewriting it. `attach_view` honours the record's format (same size
  class only, via `pc_format`), mip and array/W slices, as `RtvRecord::host_desc` does.
- **Measured** (live agent's run live3-p, merged build, standalone, 90 presents into the intro):
  view table 7840 entries and 574 shapes from 8444 events, 0 unparsed; "slot is not a view" 0;
  targets unresolved 0; the present source has content (8294400 of 8294400 texels non-zero).
  *Inconclusive* (one run). The first attempt reported every slot `mirror` made, empty ones
  included: 1.7 M "slot is not a view" notes in 30 s (`[c, 0, 0]`); now only view records go.
- My own runs from `<checkout>` (views-a..f) stayed on the boot screen
  (26 textures, 3 draws/frame, black) even with every new PE path switched off and with the live
  agent's dstorage fix picked in, while the live agent's runs of the same code went on. So
  something in that run setup differs (not found; not the code). *Inconclusive.*
- Still not mirrored: a slot whose new words name no view (empty, stale) is left as it was in
  vkback (`write_view` notes "slot is not a view"); the D3D12 mirror makes it null.
- Build setup for a fresh worktree: `greenfield/vkback/shaders/*.spv` and
  `crates/victory-loader/src/pool_sites.rs` are ignored, generated files; copy them from a built
  worktree. `cp -a --reflink=always` of another worktree's `target/` (btrfs) saves the dependency
  builds. Native `cargo test -p victory-gpu --lib` does not build on Linux at 0101a4b3 (3 errors in
  list.rs/resource.rs, pre-existing).

## 2026-11-26: live4, the boot that stopped presenting, and the slow phase after it

- **The 0x41e8c0 check is not the brake.** *Solid* (live4-b, -d: stack dumps with registers at
  25-40 s while the title ran at 30 fps). title-main sits in the `Sleep(33)` loop at title rva
  0x21b70a0 in good runs too: it waits there through the whole loading phase while other threads
  render. The check reads `entry[*obj->0x190].0x18 != 0` of a state table at title rva 0x78ac9c8
  (80-byte entries; it also stamps a millisecond timer). Don't chase it.
- **Runs that stop presenting early were a fence the watcher never reached.** *Solid* (live4-a and
  -c stalled at 7 and 14 s; native registers via gdb). A title thread polls a fence's memory
  (`fence->vtbl+0x60` = our `gpu_address`, title rva 0x4fb0ad0, a monitorx/mwaitx loop): value
  433, wanted 434, while every queue signal counted as reached. vkback's `flush_setup` (setup
  work submitted at a present) bumps the timeline serial without telling the watcher
  (`on_submit` fired only for Execute); a Signal right after took that serial and was reached
  only after the next Execute completed, and the title submits nothing until the fence moves.
  Intermittent (2 of 8 runs) because the present needs setup work to flush. Found as Fable's
  read-only review finding #1 at the same time. Fix (b4c1b1a3): live reports every new serial
  after each call. No stall since (w1, w2). Still open: a failed `queue_submit` bumps the serial
  and stalls every fence the same way (Fable #3).
- **After the loading screen the renderer is the brake, not the title.** *Solid* (live4-w1).
  The vkback window shows the account picker (30 s) and the loading art (45-80 s) at 30 fps;
  then 0.1-2 fps with PE `preparing` equal to the frame time. Profile per 5 s window: 14-16 s in
  `write_view`, nearly all of it placed image creation (about 7 ms each, 2144 per window).
  Rule of thumb from Fable: `preparing` ≈ ms/frame means the renderer thread; small
  `preparing` with "pending >= 1, submits pending 0" means a fence the watcher missed.
- **Native stacks and memory of the running title**: yama `ptrace_scope` is 1, so eu-stack/gdb
  could not attach. `VKB_PTRACE_ANY=1` makes vkback-unix call `prctl(PR_SET_PTRACER_ANY)`; then
  `gdb -p <tid> -batch -ex 'info registers'` on the hot thread (from `/proc/<pid>/task/*/stat`
  deltas) gave the polled address and target in one sample. `VICTORY_STACKS_REGS=1` adds each
  frame's unwound nonvolatile registers (rbx rbp rsi rdi r12-r15, and the qword each points at) to
  the `VICTORY_STACKS` dump.
- `<scratch>/live4/run.sh` does all timing inside the GPU lock (cyc.sh's timer starts while
  still queued for the lock); GTT pool and placement are its defaults, and cyc.sh/live3-a's
  inner.sh now default to them too.
- **Where placed image creation spends its time: kernel BO allocations.** *Solid* (live4-w2, 4
  eu-stack samples of the vkback-live thread with `VKB_PTRACE_ANY=1`, all the same): `write_view`
  -> `make_image` -> `Dev::alloc` (a dedicated `vkAllocateMemory` per image) and `upload` ->
  `gpu_fill_prepare` -> `Dev::buffer` -> `Dev::alloc` (a fresh staging buffer per fill), each
  ending in `amdgpu_bo_alloc` -> `ioctl`. Per creation 7 ms in w1, 11-20 ms in w2 (it grows with
  the number of BOs). In w2 the title then fell to 0.0-0.3 fps after 60 s (loading screen at
  30 fps before). Suballocating images and staging from large blocks is the obvious cure; the
  texture agent owns it.

## 2026-11-26: live4, what stops the world: texture copies fill the card

- **The transition to the world runs vkback out of GPU memory.** *Solid* (w3, w4, w5, hang1, m1;
  `mem_info_vram_used`/`mem_info_gtt_used` every 2 s, vkback's new `memory:` summary line).
  About 60 s in, after the loading art, the title places ~2,500 textures a second. VRAM
  rises from 6.1 to 16.2 GB in 10-15 s, then GTT (system RAM) +3 GB, and MemAvailable falls below
  3 GB (memguard ends the run). m1: 1,728 arena images (18 blocks of 256 MB) at the loading screen,
  12,693 (37 blocks, 9.5 GB) 20 s later; nothing retired. The device is lost on the way, either as
  a gfx ring timeout (w4 at 14:45:55, w5 at 14:47:50 in the kernel log) or as "Not enough memory
  for command submission" (hang1). w2, before the arena, was lost the same way, only slower.
  In per-op mode (hang1) the title still reached world draw counts (3,509 draws, 5,034
  dispatches a frame) after the loss, with the GPU gone.
- **What the D3D12 path does about it** (victory-gpu `resource.rs` `room`/`room_lately`,
  `let_go_idle`; `texture.rs` `let_go_idle`): it copies a title texture only while the process's
  card memory stays under the share its budget allows (86 % of a 16 GB card's 15 GB, with 3 GB
  kept for the world's first-frame render targets). It lets go of host copies of title-filled
  textures that no unreset list and no descriptor slot names and that nothing asked for during
  `IDLE_MS` and 4 frames (run 24: 18,639 placed copies, 2.5 GB, before it did), and it makes
  levels on demand. vkback keeps every copy for good and has no budget. Mirroring that is the next
  step before any world measurement.
- **Correction** to the earlier entry "after the loading screen the renderer is the brake": after
  the allocation fixes the renderer keeps up (30 fps to about 60 s); the brake is now memory.

## 2026-11-26: live4-w10, the first five world minutes on vkback standalone

- **What ran the world out of RAM was the shader translator, not textures.** *Solid* (w8, w9:
  `ramsample.sh`, 0.5 s samples of /proc/meminfo and the top processes). At the world switch,
  system AnonPages grew 6 GB in about 7 s while no process grew (the title's own RSS fell, it was
  being swapped out). vkback started one thread, and so one translate-dir plus dxil-probe
  process, per untranslated shader: over a thousand at once for the world's 1,300 new
  pipelines. A pool of 4 (d346bfc8, as victory-gpu's fixed pipeline threads) fixed it.
  MemAvailable stayed at about 9 GB for the whole world in w10.
- Fixed on the way: the PE host pass in standalone (a479bb25, 2.2 GB of card copies for lists that
  never run); value waits now read their memory (38c63d99) and do hold (w10: 1,008 submissions
  held, none forced at a present). Lost devices stop cleanly (7a38a849); none in w10.
- **World on vkback standalone, w10, 302 s: 2.4 fps by wall clock, 419 ms per frame (median
  line 369 ms), against 62-68 ms on the D3D12 path.** *Inconclusive* (one run). 2,866 draws and
  4,358 dispatches per frame. The vkback timeline was busy 45 ms per frame; `gpu_busy_percent`
  averaged 14 %. The renderer thread is the brake: PE `preparing` 475 ms of the 493 ms mean.
  Per frame (5 s windows of about 15 frames): 340 ms in events, of which draw/dispatch
  recording 81 ms, pre_op 74 ms, write_view 47 ms (54,000 descriptor writes), vkQueueSubmit
  40 ms (18 submits at 2.2 ms each), and about 100 ms not attributed (parsing about 326,000
  events per frame is the main suspect).
- **The world picture is black**: the present source reads all zeros from the second world
  minute on (shots 4-6); the first world frames were not. Still open.

## 2026-11-26: live4-w11..w16, the black world

- **Correction to "black from the second world minute":** the 3D scene never rendered. The
  early world shots that were not black are UI title cards: a white letterboxed card, then
  "PROLOGUE" on grey (w11, w12). Gameplay frames are black with the HUD prompt drawn
  ("Move around / Move the camera"). *Solid* (shots of w10-w12).
- **The geometry stage draws nothing.** *Solid* (w13 render-target census, w16 raw indirect
  records; both new trace-frame diagnostics, commit 13607099).
  - Census of a black gameplay frame: the 2,560x1,440 visibility buffers (R32_UINT) and the HDR
    scene targets are 0 % non-zero. Linear depth (R16_SFLOAT, R16G16_SFLOAT) is 10,000 everywhere,
    i.e. far.
  - In the frame's per-op mode, every op before an ExecuteIndirect had run when its record was
    read from title memory: 2,070 of 2,095 mesh dispatch records and 845 of 882 compute
    dispatch records were all zero. None of the 3,344 used a count buffer.
  - So the GPU-driven culling that writes those records produces nothing.
- Ruled out for this: the texture budget (b1 with `VKB_TEXTURE_ROOM=0`: still black), shader
  translation (w12 with a warm cache: 45 pipelines unavailable, still black), and the indirect
  count change (no count buffers at all). The degradation-over-time theory: the counters grow
  (refusals, sweeps), but the scene was never there to begin with.
- Still open: what the culling reads. Candidates are the depth pyramid built from depth read as
  a texture/UAV (the depth twin), dispatches the structure-builder check drops (13,979 "check
  under way" by 185 s, plus about 700 per frame skipped as builder; the D3D12 path drops about
  1,146 per frame as builder), and the camera/instance constants. Answered later: the
  structure-builder skip is not it (next entry); the SRV union read one word early broke the
  depth pyramid's mips and every buffer SRV ("the black world's cause" below).
- **Following the culling chain** (w17-w21, all in the trace frame of a gameplay frame):
  - The structure-builder skip is not it. vkback's builder set (34 hashes) is a subset of the
    D3D12 rule's 52 (translate-dir --spilled over all 2,734 compute containers). With victory-gpu's
    own decision sent per pipeline (211d763f, nothing pending, nothing dropped), the records stay
    zero: 2,084 of 2,109 mesh records in w20. *Solid.*
  - The mesh records sit in a 32 KB buffer at 0xd49801c20 (umem). Twenty compute pipelines bind it
    as a raw UAV (heap slot 1068974), and their dispatches run, but the 16 KB holding the records
    does not change during the whole frame (`VKB_WATCH`). Nothing writes it. *Solid* (w18, w19).
  - The depth pyramid has content: linear depth levels 80x45 and 160x90, from 1.08 to 10,000
    (far). Buffer views over uncommitted memory: 3 garbage ones per frame, not the inputs (w21).
  - Next: find the shader that should write the records, starting from the D3D12 path or from
    the translated SPIR-V: writes by title address through the t254 directory, the raw twin
    (slot + 2^21 is a read-only SSBO binding), or UAV counters.
- **The raw twin of an unordered buffer view must be writable.** *Solid* (w22 against w20).
  victory-gpu gives every buffer view a raw twin at slot + 2^21: a raw SRV for a shader view and
  a raw UAV for an unordered one (`descriptor/host.rs` `buffer_uav`). Shaders that pick a buffer
  by a computed index store through it (SPIR-V: `OpAccessChain %binding5 (min(i, 2^21-1) | 2^21)`
  then `OpStore`). vkback wrote the twin into binding 4 (read-only SSBOs) only, so those stores hit
  a null descriptor. With the UAV twin in binding 5 (4c53952c), the indirect Draw records fill
  (259 of 262, from 3) and the mesh records get their y = z = 1, but their group counts x stay 0
  (2,061 of 2,086). So something else still leaves the count at zero.
- After merging greenfield/live3-cpu, w23 ran the world at 14-15 fps (about 70 ms per frame,
  69 ms GPU), against 62-68 ms on the D3D12 path. No shot was taken in that run (shot.req was
  never consumed); not looked into.
- **The culling runs but keeps almost nothing.** *Solid* (w25, `VKB_WATCH_ZERO=1` on the mesh
  records' range at the trace frame's start).
  - Per pass, a direct dispatch (pipeline 0x301b1c00, 16x1x1) writes 256 records as
    `[0, 1, 1]`.
  - Then one indirect culling dispatch (0x3a376de0, 0x3a144c80, 0x3a1b80b0, 0x30203be0 ...,
    with 733 to 947 groups) raises the count of only one or two records.
  - The mesh draws follow.
  - 156 of 2,210 mesh records are non-zero in the frame (25 before the writable twin).
  - All buffer atomics in the frame's compute shaders go through binding 5 twins (142
    OpAtomicIAdd, 62 OpAtomicUMin ...), now writable. No copy or CopyBufferRegion writes the
    records' range.
  - So the culling tests reject nearly everything. Its inputs are next: camera constants,
    instance bounds, the depth pyramid through the depth twin (whose shortcut makes a depth write
    and a twin use in one list see each other only from the next list on), and the depth
    convention.
- World shot (w25, prologue cutscene): the subtitles draw over an empty dark-blue scene.
- **Depth twin synced at the use** (de60f107, VKB_TWIN_AT_USE=0 switches it off), as victory-gpu's
  `twin_use`/`twin_copy` do. The mesh records did not change (w26: 101 of 2,738 non-zero), so the
  depth twin's list-granular sync was not why the culling rejects everything. *Inconclusive* (one
  run).
- The chain in front of a depth-only mesh pass (w26 trace): three compute stages
  (fc5e66f8..., 0452fc2d..., 9146291b...) run indirectly with non-zero args ([0x82,1,1],
  [0x2dd,1,1], [0x10,1,1]) from the arguments buffer at 0xaf60000+0x75aa40, then the mesh draws.
- **Open item:** w24 crashed in title code at rva 0x4e9b578 (read of address 0), right at the
  world switch. It did not recur in w25 or w26; chase it only if it comes back. (It came back:
  title-crash.md.)
- **The w24/w27 crash was vkback writing over the title's objects.** *Solid* for the mechanism
  (w28, VKB_WATCH_BIND on 0xd00000000); *inconclusive* for the cure (one run without the crash).
  *Superseded 2026-11-27:* the object at 0xd00000000 is a node of the title's upload-chunk
  list, and the 0xd00000007 views are those nodes read as descriptors (SRV/CBV only), not the
  writer (title-crash.md, c1-c10). The crash continued after 20cd3bda.
  - The title waits on a fence through an object at 0xd00000000 (rva 0x4e9b530: obj->0 is the
    fence, vtbl+0x40 is GetCompletedValue). It crashed when obj->0 read 0.
  - Stale buffer view words name views at 0xd00000007, 0xd00000009 and so on. vkback bound them as
    storage buffers, and writes landed on the dword below.
  - The D3D12 path never lets such a view reach title memory. **Corrected 2026-11-27:** it nulls
    views not on 4 bytes (`shadow.rs` `exact()` returns None when `address % 4 != 0`; SRV
    `descriptor/host.rs:3841`, UAV `:3963`, CBV when `gpu % 256 != 0`). Only views on 4 bytes
    but not on an element of the host copy get a copy. vkback now nulls views not on 4 bytes (20cd3bda: 11,982 in w29, no crash).
    *Superseded 2026-11-27:* the nulling was replaced by copies ("homes") of those views,
    because the console reads their exact bytes (acf148c1; d3d12-path-gaps.md).
- The ported translator (port/fx-e4245f3c 9da93efc: builder thread counts, 9-bit mesh indices),
  run as a separate translate-dir with a fresh cache, did not change the mesh records (w29: 29 of
  2,082 non-zero). Host maintainer words (0x100-0x106) match victory-gpu's `host_word`, compared by reading
  both. The world stays black.
- **WRONG, corrected 2026-11-27 (reference review, checked in shadow.rs:5888):** "unaligned
  buffer views are a deliberate deviation; the D3D12 path gives them a copy". The D3D12 path nulls
  views not on 4 bytes too, so nulling them was the mirror, not a deviation. Original text:
  On the D3D12 path such a view gets a copy of its own bytes (`view_home` → `shadow::exact`):
  shaders read the right bytes, and their writes stay in the copy, never in title memory. vkback has no per-view
  copies (it binds title memory in place through umem), so it nulls them. Reads of such a view see
  zeros instead of the bytes. Revisit if a pass turns out to read real data through views that
  do not start on 4 bytes (count: "buffer view not on 4 bytes (null)", about 12,000 a run in
  w29). (The nulling itself was replaced by homes later: d3d12-path-gaps.md.)
- **Pure D3D12 on live3's own build, world frames** (d12w, MODE=0, `VICTORY_CAPTURE` +
  `VICTORY_CAPTURE_WORLD`): world frames +2 to +30 (the opening cutscene) are black, then an empty
  dark blue, the same as vkback's at that point (w25). About 1.5 fps (copies 60-70 ms, copying
  back 250 ms a frame), 2,400-3,000 draws, about 1,000-1,200 builder dispatches dropped per frame.
  *Inconclusive*: the opening may be dark by design, and the run ended before gameplay. A second,
  longer run (d12w2) stopped presenting in the intro after 70 s (a hang, not looked into).
- **avatarmanz renders the world lit; live3 does not, on either path.** *Solid* (av1: the
  linux/avatarmanz diag build of 10:30 with live-avatar7's switch set, pure D3D12, world captures,
  run through the same autorun).
  - The opening cutscene is lit from its first frames ("NINE MONTHS AGO" over the prison yard,
    world +2; close-up at +30).
  - Gameplay with the "Move around / Move the camera" prompt is lit too (frames 3778-3976).
  - World at about 3-5 fps in the first minutes.
  - live3's own D3D12 path (d12w) and vkback both show black, then an empty dark blue, at the same
    points. So the missing geometry comes from code both live3 paths share (translator, HLE,
    loader, victory-gpu's recording side), not from vkback alone.
  - The earlier reading "the opening may be dark by design" is wrong.

## 2026-11-26: greenfield/main, vkback on linux/avatarmanz (port2)

Runs in `<scratch>/port2/` (`run.sh <dir>`, each dir's `inner.sh` holds its env;
`census.sh <dir>` counts the trace frame's indirect records; `prewarm.py` fills a vkback shader cache
with a given translate-dir from an old run's shader list).

- **The port's own D3D12 path is lit** (d12a, av1's switch set: cutscene lit at world +32,
  `d12a/cap/frame-3101.png`). *Solid* for "nothing regressed on the D3D12 side".
- **vkback's world is still black on the new base** (vk1, vk2, vk5; shots `vk5/shot-2.png`,
  `vk5/shot-3.png`: dark blue, no subtitles). *Inconclusive* (three runs).
- **The world runs at 1.7-1.8 fps instead of live3's 14** (w29), the renderer busy only ~1.7 s per
  5 s: the GPU is the brake (single mesh draws of 20-213 ms in the vk5 trace, mesh pipelines
  0x65a5a120 and 0x62f9b700). The kernel logs `[gfxhub] page fault ... client GE1` at address 0 (and
  0x800aab580000) from the world switch on, then a gfx ring timeout about 10 s in (vk1, vk2, vk3).
  *Solid* (four runs).
- **Not the translator:** the same PE build with live3's translate-dir and cpu/p29's cache (vk6)
  runs the world at the same 1.7 fps with 80 GE1 faults. So it comes from what the PE side now
  sends. *Solid* (one A/B, a large effect).
- **Lesson (avatarmanz calls its own internals, not the exported entries):** live3's DispatchX
  called the exported Dispatch, so the recorder sent a nested Dispatch and vkback ignored DispatchX.
  avatarmanz's DispatchX goes straight to the draw state: vkback silently dropped every one. Any
  `...X` entry vkback skips relies on the nesting; check each against the base's list.rs (ResetX,
  CopyResourceX, CopyTextureRegionX still nest on avatarmanz).
- **avatarmanz's sync_heaps filters do not fit standalone**: slots that wait for a pass, and
  `shows_none` on host slots `resend` never makes, kept vkback's slots stale. Standalone now resends
  every changed slot (d8b59557); vk5's mesh records 370 of 3,877 non-zero (w29: 29 of 2,082).
  *Inconclusive*. Later: vk5's 370 came with the GE1 faults (b39488dd entry below), and since
  the standalone binding (9780f6c3) this resend never runs, because the HostHeap is never made
  (heap-sync.md).
- **After a GPU reset the next run can die at start**: the title's window comes up as 1024x576 and
  `RegisterClassExW` fails (title int3 at rva 0x19f4f58, the check after 0x2478440). Twice, each
  right after a run that reset the GPU; fine about 3 minutes later. Cause not found; owned by the TASKS item
  "The title stops at start: its window class registration fails".
- **Stale translator trap:** vkback-unix uses `~/.local/share/victory/vkback/translate-dir` when it
  exists, else a hard-coded gf-vulkan path, and its cache is keyed by the loop limit only. A new
  translator needs `VKB_TRANSLATE_DIR` and a fresh `VKB_LIVE_DIR`, or it silently runs the old one.
- **Correction:** "the GPU is the brake" above was a guess from the long mesh draws. The CPU agent
  measured GPU ~8 % and renderer ~10 % busy, with victory-pipelines-N threads at ~60 %: victory-gpu
  compiles host D3D12 pipelines in standalone (its branch fixes that). Its queue lock for umem's
  `gpu_run` also removed the ring timeouts.
- **The GE1 page faults at address 0 were vkback's indexed ExecuteIndirect draws** running with no
  index buffer bound (the index buffer was bound only for direct DrawIndexed). Fixed in b39488dd.
  vk11: 0 faults in 2 minutes of world (25-80 per run before), no device loss. *Solid.* The
  world is still black: mesh records 36 of 2,151 non-zero (back at w29's 29 of 2,082; vk5's 370 came
  with the faults), visibility buffers 0 % (`vk11/shot.trace.txt` census). So the culling still
  rejects nearly everything on vkback, as on live3. Next: the per-draw diff against the D3D12 path's
  frame listing (`d12a/cap/frame-3099-ops.txt` has every draw's tables, root views and maintainer words).
- Address 0 handed to shaders (new counted note): only maintainer word 0x101 (view address), about 1,000
  per run on one compute pipeline; read as title address 0 through the directory, so zeros.
- **Per-draw diff, culling chain (interim, port2 vk12/vk13 against d12a frame 3099):** for
  9146291b, fc5e66f8 and 0452fc2d (the computes in front of mesh pipeline f607be37) the bindings
  match the D3D12 path in kind, format and size: maintainer words u4 (table offset), u5=0x20, u6=0x11,
  u7=0x26f1, u8=0x26f0; table s0 = 288 B SRV, 456 B SRV, a 1024x512 R32_FLOAT texture, a 2 MB
  R32_UINT UAV and the 32 KB raw UAV (the mesh records); bindless slots 32 (R8G8B8A8 texture), 17
  (the 182 MB buffer), 9969/9968 (raw buffers of 6.5 M / 13 M dwords). *Solid* (two runs, many
  ops). No binding difference, so the next candidate is the inputs' contents. The 1024x512 R32_FLOAT
  input (resource 0x5806d3f0) is 21.8 % non-zero with values 0..1 at mip 0 (vk13 census); the
  D3D12 side's values for it are not known yet. Tool: `VKB_WATCH_SHADER=<hash prefix>,...`
  (a05c3823) dumps an op's bindings in the trace frame; `d12a/cap/frame-<n>-ops.txt` is the D3D12
  side.
- Pipeline 6d7fe774 (the 0x101 address 0): the D3D12 path has "buffer None" at the same table
  dwords (s1+8, s1+32), so it reads 0 there too. Not a difference.

## 2026-11-26: the black world's cause: SRV descriptions read one word early

- **vkback read every SRV description's union from word 3; it starts at word 4.** *Solid* for the
  bug (the struct layout, victory-gpu reads the same words as `D3D12_SHADER_RESOURCE_VIEW_DESC`);
  fixed in greenfield/main 1db325b8 (`vkback/src/viewdesc.rs`, tests on trace words). The desc
  words are the raw 40-byte D3D12 structs. The SRV union holds a `UINT64` (`FirstElement`), so it
  starts on 8 bytes: word 3 is padding (0 in all 20,282 texture SRVs of the vk13 trace). The UAV
  union starts at word 2, which vkback had right. Effects:
  - every non-placed buffer SRV got a **length of 0** (`NumElements` read from `FirstElement`'s high
    word), and structured ones a stride equal to their element count (stride table 0x8000 instead
    of 64; visible in `vk13/watch.txt`);
  - texture SRVs viewed the wrong levels: the depth pyramid's own reads (`MostDetailedMip 3,
    MipLevels 1`, `[41, 4, 5768, 0, 3, 1, ...]`) viewed levels 0..2, so levels 4 and up were built
    from level 0;
  - SRVs and UAVs of buffers read the raw flag from the stride / counter-offset word, not `Flags`
    (word 8).
  - Placed buffer views were right already (their count at d[6]/d[7] is the same struct).
- How it was found: the culling A/B below showed the occlusion input matters; reading the
  pyramid's own descs (`[.., 0, 3, 1, ..]`) against the struct showed the off-by-one, and the
  buffer arm had the same one.
- **Decisive A/B (occlusion input forced to "nothing occluded")**: the culling computes
  fc5e66f8/0452fc2d compare `objectDepth >= min(pyramid texels)` (reversed Z, the pyramid
  2dc60219/82849f7a/9afd549c is a min reduction of the scene depth). Patching their SPIR-V in
  the run's shader cache so every pyramid fetch returns 0.0 (`port2/cull/patch_fetch.py`, run-dir
  only, no code switch) dropped the world from 30 fps (nothing drawn) to 1.8 fps (vk14): the
  culling then keeps work. *Solid* (one run, a large effect).
- **Result with the fix, unpatched shaders** (vk16, vk17): the opening cutscene is lit (sunset sky,
  lit terrain, depth of field; `port2/vk17/shot-2.png`, `port2/vk16/shot-1.png`), where it was an
  empty dark blue. The world runs at 1.5-1.8 fps, like the forced A/B. Gameplay ("Move around")
  not reached yet: runs are ended by memguard (MemAvailable under 3 GB) at the world switch about
  every second run.
- **Lesson:** the per-draw diff against the D3D12 path compared views by kind, format and size and
  found "no difference": it compared what vkback *thought* the views were. Diff the decoded
  ranges (offset, length, stride, mip range) that each side actually binds, not the descriptions.
- Seen on the way: vk14 (patched shaders) crashed in title code at rva 0x4e9b578 (read of 0) after
  2.5 world minutes: the w24/w27 crash (title fence object at 0xd00000000 overwritten). With more
  of the world running, some write still reaches the title's objects. Not chased. (What the
  object really is: title-crash.md.)
- Tool trap: `run.sh` needs an absolute run dir (`VKB_LIVE_SHOT=$D/shot` is resolved in the game's
  cwd; with `vk14` no shot or trace was taken).
- **vk17 trace frame with the fix (world +60 s, cutscene):** the 1280x720 R32_UINT visibility
  buffers are 100 % non-zero (0 % before), the 2560x1440 HDR target 100 % (max 671), the pyramid
  1024x512 54.8 % (21.8 % before). Mesh records 127 of 2,223 non-zero (36 of 2,151 before). The
  picture (`port2/vk17/shot-3.png`): lit sky and terrain, but the yard's buildings and characters
  are missing, a few stray triangles float in the sky. So lighting and terrain work now; most
  mesh geometry is still culled or broken. *Solid* (one trace, two shots). Next: per-draw diff of
  the decoded bindings (ranges, strides, mips) of the culling and of the stray-triangle mesh
  draws against d12a.
- **Decoder audit** (c6b98513): every D3D12 description vkback reads is now decoded through
  `#[repr(C)]` mirrors with compile-time size checks (`vkback/src/viewdesc.rs`: SRV, UAV, RTV, DSV,
  buffer SRV/UAV, sampler) or tested against them (`frame/src/d3d.rs`: index/vertex buffer views,
  resource description, barriers, copy locations, viewports). Wrong besides the SRV union: the
  heap sampler's anisotropy test (only 0x55, not 0x54 and the comparison/min-max forms), and
  `console_sampler` deviated from victory-gpu `sampler::Fields::host` (linear-mip anisotropy,
  unsanitized LODs/bias, raw address modes). Right already: UAV union and flags (word 8), RTV/DSV
  subresources, indirect records, command signature decoding, the pipeline state blob.
- **Null views kept the slot's previous descriptor** (c6460801): a buffer view of address 0 (null
  CBV) or over memory umem does not hold returned before writing the stride table or descriptor
  (vk18: a null CBV with stride entry 0x80000008). Now null, about 71,000 a run. vk19: mesh records
  242 of 2,100 non-zero (127 before), shadow targets 13-16 % (7 %). Shot `port2/vk19/shot-1.png`:
  the opening's out-of-focus fence. *Inconclusive* (one run each).
- **Decoded diff, culling table** (vk19 `watch.txt`, VKB_WATCH_SHADER now prints decoded views):
  288 B raw, 456 B structured (one element), the 1024x512 pyramid with all 10 mips, the 2 MB
  R32_UINT UAV and the 32 KB raw UAV: the same as d12a's listing. No difference left there.
- **(Premise wrong, see the correction above: `shadow::exact` refuses views not on 4 bytes.)**
  **Unaligned shader buffer views now get their own copy** (165ba67b), as victory-gpu's
  `shadow::exact`: the world's mesh shaders (f607be37) read 16-bit index data through table entry 4,
  a view at 0x14fd1dd2 (294,914 bytes, read as raw dwords through the raw twin), which vkback had
  nulled ("buffer view not on 4 bytes (null)"), so those meshes read index 0. vk20: building
  outlines appear, but drawn as a grid in which only one triangle of each quad shows (shots
  `port2/vk20/shots.png`). Still open. An A/B copying from the dword below the address
  (`VKB_EXACT_ALIGN_DOWN`, vk21, switch removed again) did not visibly change it. *Inconclusive*.
- Merged greenfield/main-cpu (ffc3c489): the world runs at about 6 fps in vk21 (1.5-1.8 before).
- **Not a stale cache** (1dc37cd7 keys the cache by the translator build now): the translate-dir in
  use (VIctory-gf build 20:49, fingerprint 59393fcbb55922bf) has the 9-bit corner fix 90a49250; a
  fresh translation of f607be37 is byte-identical to the cached one.
- **Mesh debug in the live trace frame** (VKB_MSDEBUG=<hash prefixes>, vk24/vk25): the primitive
  indices are sensible quads ([0,1,2],[2,3,0] ...), but every vertex of a group sat at one point
  (zero-area triangles). Copying the unaligned index view once per op instead of once per command
  buffer gave mesh b7a81f5b real triangles (1,748 of 4,096 with area, vk25): its data is written by
  compute passes of the same list. Mesh 9e3584ab still has all vertices on one point; the triangle
  grids in the shots remain. Open: what 9e3584ab's vertex fetch reads.
- vk25's first attempt lost the device (gfx ring timeout at present 1462); the retry ran clean.
  Not chased (one occurrence).
- **Unaligned unordered/constant views** (vk26, c.f. the commit after 4d1684e0): copies for every
  kind now, unordered ones written back byte-wise where changed. Measured: no unaligned unordered
  view occurs in a world trace; the only unaligned constants are the stale words at 0xd00000007.
  So "the vertex data comes from an unaligned UAV" is ruled out for mesh 9e3584ab, which still puts
  every vertex on one point (mesh debug). *Solid* for the census (one run).
- vk26 crashed in title code at rva 0x4e9b578 (the 0xd00000000 fence object read as 0) after about
  two world minutes, as vk14. No write-backs ran in vk26, so not from them. Not chased
  (title-crash.md).
- **Correction (2026-11-27, reference review, confirmed in code):** the own copies of unaligned
  views (165ba67b, 4d1684e0, 42404287) do NOT mirror the D3D12 path: victory-gpu `shadow::exact`
  returns None for an address not on 4 bytes (shadow.rs:5888), so the D3D12 path nulls such views
  (SRV descriptor/host.rs:3841, UAV :3963, CBV when gpu % 256 != 0) and copies only 4-aligned views
  that miss an element of the host copy. What f607be37 really reads at 0x14fd1dd2 on the D3D12 path
  (zeros, or a view bias 0x103 rounded down to 16 bytes) is to be taken from a RenderDoc capture
  of d12a, then mirrored; the copies and the unaligned UAV write-back go (rule 17).
  *Superseded 2026-11-27:* the copies stay, because the console reads those bytes; the D3D12
  path's nulling is a reference gap (d3d12-path-gaps.md; acf148c1 below).
- **Texture budget ruled out for 9e3584ab** (vk29, VKB_TEXTURE_ROOM=0: 0 refusals): its vertices
  still sit on one point. memguard ended vk29 at 927 MB available (no refusals means more VRAM/GTT).
- t255 view-address table (3355d3dc): mesh b7a81f5b drew 286,140 primitives with area in vk28
  (none before it in vk25's form). *Inconclusive* as to which of the day's fixes it needed.

## The title crash at rva 0x4e9b578 / 0x4e9b54a (c1-c10)

Moved to title-crash.md ("History", c1-c10), with the rest of that hunt.

## 2026-11-27: greenfield/geometry (port2 vk30-vk33)

- **Views not on 4 bytes: kept as copies, and now done properly** (acf148c1, 7fd701c0). The
  console reads them byte-exact, and the D3D12 path reads zeros there (d3d12-path-gaps.md). The
  per-op ring had three faults, all from the reference review:
  - with direct descriptors, the slot was repointed before every op, so earlier-recorded ops read
    a later op's not-yet-made copy;
  - the ring had no fence;
  - the slot-read dedupe meant only a list's first op asked for a copy.
  Now each view has a fixed home (`vkback/src/exact.rs`), freed on the timeline. It's copied at the
  first read in each sync epoch, and victory-gpu's `slot_dedupable` keeps such views' reads.
  vk31 (still once per op): 101,279 copies of the 288 KB index view in about three world minutes,
  0 write-backs. *Solid* for the mechanism. No visible change by itself.
- **What the world's mesh draws do in vk31's trace frame** (VKB_MSDEBUG; pipeline ids mapped to
  shaders through the trace's SetPipeline lines):
  - Most mesh draws write no vertex at all (f607be37 shadow passes: 0 in 90 of 91 draws).
    DispatchMesh records: 76 of 4,015 non-zero. So the culling still rejects nearly everything.
  - b7a81f5b writes 517,358 vertices, but 517,116 of them land outside the screen (NDC x
    -167..6, y -2.9..19.8, w 0.48..81).
  - 9e3584ab still puts every vertex of a draw on one point.
  - *Solid* (one trace).
- **The half-cell grid (maintainer shot 00:44) is rectangle lists drawn as triangles.** vkback expanded
  rectangles only for direct draws. victory-gpu gives every pipeline of topology type 19 a geometry
  stage that completes the rectangles (`rect_list_gs`, pipeline/host.rs), so indexed and indirect
  rectangles draw whole too. Ported in d996e8f7 and 9cd2b6f7.
  - **Lesson:** the first port keyed on 17, the draws' primitive topology, instead of 19, the
    pipeline's topology type. That's rule 9 again: the guard wasn't quoted. vk32 then drew all
    24,576 indirect rectangles of the trace through the fallback.
- vk32 crashed in title code at rva 0x4e9b578 (the 0xd00000000 fence object) after about 45 s
  of world. vk31 counted 0 write-backs, so the copies are unlikely to be the writer. Handed to
  the crash agent (title-crash.md).
- **vk33 (9cd2b6f7: rect geometry stage on topology type 19, homes copied per op):** no
  rectangle fell back. The half-cell grid is gone, the sunset sky and lit terrain draw cleanly
  (`port2/vk33/shot-2.png`), and the mesh fragments that showed as half quads in vk31 show whole.
  **Gameplay reached for the first time**: the "Move around / Move the camera" prompt shows
  (`vk33/shot-3.png`), though some of its glyphs are broken. The world ran 3.4 min at 5.2 fps
  with no crash. Buildings and characters are still missing: DispatchMesh records 64 of 3,741
  non-zero, so the culling still rejects nearly everything. That's the next lead, along with
  b7a81f5b's off-screen positions and 9e3584ab's collapsed vertices. *Inconclusive* (one run).

## The green Bink frames: writes through other views (2026-11-27, greenfield/fix-bink-green)

- The title writes the video planes through two other views of the same pages (title-0x600000000
  and 0xe58xxxxxx). vkback's guards covered only the texture's own blocks, so planes that weren't
  linear in place were never refreshed ("textures marked 0"). *Solid* (b3/b5/b6). Fix 6ff753d7
  (`live_protect` covers aliases as the D3D12 `protect()`/`cover()` does) is partial: b7 has no plain green frame, but colours are wrong and each plane was refilled only once.
  Details, the run setup and next steps: [bink.md](bink.md).
