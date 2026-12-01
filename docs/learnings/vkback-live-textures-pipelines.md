# vkback live: texture refresh, setup work, linear textures, pipelines

## Current state (2026-11-27)

- In place (live3-tex line, ported with live3 onto greenfield/main; not re-checked item by
  item): textures refresh only where the PE side
  reports writes; setup work batched into one command buffer; linear textures bound in place
  where one mapping covers them; placed-image memory suballocated (`arena.rs`); a texture
  budget and idle sweep mirroring the D3D12 path's `room` / `let_go_idle`; depth twins for
  depth textures' unordered views; pipelines on workers within a 500 ms frame budget, and
  (rect-wait d3e94f83, in greenfield/main) translations and the rect GS waited for within the
  same budget. *Since greenfield/overlay a69e2d0f:* with the compile hold (always on since 2026-11-30) the
  in-frame budget is 50 ms, and a frame that still lost draws to pipelines being made is held at
  its present with "Compiling shaders N/M" on screen (section "Compile hold" below).
- Pipelines create only the static samplers their shaders declare (2026-11-30, "Static samplers per
  pipeline" below).
- Writes through other views of a texture's pages: bink.md (guards cover and re-cover them).
- Open: world entry after a cold cache costs ~25 s at 1.5-3 fps (docs/TASKS.md); garbled textures on the new geometry (geometry.md round 4;
  texture agent, greenfield/textures).

Branch `greenfield/live3-tex` (on greenfield/live3 8640913b). Runs: `<scratch>/tex-r1` .. `tex-r6`,
VKB_MODE=2 (standalone), 100-150 s each.

## Texture refresh driven by reported writes (2026-11-26)

- **The blind refresh was most of the intro's CPU time.** *Solid.* Before: every texture filled
  from title memory was re-filled in turns at presents (64 MB budget), each turn one submit and an
  idle wait: "refreshed 24985 (52080 MB)" per 5 s window, "tex: refresh submit+wait" about
  140 ms and "one_shot submit+idle" about 130 ms per window (live3-l, vk.log).
- **Now the PE side pushes writes, vkback fills only what was written.** vkback names its texture
  ranges (`texwatch::GUARD_REQUESTS`, fetched by `OP_LIVE_GUARDS` at each batch); victory-gpu's
  watch guards their 64 KiB blocks and notes guard faults, `kernel_will_write`, remappings and
  DirectStorage writes through the pool window (`title_memory_written`). The notes go in front of
  the next batch as a `WRITTEN` event (vicrec kind 9). vkback matches by title address *and* by
  device address (umem `locate`), because a write through another view of the same pages (the
  pool window) has a different CPU address. Result in the intro (tex-r5, gtt):
  "refreshed 107 (2 MB)" for the whole 100 s run, no refresh line in the profile, 30 fps (the
  title's cap). *Inconclusive* (one run per placement).
- **Don't count a newly guarded range as written.** *Solid.* It closes a small race (a write
  between vkback's first fill and the guard going up), but the title places textures anew all
  the time during the intro, so every one was filled twice: tex-r3 spent 2.9-7.6 s per 5 s in
  "tex: refresh dirty" (24491 refills). Left as a documented shortcut in `watch::live_guard`.
- **Fill GTT textures on the GPU too.** *Solid.* With `UMEM_PLACE=gtt` the provider used to read
  and detile on the CPU (the hash path). The GPU detile is far cheaper; any umem texture now goes
  to the GPU fill (live.rs `provide`).
- Render targets, depth, UAV textures and copy destinations are not watched: the GPU writes them,
  and a fill from title memory would undo that (a CPU write elsewhere in the same 64 KiB block
  would trigger it).
- Physical-page writes on sections (no pool) are still not seen at the texture's address: only
  the pool window case is matched (by device address). With `VICTORY_UMEM_POOL=1` that is all.

## Setup work batched (2026-11-26)

- Image clears, uploads and GPU fills used one submit plus `vkQueueWaitIdle` each. They now go
  into one setup command buffer (full barrier between pieces and at the end) that is the first
  command buffer of the next batch's submit, or is submitted alone at a present; temporary
  buffers are freed when the timeline passes that serial. Barrier scopes extend across command
  buffers and submits on one queue, so the first barrier also orders the overwrite after earlier
  batches that sampled the old contents. *Solid* (no hang, no device lost in 6 runs).

## Linear textures in place (2026-11-26)

- Console linear = rows of 256 bytes, the same as RADV's linear row pitch for these formats
  (`vkGetImageSubresourceLayout` agreed in every checked case). A `LINEAR` VkImage bound to
  umem's VkDeviceMemory at the texture's offset needs no fill at all (`umem::memory_of`;
  until 2026-12-01 `PREINITIALIZED -> GENERAL`; since the opaque-fd export an external-family acquire,
  below).
- **Pool views are 64 KiB mappings each**: a 3840x2160 linear texture had only 64 KiB of "one
  mapping" behind it (188 refusals in tex-r3). `memory_of` now joins following mappings that
  continue in the same chunk.
- Counts (textures created, by console tiling, `textures watched` line): tex-r3 (gtt, intro, the
  title placing views anew constantly): linear 16459 (14795 in place), swizzled 12548, XOR 677.
  tex-r5 (gtt, 100 s): linear 189 (9 in place), swizzled 981, XOR 673. tex-r2 (vram, boot only):
  linear 35 (2 in place), swizzled 309, XOR 18. Most linear ones not in place have mips > 1
  or a block-compressed format. *Inconclusive*.
- Shortcut: an in-place image keeps the memory it was bound to; a remap of its pages is not
  followed.
- **Which external handle type an image over umem memory can have (RADV, Mesa 26.3.1, 2026-12-01).**
  *Solid* (probes in <scratch>/linear-inplace/probe, Mesa source, VVL). An image bound to exported memory
  must declare one of the memory's export types (VUID-vkBindImageMemory-memory-02728), and *every* export
  bit of the memory must be supported for the image's parameters
  (VUID-VkExportMemoryAllocateInfo-handleTypes-09860; VVL queries each bit). RADV offers DMA_BUF images
  only with `DRM_FORMAT_MODIFIER_EXT` tiling (radv_formats.c `get_external_image_format_properties`;
  LINEAR and OPTIMAL return FORMAT_NOT_SUPPORTED for every format), and every external image whose
  tiling is not LINEAR requires a dedicated allocation (radv_device.c; VUID-vkBindImageMemory-image-01445),
  modifier LINEAR included. So no image can be bound validly over a suballocated chunk that exports
  DMA_BUF; that is why PR 30's query failed for every linear texture (in place 0, issue #121). LINEAR +
  OPAQUE_FD is offered for every linear colour format checked, without a dedicated allocation, and
  RADV's opaque fd is the same amdgpu dma-buf (`/proc/self/fd` link `/dmabuf:`, mmap works). Since
  2026-12-01 (issue #121): umem exports OPAQUE_FD only (`umem::EXPORT`, windows and chunk buffers
  too; the fd checked to be a dma-buf per chunk, loud error otherwise). House validation run: in place
  12,556 of 20,995 again, VUID list unchanged; boat start 15,000 of 24,000; picture gates prison and boat pass;
  boat frame rate and texture-refresh GPU time unchanged (refresh is ~0.1-0.4 ms either way).
- An external image must start UNDEFINED (VUID-VkImageCreateInfo-pNext-01443). The in-place image is
  acquired from `VK_QUEUE_FAMILY_EXTERNAL` in GENERAL (clean under VVL; a HOST-stage barrier cannot
  carry a queue family transfer). No spec text found that promises this keeps the bytes of an image
  created over memory nobody released: it relies on RADV linear images having no metadata, so neither
  the acquire nor a transition does any work. Not checked per texture yet: a texcheck in-place pass
  (branch greenfield/linear-inplace, not merged) stopped the renderer when triggered (TASKS "In-place linear
  textures: contents check").
- DRM-modifier tiling with MUTABLE_FORMAT also needs a VkImageFormatListCreateInfo
  (VUID-VkImageCreateInfo-tiling-02353), and its subresource layout is queried with the
  MEMORY_PLANE_0 aspect.

## Pipelines off the submit thread (2026-11-26)

- Mirrors victory-gpu pipeline/make.rs: a first use queues the pipeline for workers
  (`VKB_PIPE_THREADS`, 3) and waits within a budget per frame (`VKB_PIPE_BUDGET_MS`, 500, the
  D3D12 path's half second); past it the draw is dropped ("being made"). The submit thread only
  does the SPIR-V lookup, the layout and the vertex input; `pipejob::Job` owns the rest. In the
  intro runs no draw was dropped (few new pipelines; the budget was never spent).
- `VkPipelineCache` at `~/.cache/victory/vkback/pipelines-<vendor>-<device>-<uuid>.bin`, saved
  every 30 s when pipelines were added (on a thread) and at drop. A run is usually killed, so the
  periodic save is the one that counts. RADV's own Mesa shader cache already makes repeat compiles
  cheap, so expect less from this than on the D3D12 path.

## Placement and our own CPU reads (2026-11-26)

- `umem::Memory::cpu_read_ok(addr, len, caller)` (vkback) and victory-hle `umem::cpu_read_ok`
  (PE, via `OP_CPU_READ_SLOW`) are the checked entry point: VRAM/GTT-WC reads are counted per
  caller with a WARN once per 5 s, "CPU read of VRAM: X MB by <caller>". First hit: tex-r1
  (before the live branch's RAM staging) logged "23.7 MB by dstorage zlib decode destination"
  in one 5 s window. *Solid.*
- **With `UMEM_PLACE=auto` + pool in VRAM the title stalls at the boot logo** (3 draws/frame
  for over 2 min, tex-r2), with `gtt` it reaches the intro in about 20 s (tex-r3, tex-r5). Not
  the guards (same build). Probably the title's own CPU reads of VRAM (memory-placement.md).
  *Inconclusive*.
- One gtt run (tex-r4) stopped presenting at present 60 with every fence reached and no GPU
  fault; the next identical run (tex-r5) did not. Not reproduced. *Inconclusive*.

## Round 2 (2026-11-26, tex-r7 .. tex-r9, gtt)

- **Event-driven refills can still swamp the renderer thread** when the title places thousands
  of textures anew (tex-r7/r8: "tex: refresh dirty" 3-11 s per 5 s, 15-25k marks). Three causes,
  all fixed: refills called the provider (layout build) again, pool textures were filled as one
  piece per 64 KiB mapping (runs split and uploaded per piece), and the loop had no bound. Now
  descriptions are kept, pieces that continue on the device are joined, and each call stops after
  `VKB_REFRESH_MS` (4 ms). tex-r9: 237 ms per 5 s, 48 calls. *Inconclusive* (one run).
- **The next bottleneck is placed-image creation in write_view**: tex-r9 17.8 s per 5 s for 2326
  creations (7.6 ms each; 0.6-1.6 ms in tex-r7/r8, a heavier phase). The title places views
  anew all the time; every one makes an image (and, if not in place, device memory and a fill).
  A cache of placed images by (address, description) that survives the view, or suballocated
  image memory, is the lever. *Inconclusive*.
- Early stops (the title stops presenting with every fence reached) happen on the live branch's
  own builds too (live3-n/o/p, views-a: 90-235 presents); tex-r4 (60) and tex-r6 (1) were such
  runs, tex-r5/r7/r9 with the same build were not. Not caused by the guards as far as one can
  tell from 4 of 6 good runs. *Inconclusive*.
- RADV on this GPU offers no D24_UNORM_S8_UINT (vulkaninfo lists D16_UNORM_S8_UINT and
  D32_SFLOAT_S8_UINT only): DXGI 44-47 map to D32_SFLOAT_S8_UINT. *Solid.*

## Round 3: placed-image creation (2026-11-26, tex-r10 .. tex-r17, gtt)

- **Allocations, not Vulkan objects, were the cost.** *Solid.* A dedicated `vkAllocateMemory` per
  image and a fresh staging buffer per fill each end in the kernel's amdgpu BO allocation
  (eu-stack, live agent); 7.6 ms per placed image in tex-r9. With image memory suballocated from
  256 MiB blocks (`arena.rs`) creation dropped to 0.2 ms (tex-r11); with the fill staging and
  split runs from persistent rings and the layout built once per description, the remaining cost
  was the provider's layout build (1.3 ms, now cached) and recording.
- **Placed textures must go when their memory holds another one.** *Solid.* They were kept for the
  run (tens of thousands of images, all device memory; the late slow phase showed the renderer in
  `ttm_global_swapout` and `vm_mmap_pgoff`). Mirroring the D3D12 host heap (a new texture over a
  placed one makes the old one's slots read nothing) retired 24,385 in tex-r17 and the run held
  30 fps for 2,000 presents; creation 0.06 ms each.
- `/proc/<tid>/wchan` sampling (`<scratch>/tex-wchan.sh`) works without root and without perf
  (not installed): it tells which kernel function a D-state renderer sits in.
- The setup flush at a present took a timeline serial the fence watcher never heard of, so a
  title signal after it waited forever (tex-r4/r6/r10 stopped at present 60/1/3). Cause and fix
  (b4c1b1a3): live-bridge.md, "Runs that stop presenting early". Lesson: every serial must reach
  the watcher; any submit that signals the timeline outside `submit` is a hang waiting to
  happen. *Solid.*

## Round 4: texture budget and idle sweep (2026-11-26, tex-r18, tex-r19, gtt)

- Superseding by overlap is not enough: world streaming places textures over new memory, so
  nothing overlaps (m1: 12,693 arena images, none retired). The D3D12 path's `room` and
  `let_go_idle` (slot-tracked, idle 2 s and 4 frames) now run in vkback: tex-r19 let go 3,755
  and kept the arena at 37 blocks (VRAM 10-11 of 15.3 GB) up to the world switch. *Inconclusive*.
- **GTT needs a line too.** With `UMEM_PLACE=gtt` the title's 11.7 GB (4.6 GB heaps + 7.1 GB
  pool) are GTT; GTT stood at 12.7 of 15.7 GB before the world, and past its budget the device was
  lost. *Solid* (two runs).
- At the world's first frames 1,310 pipelines were built in one 5 s window and VRAM rose 3.4 GB,
  GTT 4.2 GB with the texture arena unchanged, then device lost. Not textures; next suspects are
  the world's render targets (D3D12 keeps 3 GB for them), pipelines and GPU faults
  ("pipeline skipped (faults the GPU)" 9,320). *Inconclusive*.
- RADV's `VK_EXT_memory_budget` heap usage is probably device-wide, not per process (it comes
  from the kernel's VRAM/GTT usage query): another process's memory counts against the line.
  Not verified.

## Round 5 (2026-11-26, tex-r20 .. tex-r24, gtt)

- **The loop limit never reached vkback**: victory-shader reads VICTORY_SHADER_LOOP_LIMIT only
  with its `diagnostics` feature, which translate-dir lacked (loops ran to 2^20). With it (and the
  cache per limit), tex-r21..r24 had no gfx ring timeout in the kernel log; the last one was
  15:00:45, before the fix. *Inconclusive* (4 runs).
- **The memory headroom at the world switch is not enough with UMEM_PLACE=gtt.** The stock TTM
  limit is about 16 GB of GTT; umem holds 11.7 GB of it (4.6 GB heaps + 7.1 GB pool). vkback's
  textures stayed at the line (arena 39-41 blocks, about 10 GB of VRAM), but VRAM still filled
  (15.1-15.7 of 15.5 GB) and spilled into GTT (16.9 GB, over the limit): device lost in tex-r21
  and tex-r24, with CPU uploads 0 and umem unchanged. Placement is the lever, not kernel tuning:
  the title's GPU-only memory (kind 0x801 and the page pool, which the CPU does not read back:
  see the cpu_read_ok counters) in VRAM frees GTT; the demote-to-RAM branch frees the source pages
  of converted textures. *Solid* (two runs, same numbers).
- **Refusing table reads makes the world black.** The budget must only refuse textures picked by
  index (the Execute's resync slots), as the D3D12 path's heap_textures; a draw's table read is
  always served (fixed in ddad32c5). *Inconclusive* (not yet measured in the world).
- Bounded setup jobs (64 MB or 256 fills, one barrier per phase) did not change anything visible;
  hygiene.

## Round 6: depth twins (2026-11-26, tex-r25, gtt)

- Vulkan has no storage depth images and copies no depth aspect into a colour image directly: a
  depth texture's unordered views show a colour twin (R32_SFLOAT / R16_UNORM), copied
  depth -> buffer -> twin at a list's start and back before it closes (5fbc74a3). tex-r25 reached
  the world (13 five-second lines at 1-2.5 fps) with no device lost and no "without a twin"
  notes. *Inconclusive* (the twins' effect on the picture is not checked).
- An index slot refused for room comes back with every Execute; forgetting it in Live's slot
  cache at once made 3 million refusals and about 960,000 descriptor writes per 5 s. Retry only
  when the card goes back under its line. *Solid*.

## Cold cache: translations and the rect GS wait within the frame budget (greenfield/rect-wait d3e94f83, 2026-11-27)

- Before: a pipeline whose shaders were still translating, or whose rectangle geometry stage was being
  made, was dropped at once; only pipelines on the workers got the 500 ms per-frame budget (`wait_made`).
  victory-gpu translates and makes the rect GS inside the pipeline make its draw waits for
  (pipeline/host.rs:502-504, 756-763; pipeline/make.rs:281-293, 352-401, 433-490). Now vkback waits for
  both within the same `pipe_budget`, and a waited-for translation goes first in the translation queue.
- Cold-cache A/B on c51a0cb4 (<scratch>/rectwait a/b, fresh VKB_LIVE_DIR, warm lists kept):
  graphics ops dropped "shaders translating" 458,751 -> 32,591, compute 16,912 -> 3,215. Boot and
  loading screen: 110 drops -> 0, and the loading-screen shot is clean instead of green over the picture.
  The cost lands at world entry: about 25 s at 1.5-3 fps (600 ms/frame, the budget spent each frame;
  21 s of waits over 4,823 waits) against about 8 s at 7-12 fps before; world reached 76 s vs 72 s after start.
  Rect GS waits: 21 ms in total (10 waits); on a cold cache the translations are the gap, on a prewarmed
  one (port r1) the rect GS was.
- ~~Still open: the shot 22 s after start is green (an uncleared frame) in both runs.~~ *Superseded
  2026-11-27 (correctness agent):* not an uncleared target. rectwait a/b ran c51a0cb4, which predates
  the Bink fix f02dd14f (bink.md); 22 s after start is the intro video, and the shot (dark green, a dim
  publisher's logo) is the video's frozen chroma planes read as zeros (YUV with zero chroma is green).
  The same shot on 9fa32428 (correct/c2, `START_SHOT=22`) shows the intro in proper colours.

## Compile hold and the "Compiling shaders N/M" line (greenfield/overlay a69e2d0f, 2026-11-27)

- Maintainer request: no frames with missing draws while shaders compile; wait with feedback instead.
- Mechanism (pipewait.rs): `build_pipeline` adds every not-yet-built pipeline a draw or dispatch asks
  for to the *batch* and counts a "being made" drop. At the present (`pipelines_at_present` ->
  `hold_at_present`) a frame with drops is not shown: the renderer starts the batch's pipelines whose
  translations finished (`build_pipeline_inner(id, false)`, every 20 ms) and waits for the workers
  until all are made or failed, so they compile side by side; the next frame is complete. The batch
  clears when a frame is shown.
- The line: once the renderer has stalled on pipelines for 200 ms (in-frame waits, an inline make,
  the hold; the clock runs from the first wait since the last frame shown), every 100 ms a present of
  the held copy of the last shown frame with a CPU-rasterised panel (present/overlay.rs, 5x7 font,
  grey only) copied over it. Shorter stalls keep the last frame on screen (a hitch, no flashing panel).
- Why 50 ms in-frame (VKB_PIPE_BUDGET_MS default with the hold): in-frame waits are serial, one draw
  after the other; the hold makes all of the frame's pipelines in parallel. *Not measured yet.*
- Guard: a hold gives up after 20 s without any pipeline of the batch finishing (note "compile hold
  given up"), after the D3D12 popup's finding (06a07fa8) that a few pipelines never finish.
- Reference: the D3D12 path shows the count in a GDI popup (06a07fa8, linux/avatarmanz,
  crates/victory-gpu/src/overlay.rs) and still drops draws past half a second per frame; vkback holds
  the picture because it owns the present.
- Steady-state cost with the hold on: one window-sized clear + blit per shown frame into the held
  copy, a set insert per not-built pipeline. *Not measured yet.*
- Open (needs a GPU run): the cold-cache world entry with the hold (was ~25 s at 1.5-3 fps with the
  500 ms budget); whether the title tolerates presents held for seconds; the 5 s log line's
  "compile hold:" counters.

## Static samplers per pipeline (2026-11-30)

- `layout::with_samplers` made nine embedded immutable samplers and nine set-2 bindings whatever a
  pipeline's shaders declared, and `pipeline_layout` always filled nine slots; a pipeline with no
  static samplers still created nine `VkSampler`s. It now takes a slice and the caller passes the
  largest `static_samplers` count among its stages (`layout::sampler_slots`, capped at the shader
  interface's nine). A pipeline that declares none creates an empty set 2 and no sampler.
- *Solid*: unit test `layout::sampler_slot_tests::the_largest_stage_count_decides`; the house scene
  built 2,374 pipelines with no failure on the reference system (no frame-time claim; the item says
  the cost is unmeasured). A pipeline whose shaders declare more than its meta says would fail
  pipeline creation loudly; none did in that run.
