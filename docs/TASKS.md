# VKtory tasks

Open work for contributors, grouped by area. Each item has a goal, what is already known, and where to start.
Measurements and the reasoning behind them live in `docs/learnings/`; read the "Current state" section of the
topic file before you start. Every number below was measured on the reference system (AMD RX 9070 XT / RDNA4,
16 GB VRAM, Ryzen 7 5800X, 32 GB DDR4-3600 CL18 (2x16 GB), Mesa/RADV 26.3, Linux, KWin/Wayland via Xwayland, Proton 11), unless noted. Re-measure on
other hardware before you rely on one.

Ground rules that apply to every item:

- **The console is the reference.** A fix names the console mechanism it reproduces; a guess that only hides a
  symptom is not a fix.
- **Measure before you change, and after.** Single runs vary a lot (the same binary spans 42.7-51.5 ms a frame in
  one scene). Compare interleaved runs of each build, and judge by frame time, not by one thread's time.
- **Fail loudly.** A clamp, default, zero or skip of title data is either quoted console behaviour or a counted,
  logged error (see "Loud-fail counters" below). No silent fallbacks.
- **A bug item names the commit it was seen on** (`Seen on:`). Before working on it, retest on current main:
  a later fix may already have removed it.
- **Regressions first.** When picking the next item, one marked **Regression** (worked on an earlier commit, broken
  or slower now) comes before the older ones (AGENTS.md rule 37). The change that caused it is not reverted for
  that when it was correct; the regression is fixed forward.

---

## Current status (2026-11-30)

| Scene | fps | Frame time | Notes |
| --- | --- | --- | --- |
| Boat scene: world start with its cutscenes, every frame counted | **23.1** | mean 43.5 ms, p99 164 ms, max 382 ms | 2026-11-29, warm caches, one run; before the last change 20.9 fps, p50 34.3, p90 72.7, p99 194 ms |
| Prison cell scene, steady state after its cutscenes | **22-23** (one slow run 19.4) | mean 42.7-45.1 ms, p90 58-61 ms | 2026-11-29, three interleaved runs |
| House scene: free roam at the house/dock | 17.4-19.1 fps standing (2026-11-30 baseline) | | renderer CPU ~55 ms/frame (index slots ~19, draw recording ~10), GPU ~43 ms/frame; see "House scene: 30 fps" |

- How to reach and run each scene: `docs/SCENES.md`.
- Goal: a stable 30 fps (every frame at or under 33.3 ms). No scene is there yet. In the boat run, about two
  thirds of all frames were over 33.3 ms before the last change.
- Where a frame goes in the prison cell: the GPU is busy ~35 ms a present and the renderer thread is on the CPU
  ~33-34 ms a present, so both must drop to reach 30 fps. In the boat run the slowest frames are the present
  waiting for page remaps during streaming (up to ~200 ms), then renderer volume, then GPU (~30 ms a frame).
- Run-to-run spread is large: other boat runs on builds from the same day measured 20.9-25.7 fps.
- The old D3D12 path ran the same world at 62-68 ms a frame.
- VRAM peak is ~12.7-12.9 GB of 16 GB in both scenes; title memory is ~11 GB, of which ~3 GB is in VRAM.
- The prison cell numbers predate three later merges (flat title address model, arena blocks made ahead, distant
  shadow fix); it has not been re-measured since.

What renders correctly (judged against console footage and a picture gate in both scenes):

- The prison cell with ray-traced indirect light at the console's wave sizes, the ray-tracing structure builder on.
- The boat intro and cutscenes, including the shore and sea (indirect mesh dispatches fixed), the boat floating
  (shader-written textures copied back for the title's CPU), animated faces, hair, the glass jar and other dithered
  glass (helper-lane fix), the night close-up.
- Video playback (Bink), audio, saves (autosaves are written and load), free roam after the boat mission.
- Shader compilation never drops draws: a draw waits for its pipeline while a small overlay shows progress. With a
  warm shader store, compiles during play are rare (3-6 translations and ~12 pipelines a run).

Known visible issues:

- Car headlights show their glare but cast no light on the road (street lamps do).
- In long sessions (30+ minutes of mixed play) parts of the static world slowly turn black and stay black; a reload
  from a save made at that spot looks fine.
- LOD cross-fades draw both levels at every pixel (the title's per-pixel sample mask is ignored), so fades can
  look doubled or z-fight.
- Streaming dips and hitches while the world streams in, and seconds-long stalls now and then.
- Occasionally (about 1 in 5 boat test runs) the boat scene shows no world for a few frames, as if the mission
  failed and restarted.
- The first run after a translator change is slow: shaders are translated again on both sides (see "One
  translation" below).

Stability: no crash in a 45-minute play session on a build from 2026-11-29. A rare title crash and a rare GPU device
loss are open (see Stability).

---

## Performance

Goal: a stable 30 fps in every reference scene (`docs/SCENES.md`), every frame at or under 33.3 ms with warm caches. Frames that had
to translate or compile new shaders are exempt and reported separately.

### House scene: 30 fps
- **Goal:** every frame at or under 33.3 ms in the house scene (free roam), warm caches; steady state while standing
  plus every frame of a short walk counted.
- **Known (baseline 2026-11-30, standing, warm caches, 150 s):** 55.7 ms mean (p99 113), 99 % of frames over the line.
  Both walls are above 33.3 ms: renderer CPU ~55 ms a frame (index slot reads at Execute ~19 ms, draw/dispatch
  recording ~10, run_list ~7, slot reads in lists ~6) and GPU ~43 ms a frame. Frames get slower the longer the run
  goes (5-35 s: 52.4 ms, renderer 45.6; 100-150 s: 57.4 ms, renderer 54.8), mostly in the slot reads and recording.
- **Reference view: the city (maintainer 2026-11-30).** The first seconds of the house save look at the city; that is the
  hard case and the target, not the water view. Baseline, world 2-4 s: 77.8 ms (12.9 fps). Three walls run side by
  side and each must get under 33.3 ms:
  - renderer thread (vkback) 65 ms: index slot reads at Execute 25 ms, draw/dispatch recording 14.5, run_list +
    in-list slot reads ~15. Fix shape: reuse a slot's resolution across frames unless the title wrote it (today slots
    that are not views are resolved again every frame); shrink the work, threads alone did not help (prison30).
  - GPU 50 ms: per-pass split of the city view still missing (prison: RT/GI compute largest).
  - title thread ~50 ms CPU a frame, part of it ours (victory_gpu record, `slot_dedupable`, `SentSlots::send`):
    ours-vs-game split still missing.
- **Next steps, in order:** (1) one measuring run of the house city view: gpuprof armed for world 2-4 s
  (`VKB_FREC_ARM`), perf on the title thread; gives the GPU pass list and the title-thread split. (2) Up to three
  agents, one per wall: index slot reuse first (largest, best understood), then the GPU passes, then the
  title-thread recording.
- **Lead: the creep over time.** Find what grows while the player stands still (slot counts, tables, caches): it
  costs ~5 ms a frame over two minutes, and may be what the black-world report after long sessions is about. The "black world after long sessions" report came from this area.
  Also seen in normal play (2026-11-30, own save, three minutes of free roam): 18.9 -> 14.5 fps. Most of it is the
  scene (5.5k -> 7.5k draws a frame), but the cost per draw grew too: renderer 8.5 -> 10.7 ms and GPU 8.0 -> 9.1 ms
  per 1000 draws.
- **Measured (issue #222, step 1 done, 963df8e, RX 9070 XT, city view, 37 profiled frames):** GPU 34.2 ms a frame
  (40.0 with barriers and descriptor copies): geometry/screen 9.2, RT/GI compute 7.2, other compute 5.6, gbuffer 3.7,
  clears/copies 2.2, shadow maps 2.1, BVH build/sort 1.9, refit 0.5. No single pass dominates; the GPU alone is
  above 33.3 ms there, so 30 fps also needs GPU work, not only the CPU chain (#221).
- **Start:** `docs/SCENES.md`, `tools/frec/frames.py`, `docs/learnings/boat30.md` (method).

### Remaps during streaming: GPU binds
- **Goal:** the present no longer waits for page remaps in the streaming phase.
- **Known:** done so far: page-mapping copies into the title's GPU-only memory (no CPU access on the console) now
  bind only on the GPU, with no host mapping (host mmap calls per boat run 650k -> 296k, mapping work 22.5 -> 15.8 s).
  What is left is the GPU side: `vkQueueBindSparse` takes ~37 s summed over ~97k flushes (~0.38 ms each). Fewer,
  larger merged bind flushes are the next lever.
  **The 1% lows are these waits (Seen on: b129dd461 and the in-place fix 363e704d6, RX 9070 XT, boat start, 300 world
  s each):** the renderer was blocked on a deferred remap at presents for 12.4 s (main, longest 334 ms) and 10.5 s
  (fix, longest 217 ms); 8,452 and 8,960 remaps released, 7.8 and 7.1 ms each from release to done, longest 355 and
  534 ms (vk.log "deferred remaps released"). Shader compilation is not a cause there: the pipeline warm-up makes the
  whole store in ~2-3 s and the runs show 8 pipeline stalls in all. So the frame-time spikes come from remaps, and this
  task plus "Remap release behind the submission thread" are what removes them.
- **Measured (issue #205, d59b4f8, RX 9070 XT, 4K house walk, A B B A):** the existing bind merge sends ~3x fewer
  binds, saves ~2.4 s of `vkQueueBindSparse` per 110 s and halves the remap wait per slow frame (3.7-6.0 vs 9.8-10.2
  ms), with no change in mean fps (27.9 vs 28.0). `UMEM_LAZY_UNBIND=1` queues ~18 % fewer binds again but costs
  0.4-0.5 fps there. Bind count alone is not the limiter in that scene.
- **Start:** `greenfield/umem/src/` (binds, views), `crates/victory-hle/src/modules/xmem.rs`;
  `docs/learnings/boat30.md`, `docs/learnings/stream-spikes.md`.

### Remap release behind the submission thread
- **Goal:** a finished remap is released without waiting behind `vkQueueSubmit` and sparse-bind flushes.
- **Known:** reached-to-released p99 45.7 ms, max 181 ms, 12.8 s per boat run. Also: page-mapping copies on the
  streaming queue took up to 371 ms per call in an earlier run.
- **Start:** `greenfield/vkback/src/submit.rs`, `greenfield/umem/src/binds.rs`; `docs/learnings/boat30.md`
  ("Remap steps"), `docs/learnings/title-waits.md`.

### Renderer CPU: index slots
- **Goal:** cut the ~11-13 ms a present spent resolving descriptor index slots.
- **Known:** per present ~129k slot reads, ~84k slot-cache hits, ~33k writes, and ~11.5k slots that are "not a
  view", resolved again every frame because only resolved slots are cached. No single hot spot: `slot_reads`,
  slot cache `holds`, malloc, `decode_call`, umem lookups and `ViewTable::resolve` each take 3-7 %.
  **PR #116 (merged):** resolving borrows the table (`ViewTable::resolve_ref`, no `View` clones or `Vec`s), one
  cache lookup per slot (`Paged::slot_mut`), and the resource description parsed once: `slot_reads at Execute`
  8.64 -> 7.91 ms a frame and renderer CPU -1.2 ms a frame (A/B/B/A, RX 9070 XT). The "not a view" re-resolves
  are still open. **PR #143 (merged, 1befc31):** a flat table for the primary view heap, null and stride writes
  fused into one helper job, flat issue counters: `slot_reads at Execute` 12.9 -> 9.4 ms a frame (-27%), renderer
  CPU 38.1 -> 31.4 ms a frame, fps +10% (A/B/B/A, boat dock, RX 9070 XT, the contributor's runs on ab7b4e6). The
  "not a view" re-resolves (the fix shape below) are still open. **Streaming (Seen on: presentwait b1, boat start 300 s):** index slots at Execute 6.4 s and slot
  reads in lists 1.7 s of the frames over 50 ms. **Fix shape:** keep every slot's resolution, "not a view" included,
  until the title writes the slot (the heap sync and slot writes already say which slots changed), so an unchanged
  slot costs a lookup, not a resolve; same cache for the slot reads in lists.
- **Start:** `greenfield/vkback/src/live/slots.rs`, `greenfield/vkback/src/slotcache.rs`,
  `greenfield/vkback/src/slotwrite.rs`; `docs/learnings/prison30.md`, `docs/learnings/cpu-perf-1.md`.

### Renderer CPU: list execution and draw recording
- **Goal:** cut `run_list` (~16 ms a present in the prison cell: recording ~7.5 ms, in-list slot reads ~3.5 ms).
- **Known:** splitting work onto more threads alone has not raised fps three times; the frame is a serial chain
  (see below), so measure the whole chain.
- **Start:** `greenfield/vkback/src/live.rs`, `greenfield/vkback/src/listrec.rs`,
  `greenfield/vkback/src/live/liststage.rs`; `docs/learnings/perf-spikes.md`, `docs/learnings/vkback-live-cpu.md`.

### The serial frame chain
- **Goal:** explain and remove the ~8-9 ms per frame in the prison cell where neither the GPU nor the renderer is
  the limit (frame 43-45 ms vs GPU ~35 and renderer ~33 ms).
- **Known:** the title sends a frame within ~20 ms, the renderer then works without a gap, and the GPU starts late
  (GPU idle 7.9 ms a present: recording 2.7, handed over 1.7, not begun 2.8). The heap sync on the title's
  submitting thread: #127 (one pass, block stripes, one `SLOTS` event before Execute) took `sync_heaps` from
  ~11.0 to ~5.6 ms a frame (`making` 6.9 -> ~0.8 ms) and the boat start from 25.4 to 27.9 fps, time over 33.3 ms
  -46 % (A/B/B/A, RX 9070 XT). Sending early sync rounds as they are found is still open.
- **Measured (issue #221, 963df8e, RX 9070 XT, house walk):** in the 176 frames over 50 ms no label dominates:
  index-slot reads at Execute 7.3 ms per slow frame, present waiting for the remapper 5.7 ms (in 32 frames only),
  draw recording 4.1, run_list 3.7, list slot reads 2.1, fill prepare 2.0, detile 0.9. The chain has to shrink as a
  whole; `VKB_FILL_PARTIAL=0` alone removed ~1.2 ms of fill prepare without an fps change.
- **Start:** `crates/victory-gpu/src/descriptor/sync.rs`, `crates/victory-gpu/src/vklive.rs`,
  `greenfield/vkback/src/frec.rs`; `docs/learnings/cpu-perf-1.md`, `docs/learnings/prison30.md`.

### Texture refill loop
- **Goal:** bound texture refills so a faster title does not mean more refill work.
- **Known:** refill "fill prepare" took 75-84 ms in burst frames of the boat run and ~10 s over all slow frames;
  ~150 textures and 10-13 MB are refilled a present in the prison cell. Refills grew 3-10x whenever the title
  delivered frames faster. Part of the 11.0 s "texture fill prepare" in the boat start's frames over 50 ms
  (presentwait b1) is refills; see also "Texture fills on the GPU".
- **Start:** `greenfield/vkback/src/fill.rs`, `greenfield/vkback/src/refresh.rs`,
  `greenfield/vkback/src/texwatch.rs`; `docs/learnings/cpu-perf-1.md` ("The refill loop").

### Texture fills on the GPU
- **Goal:** filling a texture from title memory costs the renderer thread no more than recording a dispatch.
- **Known (Seen on: presentwait b1, d7e770388, RX 9070 XT, boat start 300 s):** in frames over 50 ms, "texture fill
  prepare" took 11.0 s of the renderer's 46.7 s busy time, the largest single item of the streaming stutter. Today
  the renderer thread prepares each fill on the CPU (detile, byte runs, staging) before the GPU copies it.
- **Idea:** the title's pages are GPU-visible through umem, so a compute shader can detile straight from title
  memory into the image; the CPU only records it. Builds on the console layouts in `frame::texture` (`tiling`); see
  also "Tiled textures without a copy" (no image at all) and "Texture refill loop" (fewer fills).
- **Start:** `greenfield/vkback/src/fill.rs`, `greenfield/frame/src/texture.rs`, `tools/frec/frames.py` (fill labels).

### Placed image creation in the streaming phase
- **Goal:** creating the title's placed textures during streaming costs the renderer thread no frame time.
- **Known (Seen on: presentwait b1, boat start 300 s):** placed image creation and `refresh_dirty` are among the top
  labels of the frames over 50 ms. Earlier work (image-create, 74614e012) cut the cost per image to ~48 us and
  creation per 45 s stream-in by 62 %; 700-1,250 new images can still come in one Execute.
- **Idea:** reuse images of the same description and size instead of creating new ones; create the rest on a
  helper thread ahead of the Execute that needs them (the slot stays as it is meanwhile, counted).
- **Measured (issue #226, 963df8e, house, 233 steady-state image batches):** placed image creation in `write_view`
  averages 1.1 ms a batch (p50 0.37, max 12.4); the Vulkan creation itself is ~0.03 ms an image, so the first fill,
  not `vkCreateImage`, is the larger half. Pooling images (#190) helps only that smaller half.
- **Start:** `greenfield/vkback/src/imgmake.rs`, `arena.rs`, `slotwrite.rs`; `docs/learnings/stream-spikes.md`.

### GPU time: ray tracing and GI compute
- **Goal:** GPU time per present well under 33 ms (prison cell now ~35 ms, boat ~30 ms).
- **Known:** prison cell, serialised: RT/GI compute 11.4 ms, other compute 7.5, geometry/screen 5.4, characters 5.2,
  BVH build 2.1, refit 0.9, shadows 1.9. Biggest families: `CS_RaytracingResolve` 2.0 ms in 1,262 dispatches,
  ray binning 1.7, screen-probe trace 1.2, gathers 0.7-0.9 each. Translation cost is the main suspect: the BVH
  builder and VBuffer walkers run 3-7x the console's instruction count (waterfall loops on by-address loads), and
  large RT programs spill 120-160 registers. An earlier experiment removed most builder loops with no GPU-time
  change, so measure each step on the card. RGP works on stock RADV now that the process has one Vulkan device
  (issue #35: RX 6800, Mesa 26.3.1, `MESA_VK_TRACE=rgp` + `MESA_VK_TRACE_TRIGGER`, per-instruction timing; how in
  `docs/learnings/gpu-time.md`); a full-frame capture on the reference card is still to take.
  Issue #35 (RDNA2 thread trace of the top walker, f22a76fc, hardware node test on): once the node test's ALU work is
  gone the walker waits on memory (s_waitcnt 68 % of its time), ~37 % on two dependent loads of instance-node data
  after the node test; direct addressing for those loads gained nothing (-0.07 ms). Seen on: 3a0b738 + patches.
  Issue #43 (reference card, Series S mode against Series X): the walker dispatches take about the same time at a
  quarter of the pixels, so their cost is per-wave latency, not the number of waves; resolution is no lever on this
  path. Seen on: 1da3463 (a contributor build with open PRs, not main).
  #9 also reports many tiny latency-bound compute dispatches (400-660 us each) on a 9070.
- **Start:** `crates/victory-shader/src/emit/lower.rs`, `greenfield/tools/xlcost/` (ranking tool),
  `greenfield/tools/gpuprof/`; `docs/learnings/gpu-time.md`, `docs/learnings/xlcost.md`, `docs/learnings/prison30.md`.

### Hardware BVH node test
- **Goal:** run the console's `image_bvh_intersect_ray` / `image_bvh64_intersect_ray` on the card's own
  instruction instead of emulating it in software, on stock RADV.
- **Known:** today `emit/intersect.rs` emulates the node test (formats in `bvh.rs`). SPIR-V has no inline assembly
  and no instruction for it; RADV already has the NIR intrinsic and ACO lowering (its own ray queries use them),
  so the missing piece is a narrow SPIR-V instruction mapped onto that intrinsic in `vtn_amd.c` (the `SPV_AMD_*`
  model, not generic inline assembly: the compiler must keep handling registers, scheduling and memory waits).
  lobomfz/VIctory-xmem ships such a patch inside its patched Mesa (commit "hw rt", mixed with its memory-alias
  extension); nobody has proposed it to Mesa. Unverified: whether RDNA4 runs the console's RDNA2 node format
  exactly (xmem runs it on a 9070 XT). Steps: (1) local experiment only: our translator against a Mesa with a
  minimal patch, ray-tracing passes timed against the software test on the card; (2) only if the win is large,
  write the extension cleanly (spec text, tests) and propose it upstream; players never need a patched Mesa.
  Step 1 on RDNA2 (issue #35, RX 6800, minimal Mesa and dxil-spirv patches): the execute holding the RT walkers
  14.8 -> 13.1-13.2 ms (-11 %, ~4-5 % of the GPU frame), no faults in 19 runs. Next: step 1 on the reference card
  (RDNA4) before step 2 is decided; it also answers whether RDNA4 runs the console's node format exactly.
  Seen on: 3a0b738 + patches. Same issue: two code-generation changes (ACO minimum waves for one walker,
  `ACO_DEBUG=nosched-ilp`) each hung the GPU on that build (a UTCL2 read fault past the title window, then a ring
  reset), which suggests a translated program reads a value the console leaves undefined, so its result depends on
  register allocation; not located.
- **Start:** `crates/victory-shader/src/emit/intersect.rs`, `crates/victory-shader/src/bvh.rs`, Mesa
  `src/compiler/spirv/vtn_amd.c`, `src/amd/compiler/` (bvh64_intersect_ray_amd); xmem `patches/mesa.patch`.

### Memory placement: VRAM vs GTT
- **Goal:** GPU-heavy title pages in VRAM without making CPU access slow, and one VRAM budget for title pages and
  our own images.
- **Known:** the title's write-combined heaps (~3 GB) now sit in VRAM (-6 ms GPU a present); the rest of title
  memory (~8.9 GB cached pool and heaps) is in GTT. Putting every pool chunk in VRAM made boot unusable, because the
  title and our HLE read it through cached views at load. Planned: GTT master plus VRAM replica for pages the CPU
  rarely reads. Outside measurements (issue #9, another fork on a 9070): the 192 MB `0x280` pool is read by the CPU
  every frame (moving it to VRAM cost 36 -> 8.5 fps there), so it stays in GTT with at most a replica; of the main
  pool 1,988 MB were never touched by the CPU and 4,248 MB were, which supports moving pages on first CPU touch. The same reporter then built GTT master + VRAM replica in their fork (issue #17, prison cell, 9070): GPU-only
  VRAM copies of pool pages the CPU never touched, the CPU keeps the RAM page, the card's view goes back to RAM on the
  first CPU access. +16-21 % at 1080p/1440p (34.9 -> 42.2 fps), about 3 ms a frame per GB moved, nothing at 4K (no VRAM
  left). Free VRAM is the limit: in the open world ~1.4 GB fit (+5-9 %), with tens of thousands of pages a minute going
  back because DirectStorage rewrites them. The untouched pages are scattered (no 64 MB block without a CPU-touched
  page), so the replica works per 64 KiB page. The ~4 % of returns whose RAM page had changed before their own write
  were most likely a race in their write hooks (they did not lock the page during the copy), not verified; they have
  since moved the idea into their residency as real moves (smaller gain than the copy). The image arena keeps
  1.7-2.2 GB free inside its blocks (largest free range 138-256 MB), and texture copies duplicate ~1.8 GB of title
  bytes. Giving that slack back: only whole emptied blocks free card memory (a half-empty block gives back nothing),
  so it needs compaction out of the sparsest blocks (issue #17, from a D3D12 fork's measurements).
- **Start:** `greenfield/umem/src/lib.rs`, `crates/victory-hle/src/modules/umem.rs` (`TITLE_VRAM_MAX`),
  `greenfield/vkback/src/arena.rs`, `greenfield/vkback/src/residency.rs`; `docs/learnings/memory-placement.md`,
  `docs/learnings/prison30.md`, `docs/learnings/vram-3.md`.

### Tiled textures without a copy (idea, to measure first)
- **Goal:** find out whether sampling the console's tiled textures where they lie (the detile done in the
  translated shader at each read) beats keeping a converted copy, and drop the copy if it does.
- **Known (Seen on: 63a18bf, RX 9070 XT, boat start):** umem lets the GPU read buffers where the game wrote them, but
  a tiled texture (85,681 swizzled and 684 XOR against 24,038 linear in one boat run) cannot be sampled in place:
  the card's own tiling differs and Vulkan cannot select the console's. vkback detiles each into a Vulkan image
  (2.6 GB of copies in that run) and keeps it current through the texture watch (1,045,250 writes reported, 632,107
  textures marked) and the texture refresh. Reading the console layout in the shader would remove the copy, the
  watch and the refresh, at the cost of slower sampling (no hardware filtering across tiles, address math per read).
  Not measured; no evidence yet that it pays.
- **Measured (issue #227, 963df8e, house city view, 142 frames over 50 ms):** fill prepare 1.25 ms, detile runs
  1.05 ms and source sweep 0.66 ms per slow frame. Still missing for the model: the per-sample cost of detiling in
  the shader instead.
- **Start:** `greenfield/frame/src/tiling.rs` (the layouts), `greenfield/vkback/src/fill.rs` (GPU detile), the
  texture watch (`watch.rs`); a first step is a cost model: texture-refresh GPU ms and watch CPU ms against an
  estimate of per-sample cost on one heavy pass.

### Seconds-long title stalls
- **Goal:** find what the title waits for when it delivers no frame for 0.3-2.6 s.
- **Known:** seen at 13-43 s and ~104 s into the boat run; the presenting thread is blocked, not busy (on the CPU
  18 ms of a 2,572 ms frame). Needs a stack dump of the presenting thread triggered when no title batch arrives for
  over 500 ms.
- **Not reproduced (issue #228, 963df8e, two 90 s boat runs on an RX 9070 XT):** no 0.3-2.6 s gap in frame
  delivery; the largest stall entries were 209-230 ms of renderer CPU wait per ~5 s window. Retest on the machine
  and save that showed them before closing.
- **Start:** `greenfield/vkback/src/frec.rs`, `greenfield/wine/vkback-unix/src/lib.rs` (ptrace permission for
  dumps); `docs/learnings/boat30.md`.

### umem's lib.rs holds six separable responsibilities
- **Goal:** each of umem's responsibilities in its own module (AGENTS.md rule 4: split by responsibility and coupling).
- **Known (rtinplace, 2026-12-01; its branch moves the chunk code to `chunk.rs`, lib.rs then 1,310 lines):** still in
  `umem/src/lib.rs`: (1) device setup (`Memory::new`, ~220 lines of extension/feature choice, the `has_*` queries);
  (2) the stale-unbind detector (`unbind_stale`, `retire_stale`, `check_sample`, `expire_stale`), which belongs with
  `binds.rs` (`UMEM_LAZY_UNBIND`); (3) block suballocation (`alloc_piece`, `free_piece`, `alloc_extents`, `can_grow`,
  budget); (4) title windows and mapping records (`window`, `insert_mapping`, `carve`, `set_runs_before`,
  `check_range`, `host_range`, `check_reach`); (5) the lock-free lookups (`gpu_address_of`, `memory_of`, `kinds_in`,
  `locate*`, `span_of`, `backing_of`, `committed_from`); (6) the warn sink and `slow_read`.
- **Start:** one commit per responsibility, moves only, tests green after each.

### Small items
- File polling for debug triggers runs on the renderer thread at every present (6-8 `stat` calls): move it to the
  screenshot request thread (`greenfield/vkback/src/live/present.rs`).
- Every pipeline gets nine embedded immutable samplers even when it declares fewer; cost unmeasured
  (`greenfield/vkback/src/layout.rs`).
- About 9 % of sparse binds go to a CPU-only pool window the GPU never reads (`docs/learnings/known-wrong.md`).

---

## Present pacing and frame delivery

### Vsync with full-screen VRR (implemented, in review)
- **Goal:** even frame delivery without tearing, and without the double-buffered snap from 30 to 20 or 15 fps.
- **Known:** the title asks for a 33.333 ms frame interval. On a 165 Hz display that is 5.5 refreshes a frame, so
  even perfect frames alternate 5 and 6 refreshes apart; on 60 Hz it is exactly 2. The pending change uses a FIFO
  swapchain with 4 images, presents from the submission thread (the title never waits for the display), and makes
  the title window borderless full screen so the compositor enables VRR. Windowed mode goes away with it.
- **Start:** `greenfield/vkback/src/present.rs`, `crates/victory-hle/src/modules/lifecycle.rs`;
  `docs/learnings/present.md`.

### Pacing on displays without VRR
- **Goal:** on fixed-refresh displays, pace on-time frames to the title's interval, while a late frame shows at the
  next refresh rather than the next interval boundary.
- **Known:** `VK_KHR_present_wait`, `present_id` and `VK_EXT_present_timing` are offered by RADV on the reference
  system. Not started.
- **Start:** `greenfield/vkback/src/present.rs`; `docs/learnings/present.md`.

### Native Wayland presentation
- **Goal:** present without depending on winex11.
- **Known:** vkback presents into the title's own Wine window through a child X window on its own xcb connection.
  Low priority.
- **Start:** `greenfield/vkback/src/present/`; `docs/learnings/present.md`.

---

## Parity and correctness

### Headlights cast no light
- **Goal:** car headlights light the road as street lamps do.
- **Known:** the lamp glare draws, so the light source exists; the projected or spot light contribution is missing.
  Not known whether it is a regression. Start with a capture of the bad frame, then look at spot/projected light
  passes.
- **Seen on:** a build from 2026-11-29, before VKtory's first public commit. Not rechecked since; PR #19 (draws
  without a render target) may have fixed it, so retest on current main first.
- **Start:** `docs/learnings/running-the-game.md` (captures), `greenfield/vkback/src/pixprobe.rs`.

### 8 GB cards: textures refused and refill thrash
- **Goal:** the title stays playable on 8 GB cards: what does not fit is evicted or placed elsewhere, never left empty
  (README "Supported hardware": changes that fit less memory are welcome, no separate low-memory design).
- **Known (issue #103, Seen on: f6ce4d0):** RX 6650 XT (RDNA2, 8 GB), Mesa 26.1.6, 3840x1600, Series X version.
  Character faces render black and interiors (the prison cell) almost black; an outdoor cutscene renders right.
  One 2-minute stats window: `texture refused (VRAM budget)` 110,651 (+2,415 that window), `texture title memory
  partly unmapped` 99,582, `texture refill put off: none of its memory is mapped` 93,384. Over the run the
  refreshed-texture total climbs to ~30 GB while fps falls from 30 to 5-7 (recording 15-88 ms a frame), and
  slots retried after a refusal reach 55k: textures are refused, refilled and refused again. Refused textures stay
  empty (black), which fits the faces and rooms. The same mechanism is a suspect for "Black world after long
  sessions" (whose Known already says to force it with a smaller VRAM budget): an 8 GB card may be its fastest repro.
  **Missing BCPack tables give the same look (issues #103/#106 comments, Seen on: f0929d9 on 5930321, RX 7900 XTX
  24 GB):** replaying one checkpoint with identical binaries and shader cache, `VICTORY_BCPACK_TABLES` pointing at
  a missing file made DirectStorage reject BCPack reads, and an early indoor cutscene's face and wall plus the wall
  around a window showed square-grained corruption; with the tables loaded both rendered cleanly. So on a retest of
  the 8 GB symptoms, first check that the tables loaded, then the refusal and mapping counters.
  **Second card (issue #106, Seen on: f104060):** RX 7600 XT (RDNA3, 8 GB), Ryzen 5 9600X, 1080p window, Series X:
  the world at 2-3 fps, 280-350 ms a frame recording and submitting lists (reference: ~33 ms) and 340-380 ms on the
  GPU at ~7,000 draws; the same refill counters (`refill put off: none of its memory is mapped` +50,851 a window,
  `partly unmapped` +52,255); blocky wrong-texture tiles, characters flashing white or black. At the first 3D frames
  the arena holds ~4.2 GB of images, 4.0 GB of them GPU-written: the same as on the reference card (prison30.md:
  ~4.0 GB, 1,189 images; the title's targets at its own resolution, not the window's), so not a leak, but half of
  an 8 GB card before any texture. Not known yet: whether the 300 ms of recording is waiting for memory (image
  memory or arena blocks waited for) or work.
  #111 (the GTT line no longer counts free arena-block bytes as used): **Rechecked on: 1325b2f (#103, RX 6650 XT):
  much better**, "a bit more than 50 %" of the cell's textures visible; `texture refused (VRAM budget)` stops
  growing (quiet in the window, 56,567 total). Still growing: `refill put off: none of its memory is mapped`
  (+2,047 a window) and `title memory partly unmapped` (+2,155): textures whose title memory the title streamed out,
  kept at their last fill or zero. That is the next part for 8 GB. #106 not rechecked yet.
  **Rechecked on: d1d6f39 (#103, RX 6650 XT, 150 s in):** refusals still quiet (48,210 total); `refill put off`
  +3,644 and `partly unmapped` +3,855 a window. VRAM 9,801/8,176 MB, GTT 12,414/13,674 MB (use/budget). The renderer
  waited 7.0 s of the 150 s at presents for deferred remaps (2,491 released, 17.9 ms each, longest 220 ms), and
  umem's mapping locks took 290 ms a 1.2 s window across threads (`umem/src/mapping.rs:261` 167 ms). The player saw
  fps drop from ~7 to ~5. That is a single look, inside the 4.2-7.5 fps spread of the 1325b2f run's own windows, so
  not shown to be a regression yet. #110 (one xmem view per page, more mappings) is the change in between to A/B.
- **Start:** `greenfield/vkback/src/slotwrite.rs` ("texture refused (VRAM budget)"), `greenfield/vkback/src/residency.rs`,
  `greenfield/vkback/src/arena.rs`; "Memory placement: VRAM vs GTT" above.

### Black world after long sessions
- **Goal:** the static world stays lit over hours of play.
- **Known:** the black areas grow over ~30 minutes of mixed play (cutscenes, day/night, location changes) and
  vanish after a reload, so it is state that goes bad, not a translation bug. Image arena size stays flat (no
  leak), but fragmentation grows (free space inside blocks 0.8 -> 2.0 GB). Suspects: texture lifetime bookkeeping
  (about 11 maps per texture, four different let-go sequences), GI/irradiance cache state, remaps. Try to force it
  early with a smaller VRAM budget (an 8 GB card shows black faces and rooms within minutes: "8 GB cards" above).
  **One cause fixed (#111):** the GTT line counted the free bytes inside GTT arena blocks as used; blocks are never
  freed, so once a new GTT block pushed usage past the line it stayed past, and every texture after that was refused
  (black) for the rest of the session. One player run before: 0 -> 1.4 million refusals; four runs after: none
  (`docs/learnings/tex-letgo.md`). Not shown to be the whole cause: next, a 30+ minute run on main after 1325b2f.
- **Start:** `greenfield/vkback/src/residency.rs`, `greenfield/vkback/src/srclife.rs`,
  `greenfield/vkback/src/placed.rs`; `docs/learnings/memory-timeline.md`, `docs/learnings/tex-letgo.md`.

### Per-pixel sample mask for LOD cross-fades
- **Goal:** implement the console's per-quad-pixel coverage mask (`OMSetSampleMaskX`, list slot 0x470).
- **Known:** called ~75 times a frame in the world, 30 % with non-trivial masks: complementary 2x2 dither pairs
  that cross-fade two LODs. Ignored today, so both LODs draw every pixel (double draw, z-fighting, extra GPU cost).
  A Vulkan sample mask is per sample, not per quad pixel; a masked pixel-shader variant that discards by quad bit is
  the likely route (early depth then needs care).
- **Start:** `crates/victory-gpu/src/list.rs` (ignored method), `greenfield/vkback/src/pipestate.rs`,
  `crates/victory-shader/src/emit/`.

### The Series S version at parity
- **Goal:** the title's Series S version (`--console series-s`) runs as on a real Series S, as the Series X version
  runs as on a Series X (AGENTS.md "Goal", maintainer 2026-12-01).
- **Known:** the launcher passes `--console series-s` through to the title (victory-hle `xgame.rs`), but
  `tools/play.sh` selects it with `VKTORY_CONSOLE=series-s` since PR #74 (the run folder's `console.txt` says
  which version ran); no reference scene, screenshot set or validation run covers it here yet; every run and measurement of ours so far is the Series X version. A contributor's
  Series S validation run (issue #67) found one error the Series X version does not show (07033, fixed by PR #69). Issue #43 measured Series S
  mode on the reference card: the geometry passes scale with its lower resolution, the RT/GI walkers do not.
- **Next:** the standard scenes, the validation run
  and loud summary in Series S mode, and a list of what differs from the Series S console.
- **Start:** `crates/victory-hle/src/modules/xgame.rs`, `tools/play.sh`, `docs/SCENES.md`.

### Ray tracing and GI parity
- **Goal:** the ray-traced lighting matches the console.
- **Known:** the structure builder now gets valid headers and the prison cell is lit with directional bounce light.
  Open: a structure checker for box and child pointers (headers are checked), whether streamed structures are ever
  unpacked twice, and whether unbound pages in the title window should read as zero nodes (deliberate, not proven
  against the console). A side-by-side with console footage of the cell lighting is still to do.
- **Start:** `greenfield/vkback/src/rtcheck.rs`, `crates/victory-shader/src/bvh.rs`;
  `docs/learnings/wave-scan.md`, `docs/learnings/gi-chain.md`, `docs/learnings/instance-node.md`.

### Vulkan validation errors
- **Goal:** the house scene runs under the Khronos validation layer with no errors, so the validation run
  (AGENTS.md "validation run") can demand zero instead of "nothing new".
- **Known:** first baseline on 2026-11-30 (house, 52 world s; core checks, thread safety and shader checks, errors
  only): 28 distinct errors (most fixed since by PRs #18-#28; what is left is listed). RADV accepts all of them today, which is why nothing looked wrong. Until each is fixed
  it stays on this list, and the validation run accepts only the errors listed here. Remove a line with its fix.
  - Descriptor limits: every stage counts 12,910,592 resources against `maxPerStageResources` 8,388,606
    (`VkGraphicsPipelineCreateInfo-layout-01688`, `VkComputePipelineCreateInfo-layout-01687`,
    `VkRayTracingPipelineCreateInfoKHR-layout-03428`); owner "Descriptor heap as one array, not seven typed ones".
  - A 128 GiB buffer; the device maximum is 4 GiB (`VkBufferCreateInfo-size-06409`). Splitting the window into
    2 GiB sparse buffers at contiguous capture addresses works mechanically (one bias), but a title storage view of
    2 GiB + 64 KiB starts at a segment boundary and crosses the seam (`VkDescriptorAddressInfoEXT-range-08045`,
    `VkDeviceAddress-size-11364` with `WIN_SHIFT = 31`), so views must be splittable too; the split alone is not a
    fix (issue #58).
  - A colour attachment whose view format differs from the pipeline's (`B10G11R11_UFLOAT` view, `A2B10G10R10_UNORM`
    pipeline: `vkCmdDraw-dynamicRenderingUnusedAttachments-08910`), issue #37. Seen on: 73ee0ab (RX 6800 XT, not the
    house scene).
- **Start:** the validation run in `docs/tools.md` ("Vulkan validation run"); `greenfield/vkback/src/dev.rs`
  (device features), `greenfield/vkback/src/layout.rs`, `greenfield/vkback/src/present.rs`.

### Pipeline and view state gaps
- **Goal:** apply every pipeline and view state the title sets, or count it loudly.
- **Known:** an audit listed state the old D3D12 path applied that vkback did not: depth bounds, alpha to coverage,
  primitive restart, fragment shader interlock (ROVs), viewports beyond the first, stencil-aspect views, component
  swizzles (A8, X8), integer-correct clears. Some were ported and are not used in the reference scenes; check each
  row's current state before starting.
- **Start:** `docs/learnings/parity.md` ("Ranked gaps"), `greenfield/vkback/src/pipestate.rs`,
  `greenfield/vkback/src/viewdesc.rs`.

### Descriptor heap as one array, not seven typed ones
- **Goal:** the title's descriptor heap maps to Vulkan the way the console has it: one array whose slots hold any
  kind of view, within the device's `maxPerStageResources` (8,388,606).
- **Known:** the console's heap is plain memory (slot × 32 bytes) with no declared size and no types. Vulkan arrays are
  typed and sized in the layout, so vkback declares one array per descriptor type (set 0, bindings 0-6), each
  `heap_slots` long (1,245,184, the count the title passes to `CreateDescriptorHeap`), plus the raw twins on
  bindings 4/5. Every slot is reserved once per type although it holds one view at a time: 12,910,592 descriptors per
  stage after PR #34, 54 % over the limit (the per-stage validation errors in "Vulkan validation errors"). RADV accepts
  it today; another driver may refuse the pipelines. The layout is made at startup, before the title creates its
  heap, so `heap_slots` is a constant checked against the title's count.
- **Options:** `VK_EXT_mutable_descriptor_type` (one array of mutable descriptors, as vkd3d-proton does), or
  `VK_EXT_descriptor_heap` (D3D12-style heaps without typed arrays or a declared size, the closer match to the
  console). RADV on the reference system offers both. Check what each needs from victory-shader's descriptor
  addressing and the raw twins before choosing; the change touches every translated shader (TRANSLATOR_VERSION bump,
  whole-store diff).
- **Renderer cost** (issue #44, reference card, standing in the world): slot reads at Execute ~12 ms of the
  renderer's ~37 ms a present; the ~170k slots the title rewrites a frame also cost ~13 ms on the title's submitting
  thread (victory-gpu `sync_heaps`) before vkback sees them. One array takes out both halves. Seen on: 1da3463
  (a contributor build with open PRs, not main).
- **Feasibility (issue #57, a contributor's pass on the reference card):** RADV accepts set 0 as one mutable binding
  of `heap_slots + RAW_TWIN` = 3,342,336 with all seven types in its list: stride 32 bytes, layout 106,954,752 bytes,
  ~3.34M per stage, under the limit (probe in PR #68). The backend half (extension, feature, one binding, 32-byte
  records) is easy. **The blocker is the translator:** dxil-spirv makes one bindless `OpVariable` per (kind, format,
  descriptor type) at the binding dxil-probe's remapper gives it (`greenfield/vkback/tools/probe.cpp`, `B_SAMPLED=0 ..
  B_UBO=6`), and differently typed variables on one binding are not allowed in SPIR-V. So the port needs either
  (1) one bindless variable of raw 32-byte records with the shader reading the type (a lowering change in our
  dxil-probe / dxil-spirv path), or (2) a raw-device-address descriptor scheme without those variables, or
  `VK_EXT_descriptor_heap`. But vkd3d-proton (`libs/vkd3d/state.c` ~8168-8195) puts SRV, UAV, buffer, image and
  usually CBV views into **one** `VK_DESCRIPTOR_TYPE_MUTABLE_EXT` binding with shaders from the same dxil-spirv:
  differently typed variables on one set/binding are valid descriptor aliasing in Vulkan when each statically used
  one matches the binding's (mutable) type list. If that holds here, the port needs only the remapper's binding
  constants pointed at the one binding, not a lowering change; proof first: one shader with two aliased types under
  validation. **Proof done (issue #57 comment, PR #68 tests):** a sampled image and a storage buffer on one
  `MUTABLE` binding pass `spirv-val --target-env vulkan1.3` and pipeline creation under validation with an empty
  log, so aliasing holds on RADV + dxil-spirv and the translator is no longer a blocker: the port is the remapper's
  binding constants plus the backend.
  **Runtime facts (issue #57, `vk-mutprobe` on the reference card):** a mutable slot holds one descriptor at its
  start (ACO loads the 32-byte slot once); within a family every op works on one descriptor (an image descriptor
  serves sampled and storage, a buffer descriptor serves texel, raw SSBO and UBO), but reading an image descriptor
  through a buffer op or the reverse, or a half-written slot, **faults the GPU** (twice), where the console reads
  defined garbage. So a strict one array risks device loss on any kind mismatch and can hold only one family's null.
  Proposed shape: two mutable family bindings as vkd3d-proton's `VKD3D_BINDLESS_MUTABLE_TYPE_SPLIT_RAW_TYPED`
  (`state.c` ~8174-8203): images at `heap_slots`, buffers (both texel types, SSBO, UBO) at `heap_slots + RAW_TWIN`;
  4,589,577 per stage (01688/01687/03428 go), set 0 89 MiB, 3 write positions instead of 9, nulls per family.
  Open before a game run: structured reads of a non-R32 texel-form descriptor.
  **Decided (maintainer, 2026-12-01): two mutable families now (PR #68's shape); `VK_EXT_descriptor_heap` later,
  with the new shader translator, as an optional path with the two families kept as the fallback (AGENTS.md
  "optional device feature" rule).** One strict array (a cross-family read faults the GPU) and raw records or
  addresses (a lowering change in every shader) are not taken now. RADV 26.3 offers `VK_EXT_descriptor_heap` unless
  `RADV_DEBUG=noheap`.
- **Design notes:** issue #57 has a checklist (one mutable binding of `heap_slots + RAW_TWIN`, the translator's
  binding constants, `maxMutableDescriptorSize`, null records per type, `SlotMasks`, translator version + store diff).
- **Seen on:** a535d5c (validation run of PR #34).
- **Start:** `greenfield/vkback/src/layout.rs`, `desc_counts` (`lib.rs`), `descjob.rs`; vkd3d-proton's
  mutable-descriptor setup (`device.c`, `resource.c`).

### Title page remaps wait for renderer lag (holdfrees settle)
- **Goal:** title frees and page remaps that held GPU work still depends on take effect only after that work, without
  making the title wait for the renderer's ordinary lag.
- **Known (2026-12-01, branch greenfield/holdfrees b340e1f94, not public yet; the maintainer exports it on request):**
  title frees and remaps take a stream position P and wait until a watermark W (everything below W recorded) passes
  it. House validation run: "root view over memory that is not committed" 0 (70 with the present hold alone), no new
  VUIDs. Boat A/B 300 s (main vs branch): renderer blocked on remaps at presents 11.0/10.5 s -> 0, p99 134/127 ->
  121/113 ms, but the title's own remap threads waited 42 s per run (2,400 waits, longest 0.5 s; title:io in long
  frames 0.8/1.7 -> 6.4/5.1 s) and a prison load ran late. The title made no VirtualFree-type frees in any run: all
  of the effect is page remaps over held streaming work.
- **Decided:** W counts only held queue fronts (work held behind a remap or an unmet wait submitted before P), not
  plain renderer lag: unrecorded events are already ordered against remaps by maporder.
- **Acceptance:** maporder's "applied ahead of their queue position" and "reads of pages mapped from the future" at
  main's level (boat A/B); "root view over memory that is not committed" 0 (house validation run); title:io in long
  frames near main's; prison and boat picture gates pass at their points.

### A present runs what every queue holds
- **Goal:** a present runs only its own queue's held work and what that depends on; other queues keep their waits
  and page-mapping copies across the present, as on the console (a present does not flush other queues or break
  their waits).
- **Known (Seen on: 7725a6bde):** `Call::Present` calls `release(true)` (vkback `live.rs`, mirrored from victory-gpu
  `queue::release_held(forces())`, "a wait is not kept across frames", a PC shortcut): every held part runs whether
  its value wait is met ("a wait for a memory value was not met at a present: queue {q} runs on"), every held fence
  `Wait` is passed whatever the fence's value, and the renderer blocks on every released remap (`maporder::wait_done`,
  "renderer blocked on one at a present"). Unmet value waits passed at presents: 0 in every run checked (stats line
  "waits passed unmet at a present"); fence waits passed unmet were not counted. Fork hint: trustno1 5bcfa84c6 ("keep
  another queue's wait across one present").
  **Measured (presentwait, boat 300 s):** the renderer was blocked 9.3-10.5 s per run on remaps at presents, 0 ms of
  it on a queue the present depended on (all presents on 0x75a700, all remaps on the streaming queue 0x1506c9b0);
  unmet waits run at presents 0 fence / 0 value.
  **Tried, parked (2026-12-01):** branch `greenfield/presentwait`: da0fddc3c (a present runs only its own queue's
  held work and what that depends on, `live/held.rs` `present_needs`), d7e770388 (remaps waited for only when the
  frame depends on the queue), 95be44084 (1 s safety net counted only while the renderer has caught up). Blocked at
  presents went to 0, but fps barely moved (long frames 712 -> 581, fps +0.2; the long frames are renderer CPU in
  streaming), and the house validation run (95be44084) logged a new loud kind, **"root view over memory that is not
  committed"** (70 hits at present 970, right after a remap held the streaming queue for 379 ms under the validation
  layer; no other run in 4 days has it). *Inferred:* the flush was also a brake on the title: main's present block
  kept the title within about one present of the held work; without it the title runs ahead and frees memory that
  held streaming work still names (on the console a remap is a page-table update, so that work is long done).
  Ways on: (a) faster remaps (TASKS "Remaps during streaming: GPU binds", "Remap release behind the submission
  thread"), so held spans are short; (b) **the structural route:** title frees and decommits (and object destroys)
  held back in stream order until the held work submitted before them has run; (c) a bound of one present
  (heuristic, trustno1-style). The hold change waits on (a) or (b). Learnings for it: branch
  `greenfield/learnings-presentwait` (present-holds.md, parity row), applied when it merges.
- **Start:** `greenfield/vkback/src/live.rs` (`release`, `remap_front`), `maporder.rs`; the branch above;
  `<scratch>/presentwait/` (runs, `tools/longframes-held.py`).

### Descriptors read at record time
- **Goal:** answer whether snapshotting descriptor words when a list is recorded differs from the console, whose
  GPU reads them from memory at execution.
- **Known:** a title that rewrites a descriptor after recording but before execution would see a difference. Not
  checked whether this happens.
- **Start:** `crates/victory-gpu/src/descriptor/`, `greenfield/vkback/src/descjob.rs`.

### Group barriers are decoded by hand-counted offsets and lose their Flags
- **Goal:** `frame::d3d::GroupBarrier::parse` decodes each barrier from the recorded layout by named fields (rule 7),
  every word kept, so the renderer sees what the title asked for.
- **Known (Seen on: 816f48b23, rtinplace 2026-12-01, code read):** the parser reads by hand-counted offsets and drops
  the barrier's Flags word. Render targets in place need it: an enhanced texture barrier's flags (e.g. discard) decide
  whether the first use after another target is an UNDEFINED transition (vkd3d-proton command.c). Today
  `barrier_groups` only sets `need_barrier`.
- **Start:** `greenfield/frame/src/d3d.rs` (`GroupBarrier::parse`), the recorder's layout for the call; then
  `vkback/src/lib.rs` `barrier_groups`.

### Destroy order
- **Goal:** no list reads a slot naming a resource vkback already destroyed.
- **Known:** 1-2 hits a run (one destroyed 38 ms earlier in the same frame). Either stale table entries the shaders
  never sample, or a destroy applied ahead of an earlier-recorded list.
- **Start:** `greenfield/vkback/src/lib.rs` (object destruction), `crates/victory-gpu/src/maporder.rs`.

### Null views read an unfilled image
- **Goal:** a null SRV/UAV (resource 0) reads 0, through the robustness2 null descriptor like every other empty slot.
- **Known:** `slotwrite.rs:421` calls `null_view` (`imgview.rs:42`), which makes a 1x1 image per view dimension
  with no fill, so what it reads is not proven to be 0; the same function writes null descriptors
  (`write_null_slot`) for every other "nothing there" case, and the device has `nullDescriptor`. Check the old
  D3D12 path's null-view handling first (rule 8), then `resource == 0` -> `write_null_slot`; delete `null_view`
  and its `nulls` cache.
  **Same question for placed views with no address (issue #123, Seen on: cab86d1):** `frame::texture` gives them
  `Source::None` ("texture without contents (no address (null placed view) and not in host.bin)", ~400-450 a run,
  constant after load) and vkback makes the image without a fill, so a draw sampling one reads whatever the arena
  memory held. Find whether any draw samples them, and what the console reads at address 0; then the same null
  descriptor, or a loud failure if it can't happen on the console. The XOR render targets and depth in the same
  list ("texture without contents (render target or depth in an XOR swizzle mode)", ~690 a run) are host-rendered
  (`docs/learnings/xor-swizzle.md`): fine only if no draw reads one before its first GPU write; check that too
  (on the console such a read sees the title memory's bytes, here an unfilled image).
- **Start:** `greenfield/vkback/src/slotwrite.rs`, `greenfield/vkback/src/imgview.rs`,
  `greenfield/frame/src/texture.rs` (`Source::None`), `greenfield/vkback/src/fill.rs`.

### Depth finer than the console where D16_UNORM_S8_UINT is missing (ultra-low priority)
- **Goal:** depth (and the depth twin's UAV values) quantised as the console's 16 bits on devices without
  `D16_UNORM_S8_UINT` (NVIDIA), or a measured reason it does not matter.
- **Known (issue #210, PR #170):** the stand-in `D32_SFLOAT_S8_UINT` keeps the bias unit, but depth tests and reads see
  finer values, and the tiled-lighting target's twin becomes R32_SFLOAT instead of R16_UNORM, so values written
  through its UAV are not quantised either. NVIDIA only; AMD has the format. Ultra-low priority (maintainer 2026-12-02): more
  precise than the console, never a merge blocker.
- **Start:** `greenfield/vkback/src/fmt.rs`, `twin.rs`.

### Silent defaults for title values
- **Goal:** a title value outside D3D12's set fails loudly (rule 32) instead of becoming a default.
- **Done (#82):** unknown blend factor, blend op, sampler address mode and copy footprint format now count a rule-32
  error (D3D12's ADD and CLAMP are explicit arms).
- **Known (left):** `pipestate.rs` clamps the render-target count to 8 silently (`pipejob.rs` indexes past it; use
  `beyond_d3d12` where the description is decoded). The extra words of the ListResetX, CopyResourceX and
  CopyTextureRegionX records are ignored (`live.rs`, "not decoded yet"): decode them or show they carry nothing.
- **Start:** the sites above.

### CopyResource onto itself
- **Goal:** find out why the title calls CopyResource with the same resource as source and destination
  (D3D12 requires two different resources; vkback skips it, the console's result, and reports it loudly:
  "CopyResource onto itself (skipped: the result is unchanged bytes)").
- **Known:** seen in a contributor's validation run (`VUID-vkCmdCopyImage-pRegions-00124` before PR #24), and in
  player runs on the RX 6650 XT (issue #103 on d1d6f39: 19 in 150 s; issue #75 on a2a073a, Series X: 14), not yet
  in ours. The picture does not depend on it: the bytes stay as they were.
- **First:** check our side before calling it a title bug: the HLE decoding of the console call's arguments (which
  registers or stack slots hold destination and source; does the console form take extra arguments?) and that both
  ids are the title's resource objects. Only if the decoding is right, look at the title's caller.
- **Start:** `greenfield/vkback/src/live.rs` (`Call::CopyResource`), the HLE side that records the call,
  `greenfield/vkback/src/lib.rs` `copy_resource`.

### Newly made images show empty for a frame
- **Goal:** an image or buffer the title creates is visible to the next draw that uses it, as on the console: no
  slot left null for frames and written again later.
- **Known:** the stats line counts "slot of an image made while batches sent before it ran: null until they ran
  (victory-gpu show_new_later)": a new image's slot stays null until earlier GPU work has run, about 2,600 times
  in 3 s while playing. In play on 2026-12-01, objects popped in or went black for what felt like one frame and
  were fine again; this is the candidate, not proven (the F9 mark came seconds later). First: F9 or a capture at
  the moment it happens, then match the null slots to the objects.
  **The other slots left null and retried (issue #122, Seen on: cab86d1, house walk):** "slot left null for a cause
  that can pass (written again later)" 1,634 and "slot written at a retry (what it lacked is there now)" 113 in one
  window. Their causes (`slotwrite::Exit::Retry`): a buffer view of a buffer whose creation vkback has not seen
  yet, a placed image or sampler whose creation failed, a texture copy let go because its source went
  (`lazy_source_gone`). Each reads null where the console reads the resource. Count them by cause first (the note
  does not say which), then fix the cause (event order, the failed creation, the let-go copy) instead of the retry.
- **Start:** `crates/victory-gpu` (`show_new_later`), `greenfield/vkback/src/slotwrite.rs` (`Exit::Retry`, `slot_exit`),
  `greenfield/vkback/src/arena.rs` (`hold_new`, `take_retry_slots`).

### Loud-fail counters
- **Goal:** every clamp, default, zero or skip of title data is either quoted console behaviour or a counted error.
- **Known:** an inventory of ~330 sites exists; ~90 now report through one sink, and `VKB_STRICT=1` aborts on the
  first error with a stack. Next: run both reference scenes under strict mode, rank what fires, fix the causes.
  `XMemGetWorkingSetStatistics` is suspected to over-report the title's usage ~2x, which could change the title's
  own streaming or LOD choices.
- **Errors that fire today** (a normal play run, prison save, 2026-11-30; each needs its cause found and fixed, or
  shown to be what the console does and turned into a note):
  - "buffer view not on 4 bytes over no title memory (null)": 16 logged. Views at addresses in pages the title
    never mapped, or mapped a minute later (words with a zeroed low dword).
  - "buffer view not on 4 bytes past its title memory (tail reads 0)": 4 logged. An unaligned view whose tail runs
    past the title memory it starts in; cause not looked at yet.
  - "buffer view of an unknown buffer": 2 logged. A view of a buffer the renderer has no record of.
  - "title memory by address at or past the title window's end (shaders read 0, stores dropped)": in 10 runs
    (agent runs, 11-29/11-30). A shader address past the end of the title window.
  - "buffer view not on 4 bytes: title memory gone before its copy (stale copy read)": in 4 runs. The view's own
    copy outlived the title memory it was made from.
  - "mapping past the end of the address directory (shaders read 0 there)": 43,000-49,000 hits in two play sessions
    on 2026-11-29. A page mapping beyond the directory that resolves shader addresses.
  - "address 0 handed to the GPU: root address (maintainer word 0x104)": about 1,000 hits in the same two sessions.
  - "view of a resource without an image": 63 logged in one prison session on 2026-12-01, 51-141 in sessions on
    2026-11-30 (none in the house validation runs). A view names a resource destroyed tens of ms to seconds earlier
    (the message says when). Open: the title using a view of a destroyed resource, or our destroy order (see
    "Destroy order"); check which before handling it.
  - "memory copy over memory that is not committed": seen in the house scene. A copy whose range includes
    uncommitted title memory.
  - "pipeline with a program whose lane branches stayed per lane": owned by "Wave-wide regions with per-path
    descriptors" below.
- **Guarded, never fired:** "label write into memory umem does not back (dropped)" (`landing.rs` `write_label`): a
  bottom-of-pipe label write into memory umem does not back. Never seen in our runs, so it stays a loud error. On
  the console the GPU writes it and the title polls the value; if a run ever shows it, the console behaviour to
  reproduce is a deferred write: record (address, value, timeline serial) and apply it from a worker once the serial
  completes, with a counted timeout. Prior art: XCL `hle/d3d12x/cpu_writes.rs` (per-queue fence, writes applied in
  submission order; without it a title there hung after its second frame). Re-implement with umem's timeline, not
  their D3D12 shape (issue #72). Seen on: 541713298 (main, read).
- **Start:** `greenfield/umem/src/loud.rs`, `crates/victory-hle/src/loud.rs`, `crates/victory-hle/src/modules/xmem.rs`;
  `docs/learnings/loud-fail.md`.

### The title exits with code 1 seconds after reaching the world
- **Goal:** find why the title's main thread returns 1 shortly after world entry, and fix the cause.
- **Known:** issue #16 (RX 9070 XT, Mesa 26.3.1): 7 of 7 runs reach the world and end 5-22 s later with
  `title exited with 1`, no panic, no device loss, no error line. We saw the same signature twice on 2026-11-27
  (~15 s after the world; `docs/learnings/shader-store.md`, `docs/learnings/exposure-pair.md`), not since, and a
  45-minute session on a 2026-11-29 build ran without it, so it is not proven fixed. The line means the title's
  entry point returned (`apps/victory/src/run.rs`); the CRT exit, terminate and abort paths are hooked and would log
  their own line with the caller.
- **Next:** catch the return: log the title threads' last HLE calls and the caller chain when the entry point
  returns, then find the title code path that chose 1 (a failed check of something we answer: a file, a service,
  a memory or GPU query). Ask #16's reporter for the logs listed in the reply.
  A contributor's investigation (issue #16, reference card, GE-Proton11-15): one run hit a stack overflow on
  `title-main` (1 MiB reserve from the image); an 8 MiB reserve removed that line but 2 of 3 runs still exited ~40 s
  after the world, so the stack is at most one instance. With `WINEDEBUG=+process` the child logs no
  `NtTerminateProcess` and none of our exit lines, and the parent `start.exe` reports exit code 1 after the child is
  gone: the process may end on the Unix side, not through the title's entry point. No amdgpu ring timeout.
  `VICTORY_STACKS` (suspends threads) adds a nested exception in Wine's SIGUSR1 handler: an artifact, not the cause.
  Rechecked on: b53e3b5 (main; issue #16 comment): a scripted camera walk from the house save ended with exit 1
  ~16 s after the world, 0.75 s after a turn, during a burst of first-bind pipelines and shader translations for
  newly visible geometry (the last present was the frame before the burst); nothing in the validation log, the loud
  summary or dmesg. Each new view direction brings such a burst, so it is a repro, not one key.
  Also on an RX 7600 XT (RDNA3, 8 GB; issue #106, Seen on: f104060): 2 of 2 runs exit 1 one to two minutes after the
  world, with no line in log.txt or vk.log and only the known lane-branch counter in loud.txt.
- **Start:** `apps/victory/src/run.rs`, `crates/victory-loader/src/windows.rs` (`spawn_main`),
  `crates/victory-hle/src/modules/kernel.rs`.

### Every exit closes the unix gate first
- **Goal:** no process exit lets Wine unwind a thread that is inside a unix call, so a teardown never adds
  `panic in a function that cannot unwind` (from `vkback_unix::live_done`) on top of the real cause.
- **Known:** `crates/victory-gpu/src/unixgate.rs` lists the exit paths that close the gate; the loader's detach-deadline
  `end_process` does too since PR #64 (`close_no_alloc`). Left: a crash of our own code (issue #60).
- **Start:** `crates/victory-gpu/src/unixgate.rs`, `crates/victory-loader/src/threads.rs`, `apps/victory/src/run.rs`.

### The title drops to one draw a frame (boat runs, after a cutscene)
- **Goal:** find why the title sometimes draws only one draw a frame (a black screen) and, once, never leaves it.
- **Known:**
  - Boat: about 1 in 5 gate runs show a few such frames (looks like a mission fail and retry); not proven to be new.
  - Free play, 2026-11-30: at the end of a cutscene, where control goes to the character, the title went to one draw
    a frame at a steady 30 fps and stayed black for 32 s until the window was closed. The renderer was healthy (all
    fences reached, no waits, no warnings). Reloading the same save went through: one second of one-draw frames, then
    normal. So the title waits on something at that handoff (streaming, an async call, audio?).
  - Lead: the XAsync completion race fixed in the cool_fox fork is present in ours (see the fork notes).
- **Next time it hangs:** keep the game open and take thread stack dumps of the title: they show what it waits on.
- **Not reproduced (issue #234, 963df8e):** none of 20 recent house, boat-with-cutscene and prison runs had a
  window of 1 draw a frame. When it happens again: keep the game open and take title-thread stack dumps.
- **Start:** `greenfield/tools/frec/frames.py`, `docs/learnings/boat30.md`.

### Phone calls, TVs and reverb through the audio DSP
- **Goal:** everything the title sends through the audio DSP is heard as on the console, at the console's level.
- **Known:** in phone calls the caller's side was silent (the player's lines and the ring tones played; this item
  first had it the wrong way round, maintainer 2026-12-01). The world's speakers (TVs, phone
  calls) and the reverb returns go through the audio DSP's convolutions alone; our DSP module completed every
  convolution with silence, so they were silent.
- **Done (2026-11-30, verified in the game the same evening):** mono 1024-frame convolutions are computed,
  ported from trustno1 eca45ac / foxhound 4349ab56e (`docs/learnings/fork-compare.md`); the impulse-response
  layout and the algorithm are written down in `docs/learnings/dsp-convolve.md`. Left silent loudly (counted
  at activation, `crate::loud`) instead of silently: stereo and 512-frame convolutions, other block
  transforms, an impulse response not in the coprocessor's layout, and non-finite words in a response or a
  block's input. Scaling is the textbook 1/2048 (`VICTORY_DSP_GAIN`, default 1); the fork's by-ear 2.0 was
  refused per rule 15. A session runs ~9-10 streams at once, which cost ~40 % duty on the title's audio
  thread (mean 1.2-1.4 ms a block) and broke the audio up — the work now runs on one worker thread per
  stream (`victory-dsp-convolve`): the worker builds the convolution from the response's activation-time
  copy (parse and allocations off the audio thread), computes the queued blocks, and publishes the
  completion after the output, exactly the tolerance the title's status-block polling is built on ("one
  block later", late commands counted as overruns); the title's audio thread only copies the input into the
  queue. Verified in the game (23:39 run): mean 110-220 µs a block on the workers, ~10 % aggregate duty, no
  worker failures. The MAC loop is AVX2+FMA (1.7x; the loop is memory-bound). Per-block compute time is
  logged every ~10 s (`audio DSP convolve:` line) against the 21.3 ms block budget. The remaining slight
  breakup is not this item's: its four F9 marks (2026-12-01) all landed on 57-237 ms frame stalls (one
  655 ms into a frame) while the convolution compute stayed at or under 2 ms, and an 85 ms PipeWire buffer
  changed nothing (`docs/learnings/dsp-convolve.md`) — it belongs to the slow-frame and streaming topics.
- **Next:** settle the gain from the hardware, not by ear (rule 15): read the schedule block's word 0xFFFFACE1 for
  the hardware's scaling, or compare against a console reference; then make it a constant and drop
  `VICTORY_DSP_GAIN`.
- **Start:** `crates/victory-hle/src/modules/dsp.rs`, then `audio.rs`.

---

## Shader translator

Route today: console RDNA ISA -> victory-shader -> DXIL -> dxil-spirv -> SPIR-V -> RADV.

### New direct SPIR-V translator (planned)
- **Goal:** translate console ISA -> IR -> SPIR-V directly, with no DXIL and no dxil-spirv, and delete the old
  route once the new one covers the shader store.
- **Known:** fresh architecture; clean, correct parts of victory-shader may be copied in. Design requirements:
  buffer device addresses for title memory (the flat title window); a first-class wave/EXEC model, where every
  instruction class that ignores EXEC (lane writes/reads, DPP, swizzles) is either covered or excluded by a test;
  wave-wide regions with per-path descriptors (see below); the console's 64-lane wave is a property of the IR,
  not of the host, and every cross-lane operation and lane mask goes through one lowering step, so wave64 emulation
  on 32-lane hosts (NVIDIA, Intel Arc) can be added later as a second lowering without re-architecting. The RDNA4
  wave64 path pays nothing for it, and none of it is built now (issues #1, #3). Steps: (1) design doc covering IR, wave model, address
  model and test plan; (2) skeleton, ray-tracing walkers first; (3) full store coverage plus on-card tests; (4) the
  old translator stays only as a differential reference; (5) switch over and delete the old crate and dxil-spirv.
  Not started; planned after the 30 fps work.
- **Start:** `crates/victory-shader/src/` (reference), `greenfield/vkback/translate/`,
  `docs/learnings/shaders-dxil-spirv.md`, `docs/learnings/flatimpl.md`, `docs/learnings/distshadow.md`.

### Loop limits: no silent cuts
- **Goal:** no translated loop is cut short where the console runs it to the end, and any cut that stays as a
  hang guard is a loud, counted error. After the new translator above: built into it, not retrofitted into the
  DXIL route.
- **Known:** every translated loop is left after N iterations per entry, and the lane leaves the program (a
  pixel is discarded); nothing records it, so a cut shows only as a wrong picture. Defaults per stage: pixel
  128, vertex and mesh 256, compute 4,096 (set 2026-11-24/26 because loops over data the host had not
  mirrored yet hung the GPU until the driver reset it; marked as a shortcut). Every run setup today also sets
  `VICTORY_SHADER_LOOP_LIMIT=4096`, which makes it 4,096 for all stages. Steps: (1) report each cut (a counter
  and the shader/loop id in a small buffer the renderer reads after each frame, logged as an error); (2) run
  the reference scenes and list which loops are cut; (3) fix the causes (data not there yet), then raise or drop
  the limits; a guard that stays logs every hit. The switch goes with step 3.
- **Stale numbers (issue #231, code read on 963df8e):** the default is now `1 << 20` (`emit/lower.rs` `LOOP_LIMIT`),
  and `tools/play.sh` / `store-warm.sh` set `VICTORY_SHADER_LOOP_LIMIT=4096` for runs. A cut is still silent
  (`count_iteration` only branches out). Step 1 (report each cut with a shader/loop id) stays open.
- **Start:** `crates/victory-shader/src/emit/lower.rs` (`count_iteration`, `abort_block`, `LOOP_LIMIT`) as the
  reference for the new translator; `crates/victory-shader/src/emit/mod.rs` (`loop_limit`).

### Wave-wide regions with per-path descriptors
- **Goal:** the 22 store shaders that keep per-lane branches (the console runs them wave-wide) translate
  wave-wide.
- **Known:** the game uses 5 of them: `CS_RaytracingResolve` (two variants), `CS_AlphTransmissionPrefilterMip`,
  `CS_Alpha_Schedule`, `CS_ProjDecalResolve_Scalarized`. Cause: resource tracking prunes descriptor phis by the
  lanes that reach an access, but in a wave-wide region every lane reaches every block. Each pipeline built from
  such a program is counted at run time (loud error "pipeline with a program whose lane branches stayed per lane").
  Fix: guard-aware reach in resource tracking plus waterfall detection. Fold
  this into the new translator if that starts first.
- **Start:** `crates/victory-shader/src/resource.rs`, `crates/victory-shader/src/emit/`;
  `docs/learnings/distshadow.md`.

### DPP and swizzles reading inactive lanes
- **Goal:** model the console's result when DPP16/DPP8 or `ds_swizzle` read an inactive source lane (zero or old
  value, or fetch-inactive).
- **Known:** neither case is modelled; in a per-lane region a non-running source is undefined.
- **Start:** `crates/victory-shader/src/emit/lower.rs`.

### Distant-shadow residue
- **Goal:** explain one remaining burst of out-of-window reads in `CS_RTDistantShadowTrace32`.
- **Known:** after the lane-write fix (from millions of bad accesses per 150 presents to one burst), 64 accesses
  remain in one boat run, at a BLAS base of -FLT_MAX read as an instance: a bounds sentinel or empty slot that the
  console never follows, or an EXEC-ignoring op that is not covered yet.
- **Start:** `greenfield/vkback/src/flatviews.rs` (past-window report), `docs/learnings/distshadow.md`.

### Register spills and waterfall loops in RT programs
- **Goal:** bring the heaviest RT programs closer to the console's code size (see "GPU time" above).
- **Known:** ranking by GPU ms x code-size ratio: ray binning (3.1x, 339 loops), BVH refit (4.9x), distant shadow
  trace (122 spilled registers), BVH copy (6.9x), screen-probe trace (3.5x). Uniform root-buffer accesses are
  lowered as per-lane lookups.
  **Lead from issue #9 (another code base's translation, RGP, prison cell, RX 9070; not measured here):** the
  character skinning compute programs (`CS_PedStandardSkinning_*` and `CSComputeSkinning*`, suffixes `15f19d85`,
  `1c34db0a`) run small dispatches (4-17 groups of 32 threads) for 300-360 us each at 96 VGPRs, and the costliest
  single event there is a `DispatchIndirect` at 168 VGPRs in the title's CopyBatch region. Our ranking has no
  skinning program in its top 10: check where `15f19d85` and `1c34db0a` land in `rank.md` and in a gpuprof prison frame.
- **Start:** `greenfield/tools/xlcost/`, `crates/victory-shader/src/emit/lower.rs`, `crates/victory-shader/src/spill.rs`;
  `docs/learnings/xlcost.md`.

### On-card tests on the Vulkan path
- **Goal:** run the translator's ~100 on-card tests through the Vulkan route the game uses.
- **Known:** today they are Windows-only and run translated DXIL through host D3D12 under Proton, so they test
  instruction semantics but not vkback's binding model. One test (`rdna_forms`, "mad_legacy: written alike") fails
  and has not been investigated.
- **Start:** `crates/victory-shader/src/emit/host.rs`.

---

## Architecture cleanups

### One translation
- **Goal:** vkback alone translates shaders and computes the descriptor slot reads at execute time; the PE-side
  translation, `draw::State`, `shader_cache` and pipeline bookkeeping go.
- **Known:** every shader is translated twice today, with two caches, two keys and different settings. After a
  translator change the PE side alone retranslated 1,573 shaders in the boat run (~112 s CPU, 8-10 cores busy). The
  check: identical slot sets on the same scene before and after.
- **Start:** `crates/victory-gpu/src/draw.rs`, `crates/victory-gpu/src/shader_cache.rs`,
  `greenfield/vkback/src/live/liststage.rs`.

### Texture images that differ from their title memory
- **Goal:** every texture image holds what its title memory holds after its fill.
- **Known:** a `shot.texcheck` at one house-save view found four images with fewer non-zero bytes than their title
  memory: a 1024x1024 BC7 mip chain (title 18.7 % non-zero, image 1.2 %), two 512x512 BC7 chains (22.9 % against
  5.7/5.8 %) and a 49 KB float table (28 % of bytes differ), issue #59. Either a fill is partial or the image was
  filled from another texture's bytes. Seen on: feb6d04 (a contributor build); recheck on main first (AGENTS.md
  rule 37). `VKB_VALDUMP` could not patch the pass ("no Int64 type").
  Rechecked on: a2d52e2 (main, BCPack tables set; issue #59 comment): three textures (2,088,960 / 522,240 /
  522,240 B), both sides ~100 % non-zero now, but 86-98 % of the bytes differ. With both sides full, a layout
  difference (tiled against linear) is as likely as a wrong fill: check what layout `texcheck` compares first. Its
  report lines did not reach vk.log before the run ended (the bins were written).
- **Next:** confirm `texcheck` compares like with like (tiling); then name the textures by id and compare their fill
  against title memory.
- **Start:** `greenfield/vkback/src/texcheck.rs`, `greenfield/vkback/src/fill.rs`.

### One texture entry
- **Goal:** one `TexEntry` per texture with one `let_go` / `forget`, and one slot-retry type that always uncaches.
- **Known:** texture state is spread over ~11 maps; four let-go paths each skip different entries; three
  slot-retry queues. A candidate contributor to long-session bugs. ~1.5-2 days, medium risk; needs a picture check.
- **Start:** `greenfield/vkback/src/lib.rs`, `greenfield/vkback/src/residency.rs`, `greenfield/vkback/src/srclife.rs`,
  `greenfield/vkback/src/placed.rs`, `greenfield/vkback/src/arena.rs`.

### One tiling and format table
- **Goal:** console tiling and format facts in one place (victory-formats), re-exported where needed.
- **Known:** `greenfield/frame/src/tiling.rs` duplicates `crates/victory-formats/src/texture.rs` and has already
  drifted (three formats exist only in victory-formats, so the HLE can describe a layout vkback cannot fill). Six
  format tables in total; one computes the wrong bytes per pixel for four formats. Low risk, ~1 day.
  The DXGI-to-Vulkan table is one since PR #77 (`fmt::dxgi`; frame's `vkformat.rs` is gone), and a test holds its
  bytes per texel to the layout table, except the depth-stencil formats (combined Vulkan texel vs the console's
  depth plane).
- **Start:** the two files above, `greenfield/vkback/src/fmt.rs`.

### The renderer outside `diagnostics`
- **Goal:** the vkback recorder and transport build unconditionally; the `diagnostics` feature keeps only real
  diagnostics.
- **Known:** #119: the recorder and transport build in every Windows build (`cfg(windows)`); a Windows build
  without `diagnostics` compiles and clippy is clean. Not done yet: a run of such a build (`tools/build.sh` still
  passes `--features diagnostics`), and the native (non-Windows) victory-gpu build is not clippy clean (unused
  `OnceLock` in `pipeline.rs`, unused `this`/`counter` and a needless `mut` in `list.rs`; CI does not run native
  clippy on victory-gpu).
- **Start:** `crates/victory-gpu/src/lib.rs`, `crates/victory-gpu/Cargo.toml`.

### Slim victory-gpu
- **Goal:** remove D3D12-era layers no run uses.
- **Known:** opt-in paths nobody enables (`titlewrite` + decode, ~1,100 lines),
  Renderer port 2 (title descriptor-store patches at hand-found offsets) is deleted (2026-12-02, after PR #201
  asked to make it the default). Its A B B A (+1.6 fps, renderer -1.6 ms, heap sync 9 -> 6.5 ms in slow frames)
  measures what reading whole changed heap pages costs: fix that in the heap sync without patching the title
  ("Descriptor heap as one array, not seven typed ones").
  a test-only `Written::Value`, root-signature tests that fail on every run because the host D3D12 serializer is
  gone, write watching requested on every title reservation although nothing reads it (removal decided).
  victory-gpu's own shader cache (`shader_cache.rs`, 578 lines, set up at every start by `apps/victory/src/run.rs`
  `use_shader_cache`, read by `pipeline.rs`, `queue.rs`, `vklive.rs`) is the D3D12 path's: vkback has its own store
  (`vkback/src/shader.rs` `cache_folder`, keyed on every translator switch). Its hand-kept switch list misled a PR
  review (#36, 2026-12-01). Check what of it a run still reaches, then delete it (or keep only what vkback calls).
- **Not safe to delete yet (issue #232, house run on 963df8e):** victory-gpu's `shader_cache.rs` is still reached in
  a `VICTORY_VKBACK` run (it reads `VICTORY_SHADER_LOOP_LIMIT` and opens the translator's cache), so removing it
  changes startup; find and move what still reaches it first.
- **Start:** `crates/victory-gpu/src/`, `crates/victory-hle/src/modules/xmem.rs` (`MEM_WRITE_WATCH`).

### Every crate's switches in the toggle inventory
- **Goal:** every environment switch any crate reads (victory-hle, victory-shader, victory-formats, victory-loader,
  apps) is in `greenfield/tools/policy/toggles.txt` with its owner,
  reason and removal at its definition, and the policy test enforces it (AGENTS.md rule 2).
- **Known:** the toggle walk in `greenfield/vkback/tests/policy.rs` covers only `greenfield` and
  `crates/victory-gpu` (`ROOTS`), so victory-hle's switches (`VICTORY_DSP_*`, `VICTORY_XMA_DUMP`,
  `VICTORY_AUDIO_CAPTURE`, ...) are never checked: 44 `VICTORY_*` names there are not in `toggles.txt`, and
  listing one fails the test because nothing in `ROOTS` reads it (issue #65). Seen on: 2e913f9d3 (main, counted).
  Since PR #79 the walk covers victory-hle and its 28 switches are listed, so a new one can't slip in unlisted.
  Most definitions give a reason but no owner or removal condition yet.
  The walk still leaves out `crates/victory-shader`, `crates/victory-formats`, `crates/victory-loader` and `apps`:
  about 20 switches read there are not in `toggles.txt` (`VICTORY_WAVE_WHY`, `VICTORY_SHADER_OPT`,
  `VICTORY_RDNA_FLOAT`, `VICTORY_BCPACK_TABLES`, ...), so a new one there passes the test unlisted (PR #182's
  `VICTORY_BC7_DICTIONARY` did). A check that passes while the rule it guards is broken. Seen on: fbf3e9da3.
- **Next:** add those crates to `ROOTS` (as PR #223 did for the size check) and list or delete what that finds. Then give each switch an owner and a removal condition at its definition, or delete it (rule 2). First the
  `ab` ones whose question looks answered (default on, `0` turns off): `VICTORY_MAP_LEAN`, `VICTORY_SECTION_WINDOW`,
  `VICTORY_INPLACE_COMMIT`, `VICTORY_PORT_CONSTANTS`, `VICTORY_DSP_CONVOLVE`. `VICTORY_DSP_GAIN` falls back to its
  default when the value does not parse, which rule 2 now forbids, and it tunes a constant (rule 9b).
- **Start:** `greenfield/vkback/tests/policy.rs`, `greenfield/tools/policy/toggles.txt`, `crates/victory-hle/src/`.

### One unix library
- **Goal:** fold the older `umem-unix` / `umem-pe` pair into `vkback-unix`; one loader, one table of call codes.
- **Start:** `greenfield/wine/`, `greenfield/wine/codes.rs`.

### Code for cases nothing produces
- **Goal:** no handling for formats, values or callers that cannot occur (AGENTS.md "Less code wins", existing
  code too); where the case is impossible, it fails loudly instead.
- **Known (sweep 2026-12-01):**
  - ~~Format arms no producer reaches~~ removed by #83.
  - Items with no caller: `zero_range` (`lib.rs:1907`), trait `GpuMemory` (`frame/src/backend.rs:168`),
    `Warm::is_known`, `vicrec` `Entry::is_draw`, `umem` `Memory::lookup_table`, the `_unused` stub (`lib.rs:4244`),
    the unread `_sample` parameter of `view_for`.
  - Slot-mask arms for slots >= RAW_TWIN (`descjob.rs:97,115,123`) and the clamp at `lib.rs:827`: slots are
    refused at `heap_slots` (1,245,184 < 2^21). With `VKB_HEAP_SLOTS` a constant, one assert replaces them.
  - Decode and replay arms for capture record kinds the recorder no longer writes (`BarrierGroups` 47,
    `CopyPageMappings` 104 in `frame/src/decode.rs`, `frame/src/replay.rs`): delete once no kept capture predates
    the switch.
  - Fallbacks for a failed worker-thread start (`tape.rs:248,320,343`, `submit.rs:302`): a run that cannot start
    its threads is broken; fail loudly at start instead.
- **Start:** the sites above; one small change per group, a validation run at the end.

### Oversized files
- **Goal:** every file under the 1,500-line limit, and the size check covering every crate in the game build.
- **Known:** `greenfield/vkback/src/lib.rs` 4,385 lines (a split by responsibility is mapped out),
  `crates/victory-shader/src/emit/lower.rs` 14,481, `crates/victory-shader/src/resource.rs` 4,064,
  `crates/victory-hle/src/modules/xmem.rs` 3,437. The size check only covers greenfield and victory-gpu.
- **Start:** `greenfield/vkback/tests/policy.rs`.

### Byte-watch probes that overlap VKB_WATCH
- **Goal:** one way to watch title bytes: the byte-watch probes that overlap `VKB_WATCH` go.
- **Known:** the 16 single-setting switches of the 2026-12-01 sweep are all removed (#81, #85, #88, #90/#100, #91,
  #92, #93, #99, #107). Left from the same item: the byte-watch probes next to `VKB_WATCH` (`watch.rs`).
- **Start:** `greenfield/vkback/src/watch.rs`, `greenfield/tools/policy/toggles.txt`, `docs/learnings/cleanup.md`.

### Event stream
- **Goal:** one definition of the event stream (vicrec's format) shared by the recording side and vkback live;
  decode once only if a measurement shows the cost.
- **Known (issue #240):** the format is defined twice, `vicrec/src/event.rs` and victory-gpu `record.rs`, with separate
  `Entry` enums that can drift. PR #235 shares the kinds and entry numbers from `vicrec/src/wire.rs`.
- **Start:** `greenfield/vicrec/`, `crates/victory-gpu/src/record.rs`, `greenfield/vkback/src/live.rs`.

### Code only the capture tools used
- **Goal:** with the capture tools gone (#107), remove what only they reached.
- **Known:** `VulkanBackend` still has `live == false` paths for the replay (`be.live` is set only in `live.rs`; e.g.
  the per-list issue copy in `lib.rs` for the old replay report), and `shader::Containers::Dir` (a capture's shader
  folder) is left for tests. Check each before removing: vk-xlcost and vk-mutprobe may construct a backend.
- **Start:** `grep -n "self.live\|\.live =" greenfield/vkback/src`, `greenfield/vkback/src/shader/tools.rs`.

### Texture writes without page guards
- **Goal:** detect title writes to textures without page guards (1.5-4.6 ms a frame of refresh work, and a race),
  for example from the title's own copy/upload calls plus GPU-written ranges; then retire the page watch from the
  Vulkan build.
- **Known (issue #233, code read on 963df8e):** the title's own copy and upload calls (`Call::CopyResource`,
  `CopyTextureRegion`, `CopyBufferRegion` in `live.rs`) do not mark destination ranges written, so a watched
  texture over a copy destination is only refreshed when something else writes there. `title_written` is fed only by
  WRITTEN events.
- **Start:** `crates/victory-gpu/src/watch.rs`, `greenfield/vkback/src/texwatch.rs`.

---

## Tooling and run setup

### Build and run scripts: from minimal to complete
- **Goal:** the scripts in `tools/` (build.sh, build-dxil-probe.sh, store-warm.sh, play.sh, proton-run.sh,
  lock.sh, driven by `vktory.conf`) grow into the one way to build, run and measure: scene starts from a save,
  a measure mode (no shots, build lock held, fixed world window), warm caches, shot points.
- **Known:** the first version builds everything into one folder and starts a manual run with the standard
  switch set. The measurement helpers `greenfield/tools/frec/` (flight recorder reader, samplers) and
  `greenfield/tools/gpuprof/` are in the repo. Scene starts from a save: `tools/save.sh` and `play.sh`
  `VKTORY_SAVE=<name>` (#117). The picture gate and the measurement harness are not in the repo yet.
  vkback finds rect-gs next to translate-dir; a translate-dir copied alone brings back a triangle-grid artifact.
- **Start:** `tools/`, `docs/learnings/running-the-game.md`, `docs/learnings/picture-gate.md`, `docs/tools.md`.

### BCPack tables from the player's own files
- **Goal:** players get the BCPack format tables (`VICTORY_BCPACK_TABLES`) without anything shipping in the repo.
- **Known:** the decoder needs the format's constant tables (entropy models, rank tables, BC7 control words,
  dictionaries); they are not in this repository (docs/asset-policy.md). A raw search of the title's executable
  and DLLs did not find them as one block. A piecewise search (2026-11-30: the 30 distinctive 32-byte windows of
  the table file, also widened to 32 bits and byte-swapped) found none of them in the executable or any DLL: the
  title carries no BCPack decoder. `gameos.xvd`, the console OS image, is an encrypted XVD (header flags; 8.0
  bits/byte), so it cannot be searched without console keys. On the console the decode may run in the hardware
  decompression block. The remaining source is the GDK's BCPack tools, available only to GDK licensees.
- **Start:** `crates/victory-formats/src/bcpack.rs` (`Tables::parse` documents the file layout).

### Picture gate
- **Goal:** every run judges its own picture at fixed shot points against approved references.
- **Known:** the design and judge exist (tile SSIM, crop exposure, histogram, "scene present"). Open: wait until
  the picture is stable before judging (geometry streams in late under load), report loading-screen shots as "no
  evidence" rather than failures, refuse a reused run directory, one reference set holding both scenes.
- **Start:** `docs/learnings/picture-gate.md`.

### Lockstep title clock
- **Goal:** repeatable screenshots of the same scene: each present advances the title's clock by a fixed 1/30 s.
- **Known:** designed (census of the title's time sources, ~15 time-import wrappers, shots keyed by title frame).
- **Start:** `docs/learnings/picture-gate.md` (section A).

### Present overlay as a list of items
- **Goal:** the compile-progress line becomes the first of several overlay items drawn on the swapchain image
  after the title's output (for example an aim mark for pixel probes).
- **Start:** `greenfield/vkback/src/present/`, `greenfield/vkback/src/pipewait.rs`.

### Failing and flaky tests
- **Goal:** a clean test run.
- **Known:** the victory-gpu root-signature tests (see Slim victory-gpu). Fixed today: the save-game link test runs
  anywhere (#105); the flaky xmem test was a real lost write on partial unmaps, fixed by one view per page (#109, #110).
- **Start:** `crates/victory-hle/src/modules/xgamesave.rs`, `crates/victory-hle/src/modules/xmem.rs`.

---

## Stability

### Title crash: upload-chunk node list
- **Goal:** find and fix the corruption behind a rare title crash.
- **Known:** a use-after-release of a title upload chunk's node list: words in a released chunk get zeroed (often
  the first 12 bytes, the size of an indirect dispatch's arguments), and the title crashes when it walks the list
  to reuse the chunk. Earlier one crash per 2-3 world minutes; not seen in a recent 45-minute session, so the
  current rate is unknown. Corrupted words of the same pattern also show up as invalid views (nulled and counted
  today). Best lead: GPU writes through a raw UAV view that starts at the heap base.
- **Start:** `docs/learnings/title-crash.md`, `docs/learnings/memory-timeline.md`.

### Rare device loss on a command buffer page
- **Goal:** explain a one-time GPU page fault (SQC data read of a command-buffer page) during streaming.
- **Known:** not reproduced in 7 runs (~16 world minutes), including runs under the validation layer with GPU-assisted
  descriptor checks and a descriptor-buffer sentinel; none of vkback's own candidates is supported by evidence. Turn
  on the bind log in long runs so the next fault decodes.
  **Reproduced on another card (issue #75):** RX 9060 XT (RDNA4, GFX1200), Mesa 26.3.1, Proton Experimental 11,
  4K output, warm store, standing in the open world: 2 of 3 long runs fault, SQC data read with `PERMISSION_FAULTS 3`
  in RADV's own VA range (`0x80001e96a000`, `0x80001e800000`; kernel: thread `vkback-submit`), then device loss.
  Series X faulted ~6 min after world entry, **Series S ~30 s after** (the fastest repro so far). Not a title-window
  address; loud summary shows only owned kinds. Seen on: 445a596 (first on d084757).
  **Decoded (issue #75, bind log, Rechecked on: 7a713d2; 16 GB card):** Series S faults 3 of 3 runs at the same page
  `0x80001e800000` after ~750-800 presents. No bind ever covers that page (no unbind either): a stray read into a
  hole of RADV's 32-bit window, not a freed object. The only large object below is one 235.0 MiB buffer at the
  window base (`0xffff800000000000`, length `0xeb00000`); the fault is 488 MiB past its start. *Guess, not measured:*
  235 MiB is our descriptor set 0 with the seven typed bindings (issue #57), so this would be a scalar descriptor
  load at an index ~16M slots past the heap (`heap_slots` 1,245,184): a garbage or mis-scaled slot index in a
  translated shader.
  **Reproduced on the reference card (2 of 2 Series S runs, boat and prison starts, main 440caf954):** GPUVM fault at
  `0x80001f000000`, device lost at present ~920. Bind log: two 235.0 MiB buffers in the 32-bit window, the descriptor
  buffer before and after `use_direct_descriptors` moves it (the first, at the window base, is unbound; the second
  at `0x0f800000` stays, ending `0x1e300000`); nothing ever covers the fault page, 13 MiB past the second's end.
  (The fault address being twice the second buffer's was a coincidence; see the RDNA2 log below.) vkback's own
  descriptor-buffer offsets are 0 (tape.rs). Next: find the dispatch/draw that faults (the last submission's pipelines; a bound check on
  descriptor indices in a diagnostics build) and whether its index or its base is wrong. Runs: <scratch>/ss75.
  **Third card (issue #75 comment):** RX 6650 XT (RDNA2, 8 GB): Series S always faults seconds into loading, Series X
  never; same SQC data read, `PERMISSION_FAULTS 3`, at `0x800023000000`, device lost at present 820.
  **Its bind log (Seen on: 900b465) rules out "twice the address":** the descriptor buffer is `0x11100000` long
  there, moved to `0x11200000`, ending `0x22300000`; the fault is `0xd00000` (13 MiB) past that end, **the same
  distance past the end as on the reference card** (`0x1e300000` -> `0x1f000000`), with a different buffer size.
  So: a read a fixed number of bytes past the end of the moved descriptor buffer, not a descriptor-size-scaled
  index (that would scale with RDNA2's bigger descriptors). The RX 9060 XT faults (`0x1e800000`, `0x1e96a000`) are
  5-6.4 MiB past the same end. Its cursor image freezes after the loss on X11 (xmonad), probably the GPU
  reset's effect on the display; a clean quit leaves it fine.
  **Cause found (2026-12-01, `docs/learnings/cbv-twin-fault.md`):** a shader reads a constant buffer it picked from
  the heap; the translator (`raw_twin`) moved that read to the raw-twin index 2^21 + i, but it stays a CBV handle, so
  dxil-spirv reads binding 6 (uniform buffers, the last binding) at 2^21 + i, where vkback keeps nothing. Binding 6
  has 1,245,184 x 16 B, so slot 2^21 is exactly 13 MiB past the descriptor buffer's end on both cards. Before #34
  (binding 6 at 2^22 slots) the same reads hit the null fill: those constants silently read as zeros. 639 of 4,552
  translations had the access. The Series X rare loss on post-#34 builds is the same bug (data-dependent branch);
  the older one-time fault before #34 is not explained by it. **Fix:** branch `ss75-devloss` (`raw_twin` moves only
  raw reads; TRANSLATOR_VERSION 13), merged: Series S boat and prison 120 world s each, no fault (main faulted at
  present ~920); validation run without new errors; Series X picture gates prison and boat pass.
  **Rechecked on: 1fab7d5 and dfb18d9 (issue #75, RX 6650 XT, Series S): no page fault** over several runs (it
  faulted seconds into loading before). The café cutscene renders black, and one run lost the device to a GPU hang
  there: "Series S: cutscenes render black, and one GPU hang" below. Rechecks still wanted: the RX 9060 XT Series S run
  and a long Series X run. What stays open here is the older one-time fault from before #34.
- **Start:** `greenfield/vkback/src/desccheck.rs`, `greenfield/vkback/src/cbpool.rs`;
  `docs/learnings/cmdpool-fault.md`, `docs/learnings/device-loss.md`.

### Reads of pages while their remap is under way
- **Goal:** no work of a remap's own queue reads title memory whose mapping that remap is changing; reads by other
  queues' work stay allowed (the console does not order them against it either).
- **Known (Seen on: b129dd461, house validation runs):** `vkback/src/maporder.rs` `check` counts every title address
  vkback resolves (fills, buffer views, copies, labels, indirect arguments) that lies in a page of a remap released
  to the remapper and not yet done: "reads while a remap was under way" (vvl-pr127: 972; a second main run: 2,379; the
  in-place fix runs: 4,129 and 3,936; boat start A/B/B/A: main 5,284 and 9,164, fix 5,455 and 5,151: the count swings
  with the run, not with the fix). Its own comment: legal for other queues' work, a race for the remap's own
  queue's slot reads (they come at its Execute, before the held parts run). The counter does not tell the two apart,
  so how many are races is not known.
- **Start:** split the count by queue (the remap's own vs others), then make the own-queue slot reads wait for the
  remap or come after it. `greenfield/vkback/src/maporder.rs` (`check`, `release_and_wait`), `live.rs`
  (`remap_reached`, `held`); `docs/learnings/map-order.md`.

### Shadows flicker on a character in the boat start cutscene
- **Goal:** the shadows on characters in cutscenes are stable from frame to frame, as on the console.
- **Known (Seen on: 63a18bf, RX 9070 XT, boat start, the cutscene before the deck):** the shadows on a character's
  face flicker in the cutscene. Not a regression: a build bisect (2026-12-01) found the flicker already in the first
  build that draws this shadow at all, #19 (2673964, "a targetless draw renders over the device's largest
  framebuffer"); builds before #19 draw no shadow there. So the shadow pass has rendered this shadow wrong since it
  first became visible. **Also in free roam (issue #135, Seen on: 5b32ce3 and 69ea30b, contributor builds on 31c20c7 /
  7c7bba5 with local changes outside the shadow pass, RX 9070 XT):** a large static shadow on a floor at night
  drops out or darkens in 5-7 of 40 consecutive frames, always at the same spot, also while standing still: the
  same symptom without camera or character motion. Suspects follow from #19: what the targetless draw writes and over which area (the
  device's largest framebuffer vs the console's own extent for that pass), and what reads its result.
- **Measured (flickercap 2026-12-01, VKB_TLCAP on greenfield/flickercap, base 0abee3ec1; the tool is not merged yet):** the
  target-less draws are an 80x45 tile binning pass (conservative rasterisation, atomic Or/Min/Max and a constant
  store) and a 640x360 atomic-Or pass. Every read of their images comes after title barriers naming them (no missing
  barrier); their writes are order-independent; ForcedSampleCount 0, conservative raster made, the area does not
  clip. Tile masks between frames change little in a still shot (a one-frame flip next to a face). Nothing wrong
  is shown in the pass itself, and the 640x360 pass's image is not identified yet.
- **The symptom's shape (maintainer, 2026-12-01):** not a per-frame alternation: about one frame in 30 shows the face
  without its shadows, the frames around it are right (issue #135: 5-7 of 40 frames, same shape).
- **Caught (look-back capture, `VKB_TLCAP` F9 ring, on main since 2026-12-01, maintainer F9 run 2026-12-01, boat cutscene, mark 2):**
  in the last frames before the press (title presents 1658-1661) whole regions of the scene change brightness for
  one frame at a time (25, 17, 26 of 480 screen blocks, by about 11-12 levels), the lit frames looking like the scene
  without its shadows. The target-less passes' images barely change at those presents (2-10 texels of the 80x45 tile
  flags, the same as in quiet frames), so those passes are not what drops: the cause is downstream (the shadow maps,
  the shading that reads them, or the temporal resolve). Next: add the shadow map(s) the scene's shading reads to the
  look-back stage ring and see whether they are empty or unfinished in the lit frames.
- **Maintainer F9 marks 1-3 (boat cutscene, 2026-12-01, same tool): inconclusive.** Each mark records 3 frames, so with a
  dropout in ~1 of 30 frames the bad frame was most likely not among them. In those frames nothing in the
  target-less passes or their direct readers differs over the face (changed texels face vs elsewhere: tile flags
  0.0% vs 0.4%; the D16S8 depth a reader writes 7.5% vs 6.0%, A-B-A 1.1% vs 0.9%: camera jitter). The 640x360 pass's
  image stays zero.
- **Start:** a recording that spans the dropout: per frame over ~64 frames, a cheap summary (hash, or mean per
  region over the face) of the target-less passes' images, the shadow maps and the shown image, without full copies;
  find the frame where the shown image loses the shadow and see which stage's output already differs in that frame.
  Then full copies (the tlcap tool) or a pixel history (pixprobe) armed at that stage. Candidates: the tile pass
  missing work in one frame, the shadow map not drawn or not finished before it is read in that frame (a missing
  wait between queues), or the temporal resolve.

### Image stores are float-typed whatever the view's format
- **Goal:** a console image store reaches the image as the console writes it, in a shader image type that matches the
  view's numeric type (Vulkan: the view format's numeric type must match the image's sampled type).
- **Known (Seen on: 0abee3ec1, flickercap 2026-12-01):** victory-shader `emit/lower.rs` (image store lowering, "stores are
  taken to write all four channels of a float format") emits `textureStore.f32` for every image store except the
  one-channel counter case, so dxil-spirv makes a float storage image. Pixel shader 5ad3a82b1c3cc63a30f2451375447485
  (boat cutscene tile binning) stores the constant 1 (bits 0x1, float 2^-149) that way to an R8_UINT view. RADV
  writes the bits (the tile flags read 1), but the type mismatch is undefined. Needs: the store's type from the view
  (or a typeless/raw store).
- **Validation does not see it (Seen on: ab7b4e6, issue #138):** a 125 s boat cutscene run with the Khronos layers
  (errors only) reported only the four known VUIDs (03428, 01688, 01687, 06409) and nothing on the store's type. So
  the layers cannot gate the fix: the check comes from the translator side (compare each store's SPIR-V type with the
  bound view's numeric type, counted, loud on a mismatch per rule 32).

### In-place linear textures: contents check
- **Goal:** proof per texture that a linear texture bound in place shows the title's bytes, not only that the
  pictures match main.
- **Known (Seen on: main after #121's fix, RX 9070 XT):** the in-place image is created UNDEFINED (external handle
  type, VUID-VkImageCreateInfo-pNext-01443) and acquired from `VK_QUEUE_FAMILY_EXTERNAL` in GENERAL. No spec text
  promises that keeps bytes written outside the image; it holds on RADV because linear images have no metadata.
  The picture gates (prison, boat) pass, which is indirect. A texcheck in-place pass (copy each shown in-place
  image out, compare with the title rows; branch greenfield/linear-inplace, commit ad1816834, not merged) stopped
  the renderer when triggered in a house validation run (vk.log ends at the trigger, the title runs on), so it gave
  no answer.
- **Start:** `greenfield/vkback/src/texcheck.rs`, `imgmake.rs` (`make_linear_in_place`); find why the pass
  stops the renderer (a wait on its own submission?), then run it in the house and boat scenes.

### Render targets bound in place over their title memory
- **Goal:** render targets, depth buffers and writable textures live in the title's own memory, as on the console,
  instead of a separate arena image each; the title's sharing of that memory between them holds as on the console.
- **Known (Seen on: greenfield/main + the rtsize census, RX 9070 XT, boat start; `UMEM_MEMREPORT=1` memory line):**
  1,188 GPU-written arena images take 4,041 MB; the title's own size for them is 3,994 MB, but they sit on only 1,696
  MB of backed title memory (VRAM 1,638, GTT 58): the title places transient targets over the same pages (about 2.35
  per page, 2,019 pairs at different title addresses). So binding them in place can save up to ~4 GB of VRAM. 670
  images (2,672 MB) fit the title's data planes by size; 518 (1,369 MB) need more on RADV (console metadata planes
  not modelled); alignment and contiguity within one umem chunk not measured. Learning: memory-placement.md
  "Title memory under GPU-written images is backed twice".
- **Progress (rtinplace, 2026-12-01, branch greenfield/rtinplace, not merged):** umem chunks are plain memory now and
  the title's CPU views mmap RADV's DRM fd (3273b3716; exported memory makes RADV require a dedicated allocation and
  drop DCC/HTILE for every optimal image). In-place census (Seen on: 3273b3716, house and boat, `UMEM_MEMREPORT=1`):
  fit colour 606 (1,647 MB), depth 1; not: size colour 167 (700 MB) + depth 351 (668 MB: HTILE past the title's data
  plane), one-chunk run colour 63 (1,025 MB), alignment 0, no memory 0. Hand-off with the stage-2 design:
  <scratch>/rtinplace/handoff.md.
- **Needs:** aliasing as vkd3d-proton does it: an enhanced texture barrier with LayoutBefore UNDEFINED becomes an
  UNDEFINED transition (metadata initialised); legacy aliasing barriers defer it to the activating full clear / copy /
  discard (command.c); the 58 MB in GTT would render from GTT. Depth needs the console's metadata planes checked;
  targets over two chunks need umem to back the range in one run.
- **Start:** `vkback/src/imgmake.rs` `make_image` (bind via `umem::Memory::memory_of` as `make_linear_in_place`; the
  census `rtsize.rs` `in_place_fit` has the checks), `lib.rs` `barrier_groups` (today only `need_barrier`), texback
  kinds stay out of place.
- **Next (2026-12-01, the branch's code is not public yet; the maintainer exports it on request):** (1) fix the
  fallback: with `UMEM_CHUNK_EXPORT=1` (exported chunks, main's mode) the branch binds only 424 linear textures in
  place in the house against ~9,200 on main ("no umem memory" 14,944): a regression of the fallback path; (2) stage 2:
  bind GPU-written images in place in `make_image` behind a switch, only with unexported chunks, texback's textures
  stay out of place; aliasing as vkd3d-proton does it (an enhanced texture barrier with LayoutBefore UNDEFINED becomes
  an UNDEFINED transition; a legacy aliasing barrier defers it to the activating full clear, copy or discard), which
  needs the barrier Flags word ("Group barriers are decoded by hand-counted offsets and lose their Flags"); a loud
  check for a first use without a transition; then chunk lifetime against a live in-place image. Fits now: 606 colour
  targets (1,647 MB). Later: depth (HTILE past the title's data plane, 668 MB) and targets over two chunks (1,025 MB).
  Gates: picture gates, house validation run, boat A/B (VRAM peak and fps).

### Targets of one description over the same memory are separate images
- **Goal:** two GPU-written textures with the same description over the same physical title memory show the same
  bytes, as on the console.
- **Known (Seen on: greenfield/main + the rtsize census, boat start):** 6 pairs (61 MB) have the same description at
  different title addresses over the same pages; vkback gives each its own arena image, so a write through one is not
  seen through the other. `alias_at` (`placed.rs`) only answers views at a target's exact address. Counted only in
  the census under `UMEM_MEMREPORT` (not in the stats line, rule 32). Also: `Targets::at` keeps one texture per
  address; a later texture at the same address displaces the earlier one there (208 of 1,188 in the boat start),
  uncounted.
- **Start:** count both in the stats line; a write-here/read-there probe on those pairs (does the title read across
  them?). Fixed for good by "Render targets bound in place over their title memory".

### A character's clothing does not render in a cutscene
- **Goal:** every part of a character renders, as on the console.
- **Known (Seen on: the presentwait branch d7e770388 (greenfield/main + the present change), RX 9070 XT, boat start,
  the cutscene on the boat, ~160 s after the renderer started; F9 marks 1 and 2, <scratch>/presentwait/runs/b2, kept
  local):** one character shows head, arms and legs, but his clothing (shirt and shorts) is missing: the background
  shows where the body should be. The other character in the same frame renders fully. It stays like that for the
  rest of the cutscene (not a one-frame drop), so something that is missing stays missing: a draw never made or
  always skipped, geometry or a resource that never arrives. The maintainer has seen it before now and then, so it
  is intermittent between runs. Draws dropped while their pipeline is made: 0 in that run. Not yet rechecked on
  main (rule 37). **Also seen by a contributor (issues #122/#123, Seen on: f0929d9, a local build on 5930321, RX 7900
  XTX, Series X, BCPack tables loaded):** after ~30 min of outdoor play a character's upper-body outfit was invisible
  (background through it; head, trousers, bag and strap rendered) at two F9 marks 4.4 s apart, from different angles.
  Around the marks: `show_new_later` rising, no new retry nulls, no new no-address/no-content creations, "partly
  unmapped" textures rising. Not tied to a draw or image yet.
- **Start:** the F9 mark's stats window in b2's vk.log (draws skipped and why, null slots that stay null, texture
  or buffer refusals, streaming counters around world ~160 s); which draws make that character's clothing (a mark
  with a draw list, or the flickercap tool's draw logging) and whether they are issued at all.

### Linear textures with mipmaps are not bound in place
- **Goal:** a console-linear texture with mipmaps is bound in place over its title memory like a single-level one,
  where Vulkan and the console layout allow it.
- **Known (Seen on: PR #129's counters, RX 9070 XT, boat start 125 s; stats line "not in place:"):** of the attempts
  that took a copy, mips 44,489, not 2D 5,887, depth or BC format 2,134, render target 782, array 607, info
  tiling/mips/layers 517, source not title memory 20, no umem memory 12; the device side (format features, external
  query, layout or memory fit) 0. House: the same order (mips 34,522). So the largest reason is ours:
  `make_linear_in_place` takes single-level textures only. **PR #137's probe (house and boat, 6 distinct mip
  chains):** a Vulkan linear image with a mip chain does not lay its levels out as the console does (0 of 6 match);
  e.g. 128x72 R32_SFLOAT with 7 levels: levels 0 and 1 agree, level 2 has pitch 128 on RADV against the console's
  256 (the console pads every row to 256 bytes). So one linear image cannot take the console's chain as is.
- **Constraint:** a Vulkan image view samples levels of one image only, so a view over several levels (an SRV with
  MipLevels > 1, which trilinear sampling and LOD selection need) cannot span a level-0 image and a copied image, nor
  one image per level. Both split shapes (PR #137 comment: level 0 in place at its console offset, levels 1..N copied)
  serve only views of a single level.
- **Start:** count the views of mipmapped linear textures by how many levels they name (1 vs more) in house and
  boat; if most name all levels, in place needs one image whose level layout matches the console's (row pitch 256
  per level: not expressible in one Vulkan linear image on RADV), so the copy stays. `imgmake.rs`
  `make_linear_in_place`, `frame::texture` `tiling`.

### Series S: cutscenes render black, and one GPU hang
- **Goal:** the Series S version renders the café cutscene and the prison cell, and does not hang the GPU there.
- **Known (issue #75 comments, Seen on: 1fab7d5 and dfb18d9):** RX 6650 XT (RDNA2, 8 GB), Series S version. The
  café cutscene renders black while audio plays; the pause menu and the skip prompt before it render. Every run
  so far (several, dfb18d9). On 1fab7d5 (first start, 3,336 shaders translated in 71 s) the device was lost at present
  1986 to a GPU hang, not a page fault: kernel `ring gfx_0.0.0 timeout, signaled seq=5993885, emitted seq=5993887`
  (thread `vkback-submit`), ring reset, no `GCVM_L2_PROTECTION_FAULT_STATUS`; vk.log ends with `timeline wait failed`
  and `DEVICE LOST at present 1986`. A devcoredump exists on that machine.
  **a2a073a (same card):** the Series X version renders the café scene (some textures missing, as in #103); Series S
  stays black there and in the prison cell, audio playing. F9 at the café start (Series S): in that window the
  present waited 1,230 ms for the remapper, the submit thread 1,574 ms on umem's bind lock (`umem/src/binds.rs:480`,
  81 waits) and 1,805 ms in vkQueueSubmit with the bind flush; 11,535 placed images made. So it is the Series S
  version on this card, not the scene. **Second card (issue #75, a2a073a era):** RX 9060 XT (RDNA4), the same:
  Series S black, Series X renders with minor issues. **Reproduced on the reference card (RX 9070 XT, Series S
  prison start, the #75 fix build at 1fab7d5's state, 2026-12-01):** shots at 20, 40 and 70 world s are 1920x1080
  with every pixel 0, while the run goes on normally (22.8 fps, 2,732 presents shown, no device loss). The #75 fix
  runs only checked for the fault, not the picture. So it reproduces here: debug it on the reference card (a
  RenderDoc capture of a black frame first, AGENTS.md). Not known yet: whether black and hang share a cause.
- **Start:** an F9 mark while it is black (`vkback mark`, the stats window after it); the hang's devcoredump ring
  and IB sections; "Rare device loss on a command buffer page" above for the fault-side tools.

### View-index clamps to slots that no longer exist
- **Goal:** a garbage heap index in a translated shader reads a null, never past its binding.
- **Known (from the #75 debugging, not seen in a run):** the translator still clamps view indices to 2^21-1
  (`set_view_heap_limit`, "the null slot below the twins") and twin indices to `(2^21-1) | 2^21`, but since #34 the
  typed bindings hold only the title's 1,245,184 slots. An index in [heap_slots, 2^21) reads past its binding: for
  binding 6 past the descriptor buffer's end (stride entries are 0 there, so the constant-buffer branch runs), for
  bindings 0-3 into the next binding (another descriptor type); twin indices overrun binding 4 into binding 5. Idea:
  one shared heap size (victory-shader constant asserted equal to vkback's `HEAP_SLOTS`) with one real null slot per
  binding.
- **Start:** `crates/victory-shader/src/emit/shader.rs` (`view_heap_limit`, `raw_views`), `greenfield/vkback/src/layout.rs`.

### Wine's first thread stacks lie inside the title window
- **Goal:** no Wine or host allocation lies in the title window, and a title address that is neither umem's nor
  a view's is a counted, loud error wherever it is read, never a read of host memory.
- **Known (Seen on: 5930321, RX 7900 XTX, GE-Proton 11-14, issue #140):** Wine puts its first two thread stacks
  (1 MiB each: the main thread's from `__wine_main`, and one `NtCreateThreadEx` makes at process start) at
  `[0x1_0000_0000, 0x1_0020_0000)`, where victory-hle `xmem::address_range` starts the title window (`1 << 32`). The
  title's first umem mapping lands 2 MiB higher. The title still names addresses there: vkback logs "buffer view
  over memory umem does not back (CPU memory, null): SRV 0x100000000 len 320", and a texture filled from title
  memory starts at 0x1_0000_0000, so it reads a Wine stack as title data. vkback's live guards made those stacks
  read-only and the process died (issue #139; fixed by PR #141, 77a61b9: the guards take title memory only and
  count the rest in `LIVE_NOT_TITLE`).
- **Open:** what the console has at the bottom of the title window and whether the title expects its first
  allocation there (the addresses it names suggest it computes them from that base); where the loader can reserve
  the whole window before Wine makes its first threads.
- **Start:** `crates/victory-hle/src/modules/xmem.rs` (`address_range`), the loader's start-up before the first
  thread; `docs/learnings/wine-unixlib.md`, "Live guards on Wine thread stacks".

### The title stops at start: its window class registration fails
- **Goal:** the title's window comes up every start; when a host window call fails, our HLE says which call and
  why (GetLastError), loudly, instead of the title's own assert.
- **Known (Seen on: 816f48b23, house validation run vvl-rti-main, 2026-12-01; earlier on 11-27 to 11-29 builds):**
  the title stops on its own `int3` at rva 0x19f4f58 (the check after 0x2478440) about 12 s into the start, right
  after the window is made full screen and before the renderer thread exists; EXIT 3, no world. live-bridge.md
  traced it to `RegisterClassExW` failing, with the window at 1024x576. Seen 4 times: twice right after a run that
  reset the GPU, once after a device loss (perf-spikes.md, n3a), and today with no GPU reset before it: it started
  8 s after the previous game (a manual play run) exited and handed over the GPU lock. Each rerun passed. Common
  factor: a start shortly after another game process ended (its Wine/wineserver teardown?). The learnings called it "not a code bug, wait before rerunning", which leaves it without a cause.
- **Start:** since e53bbaeda the title's `RegisterClassExA/W` and `CreateWindowExA/W` log a failure with
  GetLastError and the class ("a window call of the title failed", `crates/victory-hle/src/modules/lifecycle.rs`):
  at the next sighting read that line, then find what still holds the class (a previous Wine process or
  wineserver state after a reset, a second instance in the same prefix).

### Held work can name an object whose id the title already reused
- **Goal:** GPU work the renderer holds back (behind a remap or a wait) runs with the objects it was recorded
  against, as on the console, even when the title destroys an object and makes a new one with the same id meanwhile.
- **Known (Seen on: main 816f48b23 by code read; counted on branch greenfield/holdfrees b340e1f94, house validation
  run, 2026-12-01):** vkback keys resources, views and pipelines by the title's object id and destroys at the GONE
  event. Held work recorded before a GONE that runs after it, once the id is made again, gets the new object (or
  makes the old one again). The holdfrees branch holds such releases back and counts the case: "an object id is
  made again while held work before its release may name the old object" fired 19 times (1,085 releases held, the
  longest 1.9 s). On main the same case passes silently.
- **Start:** `vkback/src/live.rs` (object table, `obj`, GONE handling); key held work's object references by
  (id, generation) or resolve them at record time; the holdfrees branch's `live/frees.rs` has the counter.

### Renderer failure handling
- **Goal:** a stopped renderer ends the process with the reason in the log and the exit code, instead of leaving the
  title waiting forever; a failed submit without device loss cannot leave a fence value that is never reached.
- **Known (issue #213, code read, seen on 963df8e):** the failed-submit half is done (`submit.rs` rolls the serial
  back). The stopped-renderer half is open: the three panic landings in vkback-unix `lib.rs` set `STOPPED`, call
  `maporder::stop()`, drain and log "it stops (the title goes on)"; `live_done` then returns no ready fences, and
  victory-gpu's signaller thread only stops on `st != 0 || ret < 0`, so the title waits on fence values that are
  never reached. An exit from the unix side would skip `unixgate::close()` (#60).
- **Next:** the PE side reads `STOPPED` through `live_stats` and ends the process through the loader's exit path
  (which closes the unix gate first, #64), with the reason from the log and its own exit code.
- **Start:** `greenfield/wine/vkback-unix/src/lib.rs` (landings), `greenfield/vkback/src/submit.rs`,
  `crates/victory-gpu/src/vklive.rs` (signaller).

### Long sessions and VRAM headroom
- **Goal:** hours of play without VRAM pressure on the desktop.
- **Known:** at ~14 GB of VRAM use the compositor once failed to pin a framebuffer and the desktop froze (before
  textures could spill to GTT). Spilling now replaces refusals, but driver-internal VRAM grew 0.45 -> 2.7 GB with
  texture churn in one measurement. Keep room for the compositor on both heaps, and track memory by owner over long
  runs (`UMEM_MEMREPORT=1`).
- **Measured (issue #241, 963df8e, RX 9070 XT, 30 min house walk, `UMEM_MEMREPORT=1`):** no black world and flat
  VRAM/GTT, but arena images grew 1,060 (~1.3 GB) -> 38,869 (~6.6 GB) and texture copies 394 -> 37,680, with 20,486
  textures in GTT (279,881 spills) and no VRAM pressure; fps p50 per 5 min fell 27.7 -> 24.7. Lead for the house
  "creep over time": find why copies keep growing (never let go? made again?) and whether the fps drop follows them.
- **Start:** `greenfield/vkback/src/residency.rs`, `greenfield/umem/src/memreport.rs`; `docs/learnings/vram.md`,
  `docs/learnings/vram-3.md`.

### Save calls on the title thread
- **Goal:** async queue termination and per-callback threads behave as on the console.
- **Known:** the save submit runs off the title thread (#118: it blocked ~72 ms per save), one thread per call,
  applied in call order (`SubmitTurn`).
- **Start:** `crates/victory-hle/src/modules/xgamesave.rs`, `crates/victory-hle/src/modules/xasync.rs`;
  `docs/learnings/save.md`.

---

## Recently done (2026-11-28 to 2026-12-01)

- The root workspace's rustc lints (`unsafe_op_in_unsafe_fn`, `unused_must_use`) in all workspaces, every unsafe
  operation in its own block with its own SAFETY note; xtask checks both lint tables (#101, #102, #104, #108; issue #41).
- The file-capture toolchain is gone: vk-replay, vk-texdiff, vk-restore-test, the frame-* tools and their capture-only
  modules (~4,000 lines, #107).
- Seven single-setting switches and three debug probes removed (#85, #88, #90/#100, #91, #92, #93, #99).
- Continuous integration on Linux: `.github/workflows/ci.yml` (no GPU) runs `tools/build.sh`, clippy with
  `-D warnings` in all five workspaces and the native tests; greenfield and wine carry a copy of the root's clippy
  table, kept equal by xtask's `lint_tables_match`.
- D3D12 host path removed: vkback standalone is the only renderer (victory-gpu 107.6k -> 21.1k lines).
- Flat title address model: the GPU reads all title memory through one window at title address + constant; the old
  page directory and copy numbers are gone (~1,000 lines net removed); reads past the window are counted.
- Distant-shadow walkers fixed: lane writes and reads by number inside per-lane branches now run wave-wide.
- Glass and dithered-discard pixel shaders: killed lanes stay as helpers, as on the console (521 shaders changed).
- Indirect mesh dispatches with a zero dimension no longer dropped (black shore and sea).
- Ray-tracing structures: per-dispatch tables now come from GPU-visible memory, so builder headers are valid; RT
  structure views carry their address.
- The title's write-combined heaps in VRAM; descriptor heap sync batched (prison cell 18-19 -> 22-23 fps).
- Image arena blocks made ahead on their own thread (boat 20.9 -> 23.1 fps, p99 194 -> 164 ms).
- Textures spill to GTT instead of being refused when VRAM is full (1 refusal against 12-18k in a run under
  pressure); partial fills read mapped pages and zeros elsewhere; copies whose source pages are gone are freed.
- Present downscale uses an area filter in linear light instead of one bilinear blit (0.09-0.25 ms).
- Async screenshots (12-37 us on the present thread), frame flight recorder, loud-fail sink with strict mode,
  shader store in one SQLite database per translator key.
