# Memory placement (umem)

The idea: title GPU memory lives at the title's own CPU addresses, but is real GPU
memory (VRAM or GTT), so the GPU reads it in place with no per-frame copies. Code:
`greenfield/umem` (branch greenfield/memory), in-game integration on
greenfield/umem-game (`VICTORY_UMEM=1`).

## Current state (2026-11-27)

- *2026-11-29 (prison30):* the title VRAM cap is 3 GiB (was 1): the 0x2404 heaps (2,199 MB) are in VRAM with the
  write-combined pool allocation; prison GPU busy -5.6 to -6.5 ms a present. Every pool chunk in VRAM never reached the
  world (CPU reads through the cached views at load). VRAM breakdown of the cell and runs: prison30.md.

- Settled: umem gives coherent CPU views of GPU memory at the title's addresses; the CPU must
  never read VRAM or GTT-WC (0.02 / 0.16 GB/s). Our own HLE code doing a console hardware
  unit's job (DirectStorage decode, texture fill) counts as a CPU reader.
- How runs place memory now: page pool and placement in GTT (`VICTORY_UMEM_POOL_KIND=gtt
  UMEM_PLACE=gtt`); the title's ~11.7 GB (4.6 GB heaps + 7.1 GB pool) then sit in GTT under the
  stock ~16 GB TTM limit, and VRAM is the limit in the world (d6/d7).
- Changed since this file's 2026-11-26 entries: buffer views over pool memory were cut at
  64 KiB / 4 MiB mapping ends; only umem's sparse-window mode makes a title range one GPU range
  (geometry.md, round 2; sparse by default in f1d6d57b on greenfield/geometry, merge
  candidate da9931d6, not in greenfield/main yet). See the note under "The page pool on umem".
- Open: which umem ranges can go back to VRAM (needs the title's CPU reads; PROT_NONE sampling
  is the only detector on umem's dma-buf views); demotion to RAM (`VKB_DEMOTE=1`) saved
  0.6-0.85 GB of GTT net in d7 (*inconclusive*).

## Mechanism (2026-11-26, solid)

- VK_EXT_map_memory_placed plus dma-buf export and `mmap(MAP_FIXED|MAP_SHARED)`
  give any number of coherent CPU views of one allocation, and windows at 4 KiB
  offsets, in VRAM (ReBAR), GTT cached and GTT write-combined. Probe:
  `$VKTORY_DATA/probes/alias-probe`.
- **Exact GPU VA == title VA is impossible on RADV**: it only hands out the high
  VA range. VA = title + constant bias works via capture-replay addresses, and
  page-pool views work via sparse buffers (PRT bit, 2^46). It doesn't matter much:
  shaders reach title memory through the t254 directory, so identity is optional.
- umem lookups (`umem::locate`) take about 3 ns. VRAM over budget spills to GTT-WC.
- Sparse windows cost nothing at 64 KiB granularity and above. 4 KiB scatter in
  VRAM makes random access 4.8x slower.

## Bandwidth (2026-11-26, solid)

CPU reads, on this machine:

| Memory | CPU read |
| --- | --- |
| VRAM (ReBAR) | 0.02 GB/s |
| GTT write-combined | 0.16 GB/s |
| GTT cached | 25-28 GB/s |

**Anything the CPU reads must not be in VRAM or GTT-WC.** This also explains why
the old D3D12 path can only use umem with everything forced to GTT
(`UMEM_PLACE=gtt`): that path still CPU-reads title memory to copy it.

## The memory table (2026-11-26, solid, one 12-min world run)

`VICTORY_MEMORY_TABLE=1` (branch feat/memory-table). Per title memory kind, in MB
per frame:

| Kind | GPU reads | CPU writes | Read-back | Placement |
| --- | --- | --- | --- | --- |
| 0x801 (GPU-only) | ~680 | 0 | 0 | VRAM |
| 0x2404 (write-combined) | 291 (+406 through pool views) | ~3 | 0.06 | VRAM or GTT-WC |
| 0x22004, 0x2004 (cached) | ~2 | | | GTT |
| 0x1 | | | | changes protection after commit, so track VirtualProtect |

- VRAM need: about 10-11.3 GB of 14.5 GB usable. It fits, but not with much room;
  later scenes may need more (not measured).
- The page pool is 12.5 GB reserved but only 0.3-2.5 GB resident: allocate it on
  demand.
- Averaging script: `<tmp>/memtable_avg.py <log> [start-time]`.

## In the game (2026-11-26)

- `VICTORY_UMEM=1 UMEM_PLACE=gtt VICTORY_UMEM_MAX_TOTAL_MB=6144`: 4.58 GB of title
  GPU heaps through umem, 0 errors, in two runs (8 min unattended, and about
  10 min played by the maintainer). The page pool is still on the old path.
- The speedup on the D3D12 path (14.3 vs 10.8 fps on the same base) most likely
  comes from guards replacing write-watch on umem ranges, not from in-place reads.
  The D3D12 path still copies. *Inconclusive* (one run each).
- **Open:** stale-frame check. Nobody has compared screenshots yet.

## The page pool on umem (2026-11-26, branch greenfield/umem-pool, `VICTORY_UMEM_POOL=1`)

- **Lazy chunks barely help: the title maps nearly all its physical pages into views
  at load.** Within 20 s of start (loading screen), 3 allocations (6236 + 712 + 188 MB)
  had 72,567 views and 7.1 GB of 4 MiB chunks were backed. On sections only the
  touched 4 KiB pages are resident (about 2.2 GB in the world), but a GTT buffer
  object is resident from its allocation. So the pool costs its full size in RAM
  under the D3D12 path: run 1 dropped MemAvailable from 19 to 9.5 GB and was
  stopped. *Solid* (one run, but the count is unambiguous). Default cap now
  `VICTORY_UMEM_POOL_MAX_MB=4096` (the 6.2 GB allocation stays on its section).
  For the live backend, put 0x801 pool memory in VRAM (not RAM), or find
  first-touch backing.
- **A view must never be a `MapViewOfFile3` of the section with umem mapped over
  it afterwards.** For the microseconds in between, title threads read the
  section's own (stale) pages: `a_title_thread_goes_on_using_the_rest_of_a_view`
  caught it. Fix: replace the placeholder with a private commit with PAGE_NOACCESS
  (`VirtualAlloc2 MEM_REPLACE_PLACEHOLDER`), let umem `pool_view` over it, then
  `VirtualProtect(PAGE_READWRITE)`. A fault in between waits for the change.
  Unmap: umem `unview`, then `VirtualFree(MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER)`.
  Proton Experimental 11's Wine supports both calls. `MapViewOfFile3` with
  PAGE_NOACCESS fails there. *Solid* (unit tests under Proton).
- Such views are MEM_PRIVATE to Windows, so victory-gpu's checks that test for
  `MEM_MAPPED` (`readable_view`, `is_view`) must also accept umem ranges.
- `VirtualAlloc2` address requirements with HighestEndingAddress `(1<<47)-1` fail
  under Wine (above its maintainer limit), and the fallback put a 64 GiB window right
  where the title's 6.2 GB heap had gone in an earlier run. Use `0x7fef_ffff_ffff`;
  it then lands at 2^41.
- In-world run (greenfield/umem-pool f07e84cf, cap 4096, 5 min of world): the
  712 + 188 MB allocations were in the pool (860 MB backed, 56,194 views,
  2,138 window pages written by DirectStorage and the GPU side), 0 umem or pool
  errors, 0 ERROR lines, no crash. World fps median 11.6 (D3D12 path, not
  comparable). Those two allocations were never unmapped (hidden 0), so the
  in-game remap path is still covered only by the unit tests. *Inconclusive* (one run).
- The victory exe needs `--features diagnostics` for `VICTORY_KEYS_FILE`; without
  it the unattended run stays in the menu.
- No sparse binding is needed: every `pool_view` keeps the t254 directory current,
  and the copy numbers are the pool chunks (limit 4095, i.e. 16 GB of 4 MiB chunks).
  *Since 2026-11-28 (vkback-fix-2):* the limit is checked: a chunk past it is refused, counted and logged, the
  periodic line shows the numbers in use (1,782 in the prison, n3 and p1), and a dead chunk's number comes back
  only with its memory. The cap of 16,384 MB allows one chunk more than there are numbers: vkback-fix-2.md, U1.
  *Superseded 2026-11-27 for buffer views:* true for shader reads through the t254 directory,
  but a buffer view bound as one GPU range was cut at the end of one mapping (3,581,800 views
  cut in vk36), and only sparse-window mode makes every title range one GPU range (vk41: 0
  cut). geometry.md, "buffer views cut at umem mapping ends".
- live-vk1's "view over memory that is not committed" addresses 0xaf7ff20 and
  0xaedff80 lie in the title's 0x1 page-pool view reservation (0xab00000+0xb900000,
  from the earlier umem run's layout), so they are pool views. 0xd99d1fea0 lies in
  the 0x2404 heap at 0xd8a800000 (2.2 GB), probably left out by umem's total cap.
  *Inconclusive*: the layouts of the two runs were assumed to be the same.

## Rejected

- Run 7, `VICTORY_INPLACE=2` (in-place on the old path): slower. Only about 380 MB
  qualified, and GPU time rose to 54-233 ms. *Solid*; don't retry.
- A vkd3d hybrid (D3D12 heaps over umem memory): a second whole view of a vkd3d
  heap works and stays coherent, but windows inside a heap are refused, and shared
  heaps or resources give no dma-buf in vkd3d-proton 3.2. It would need patching
  vkd3d. That is why we chose direct Vulkan. *Solid* for vkd3d-proton 3.2.

## Replay GPU time: VRAM vs GTT (2026-11-26)

- vkback's replay of present 3 with all title memory (1.47 GB) in VRAM: 109 ms GPU busy;
  the same in GTT write-combined (`VKB_TITLE_KIND=gttwc`): 121 ms (+11%). Barriers, not
  placement, dominate this frame (see handoff-vkback-batching.md). Small root buffers
  (t254 directory, indirect scratch) in GTT vs BAR VRAM: no difference. The G-buffer
  is still empty in the replay, so heavy raster reads are not in this number.
  *Inconclusive* (one run each).

## Correction: "kind decides placement" misses our own CPU code (2026-11-26, solid)

- **The memory kind describes the console, not our replacement.** On the Xbox, DirectStorage
  decompression is a hardware unit, so its destination (pool memory of kind 0x801, "GPU only")
  is never read by the CPU. Our HLE DirectStorage decodes zlib/BCPack on the CPU straight into
  that destination; LZ matches read back earlier output, and with the pool in VRAM
  (`VICTORY_UMEM_POOL_KIND=vram`) that ran at 0.02 GB/s. Result: minutes of black boot before
  "press A" on vkback (found with `VICTORY_STACKS`: dstorage workers in miniz_oxide
  `apply_match`/adler32). The D3D12 run had everything in GTT cached, so it never showed.
- The Bink intro (title code, BinkAsy thread at about 90% CPU) likely reads buffers that
  `UMEM_PLACE=auto` put in VRAM or GTT-WC: 1-2 fps. Being checked in live3-m with `UMEM_PLACE=gtt`.
- **Rule:** the CPU may write VRAM (fast), never read it. Every place where our code does a
  console hardware unit's job (DirectStorage decode, texture fill, ...) works in RAM and writes
  the result once. Placement needs a second input besides the kind: "does any CPU code, ours or
  the title's, read this range?"
- **How it was missed:** the memory table (above) was measured in a 12-min world run on the
  D3D12 path with everything in GTT, so neither the boot/intro phases nor reads by our own HLE
  code into VRAM could show up.

## Demote to RAM: converted textures' pool pages leave GTT (2026-11-26, greenfield/live3-demote)

- **Mechanism** (umem `tier.rs`, `VKB_DEMOTE=1`): a chunk's physical pages move between their
  buffer object and one shared memfd at the same CPU addresses, every alias (title views, pool
  window) with them; the BO is freed when all its pages are in RAM (after the GPU passes the
  next serial). Write access is taken away while copying; `SWAP_SEQ` is odd meanwhile and the
  PE guards' handler waits on it, then retries the write. Each mapping's protection is read back
  with `PROCMAP_QUERY` (ioctl 0xC0686611 on /proc/self/maps, Linux 6.11+) and restored. Unit
  test with a writer thread running through 20 demote/promote cycles: no lost write, 40 faults
  retried. *Solid.*
- **Kernel writes do not fault, they fail.** A file read (DirectStorage `copying`, ReadFile)
  into a page without write access returns EFAULT (ERROR_NOACCESS); the title asserted
  (int3) in d2. Moves now wait (max 20 ms) for a count of kernel writes into umem memory to drop
  to 0. Unbounded, it hung d3: some thread was inside a counted ReadFile that did not return
  (probably a pipe), and the renderer waited with umem's lock held. Count only reads into umem
  ranges, and bound the wait. *Solid* (d2 crash, d3 hang, d4 clean).
- **Yield** (d1, d4, intro to world switch): 1.1-1.5 GB of GTT freed (274-373 pool chunks of
  4 MiB), 88-136 MB promoted back (22-34 promotions by a GPU use). Refusals: pinned (a buffer
  view, copy or other `locate` in the chunk) 3,470-5,261 attempts. Heap textures (110) are not
  eligible: heap BOs are 64 MiB shared or up to 1 GiB dedicated, and only a whole BO frees GTT.
  *Inconclusive* (two runs, neither reached the world).
- **Against the same build with demotion off** (d5), at the same point just before the switch
  (VRAM about 10.5-10.8 GB): the process's fdinfo drm-memory-gtt was 11.54 GB (d4) vs 12.47 GB
  (d5), and the device's mem_info_gtt_used 12.20 vs 13.24 GB, so about 1 GB less GTT. d5 too
  ended through memguard at the switch (812 MB). *Inconclusive* (one run each).
- Both runs, like the baseline tex-r21, ended at the world switch through memguard:
  MemAvailable fell from ~7 GB to 0.8-1.5 GB within 6-10 s while VRAM rose to 13 GB. Not caused
  by demotion (the baseline does the same). Demoted pages are shmem: swappable, but MemAvailable
  does not count them, so memguard sees no gain from them.
- **Through the switch, after live3's translation-pool fix (d346bfc8)** (d6 baseline, d7
  `VKB_DEMOTE=1`; same rebased build, 60 s of world each): **the switch survives in both**. The
  RAM collapse was the thousand translate processes, not memory placement. In the world:

  | | d6 (off) | d7 (demote) |
  | --- | --- | --- |
  | process GTT (fdinfo) | 12.45 GB | 11.60-11.82 GB |
  | device GTT | 13.19 GB | 12.36-12.59 GB |
  | VRAM (device) | 15.0-15.7 GB | 15.0-15.8 GB |
  | MemAvailable | 8.8-9.9 GB | 6.3-8.2 GB |
  | world fps | 0.9-2.2 | 0.9-1.4 |

  d7 demoted 1564 MB but promoted 804 MB back (201 GPU uses of demoted chunks in the world), so
  the net saving was 0.6-0.85 GB of GTT. Cost: 1.7 GB of CPU-detiled refills (12,032 uploads,
  none in d6) and less MemAvailable. 181 moves were skipped because a kernel write into umem
  outlasted 20 ms (one address). VRAM, not GTT, is the limit in the world now: both runs sit
  at 15.5+ of 16 GB. *Inconclusive* (one run each).
- **The memfd+RWP census does not answer the VRAM question for GPU-read memory.** Only memory
  that can sit in RAM for the census window can be measured that way, and that is memory the GPU
  does not read in place (demoted, converted textures only): it gains nothing from VRAM. Chunks
  the GPU reads in place cannot sit in RAM (their directory entry is 0, and every `locate` would
  promote them). Uses that fit: (a) at a promotion, a demoted chunk the CPU did not touch while in
  RAM could go to a VRAM BO rather than GTT (d7: 804 MB promoted); (b) discard candidates
  (untouched demoted pages). For GPU-read memory, PROT_NONE sampling stays the detector. Denser
  sampling on a candidate after a trial move to VRAM ("move, watch, move back on reads") would
  be the next step. That needs a BO-to-BO move with every alias and a GPU-idle point, or GPU
  writes are lost. *Solid* (from the mechanism).
- **Title CPU access probe** (`VKB_READ_PROBE=1`): 64 random 64 KiB pages (weighted by bytes)
  get PROT_NONE for 10 ms every 2 s, and faults go into umem's ring through the PE handler.
  d4 (intro, about 60 s): pool 1201 samples, 0 read; heaps the title asked VRAM for 250, 0
  read; heaps asked GTT 276, 1 read. A 10 ms window catches only pages read at least every few
  frames, so "never read" is weak evidence. It does say that no pool page is read every frame.
  Better: the exact census on demoted (memfd) pages with uffd RWP_ASYNC (prior-art.md). umem's
  dma-buf views are VM_PFNMAP, so sampling is the only way there. *Inconclusive*.

## Design: placement from the console's cost model (decided with the maintainer 2026-11-29, row 5a)

The goal is no heuristics. Placement follows rules taken from the console's own memory semantics. Measurement
only checks that the rules hold.

1. **The title's attributes are a contract.** On the console, unified memory has the same cost rules as our PC:
   - GPU-only (0x801) is not mapped for the CPU at all.
   - Write-combined (0x2404) is uncached: CPU reads are slow there too, so titles avoid them.
   - Cached CPU views (0x4, 0x2004) are cheap to read.

   So: GPU-only or WC → VRAM (CPU writes go through the write-combined BAR); cached CPU → GTT cached.
   A title tuned for the console already obeys this.
2. **The capability set of a physical page.** A page's set is the union of the views it is currently mapped
   through (viewspace.rs census). The cheapest CPU view decides: any cached CPU view → CPU-readable → GTT.
   Otherwise → VRAM. When the title remaps a page into a different set, umem migrates the page. The rule is the
   same for every title; only the observed mappings change.
3. **Our stand-ins count as hardware and obey the same contract.** HLE DirectStorage decode, Bink and texture fill
   replace console engines. They write results once (or have the GPU copy them) and never CPU-read GPU-only or WC
   memory. A debug mode maps VRAM pages write-only for our own code, so a violation faults at once instead of
   costing ~1000x silently (VRAM CPU read 0.02 GB/s).
4. **The hard case: CPU-readable and GPU-heavy → two copies.** Emulate unified memory like a cache:
   - The master copy lives in GTT, for the CPU.
   - A replica lives in VRAM, for the GPU.
   - Dirty tracking syncs CPU writes into the replica before GPU use. Reuse vkback's texture watch (it already
     tracks title writes: b1 19,392 textures watched, 706k writes reported).

   Upstream victory-gpu did this for everything (shadows, 89f040a48), because D3D12 forced it. We do it only where
   the capability set demands it. This is the only cost decision in the design: whether a replica pays off, driven
   by per-allocation counters, not guesses.
5. **The access census validates, it does not decide.** A one-off run (switch off by default) uses page protection
   to count CPU reads vs writes, with frequency (load / stream-in / per frame). It takes GPU reads vs writes from
   vkback's bindings (sampled vs storage/RT/copy destination). Two counters must stay healthy:
   - CPU reads landing on VRAM pages (target 0)
   - GPU-heavy pages left in GTT (replica candidates)

   A title that breaks the contract shows up in the numbers. Per-title overrides are allowed only as recorded,
   measured facts.

Placement does not change the picture, so this is console-parity neutral.

First data (placement b1, one 22 s window under load):
- Heaps placed by attribute (UMEM_PLACE=auto): GPU busy 52.6 → 43.6 ms per present (90 → 80 %).
  *Superseded 2026-11-29 (placement agent):* b1 refused 18,064 textures for the VRAM budget (b0: 0), so part of
  that drop is work left out. The clean pair is b0 against b3 below.
- The 6272 MB pool allocation is mostly seen through CPU and GPU views. Ever shown: cpu+gpu+both 5021 MB. Shown
  now: both 3448, cpu+gpu+both 1170 MB.
- Open: what those pages hold, and whether the CPU actually reads them or only maps them.

### Refinement: rare CPU reads are handled by migration on first touch (maintainer 2026-11-29, "general systems, not one-off tweaks")

No per-page or per-title judgement. Pages start where the contract puts them: GPU-only, WC and mapped-but-untouched
pages go to VRAM. While a page is in VRAM, the title's cached CPU views of it are PAGE_NOACCESS. The first real CPU
touch faults, and umem decides by fixed rule:
- CPU-only, or GPU rarely reads it → migrate the page to GTT and unprotect.
- GPU-heavy → GTT master plus a VRAM replica (step 4), synced by the write watch.
- Optional demotion back to VRAM after long CPU silence, with hysteresis.

This is the same model as NUMA balancing and CUDA unified memory. Cost: one fault plus one 64 KiB move per page, once.
The b4 census saw ~45 touches in 3,067 windows, so the cost is negligible.

Must get right:
- The migration on the faulting thread must be a GPU copy plus a short wait, never a CPU read of VRAM (64 KiB at
  0.02 GB/s ≈ 3 ms).
- The kernel writing into protected pages fails instead of faulting (b4 finding), so our HLE writers go through the
  one write helper (step 3).

The probe's counters stay as a permanent health line: faults, pages migrated, pages with a replica.

## Placement agent runs, 2026-11-29 (branch greenfield/placement, d91acc07b + 3bcb14b0a)

All prison, MEASURE=1 (build lock held), STABLE_STOP, PC under load (load average 7-10 except b2): measurements under
load, one run each, not performance claims. GPU busy from `<scratch>/cpu-perf-1/tools/gpuidle.py` (every timestamp
pair). Runs in `<scratch>/placement/runs/`.

| Run | Placement | GPU ms / present | busy | refused (VRAM budget) | let go idle | VRAM use/budget | boot to world | intro |
|---|---|---|---|---|---|---|---|---|
| b0-gtt | all GTT cached (main fe29947b2) | 52.6 | 90 % | 0 | 0 | 10,097 / 14,674 | 43 s | 30 fps |
| b1-auto | `UMEM_PLACE=auto`: 0x2404 heaps (2.2 GB) VRAM | 43.6 | 80 % | **18,064** | | 11,361 / 14,694 | 42 s | 30 fps |
| b2-wc | 0x2404 heaps GTT-WC (`UMEM_VRAM_MAX_MB=0`) | 51.5 | 91 % | 0 | **10,855** | 10,630 / 14,849 | 44 s | 30 fps |
| b3-wcpool | b2 + pool chunks of WC views in VRAM (768 MB, `VICTORY_UMEM_POOL_PLACE=space UMEM_VRAM_MAX_MB=1024`) | **44.9** | 82 % | 0 | 0 | 10,605 / 14,858 | 53 s | 30 fps |

- **b0 against b3 is the clean pair** (same refusals 0, let-go 0, load 7.3 / 6.8): -7.7 ms GPU per present. b3 changes
  two things (0x2404 heaps to GTT-WC and the WC pool allocation to VRAM); b2 alone is confounded by its let-go churn.
  *Inconclusive* (one run each); a repeat pair would settle which half gives it.
- b3 reached the world 9 s later (53 vs 43-44 s); the intro ran at 30 fps throughout, and 0 MB of cached CPU views
  landed on VRAM/WC chunks. One run under load: not judged.
- Picture gate on the b3 arm (bin-p3, `UMEM_PLACE=auto UMEM_VRAM_MAX_MB=1024 VICTORY_UMEM_POOL_PLACE=space`): prison
  PASS (g-prison, SSIM mean 0.83, EV -5.50 as the ref), boat PASS (g-boat, SSIM mean 0.79, EV -12.62 as the ref).
- **VRAM is the constraint**: vkback's line keeps 4 GiB of the budget free and counts all VRAM use, so title memory in
  VRAM shrinks the image arena (b1: 28 blocks and 18k refusals; b3 with 768 MB: 31 blocks, 0 refusals).
  `UMEM_VRAM_MAX_MB` caps umem's share until the line covers title memory and arena together (row 5).

### View-space census (b1, viewspace.rs)
- Title reservations for views: 0x801 GPU-only 24 GB at 0x700200000; its cached CPU mirror 0x4 24 GB at
  0x100200000 (title-0x600000000: the Bink planes); 0x2404 WC 3.4 GB at 0xfac900000; 0x2004 cached GPU 6.2 GB at
  0xe1f210000. Committed heaps: 0x2404 2.2 GB, 0x22004 1.7 GB, small 0x2004/0x4.
- Pool allocations (flags): 768 MB (0x280): only ever shown write-combined (669 MB) → VRAM by the contract.
  192 MB (0x280): only through the CPU space (185 MB). 6,272 MB (0x380): ever shown cpu+gpu+both 5,021, cpu+both 636,
  gpu+both 578 MB; shown now both 3,448, cpu+gpu+both 1,170, gpu+both 956, cpu+both 660 MB.
- A GPU-only view proves nothing about CPU use (the same pages have cached views); a WC view does: x86 maps no page
  WC and cached at once.

### Decode CPU cost (dstorage debug line, b0)
busy minus reading workers: ~4 cores for ~20 s at load and world entry (660 MB/s), BCPack ~1 core of it; < 0.1 core in
the settled world. Not a bottleneck in play: no GPU decoder. DirectStorage decodes into RAM already (19dbfa28).

## Placement by attribute is the default (merge-1129, 2026-11-29)

The b3 arm is plain code since the merge of test-1129b (greenfield/merge-1129 49d19a5d3): umem places commits by
the title's attributes (no `UMEM_PLACE=gtt` default; it was for the D3D12 path's CPU reads), the PE passes a 1 GiB
cap (`TITLE_VRAM_MAX` in victory-hle umem.rs) as umem's `vram_limit`, and pool chunks first shown through a
write-combined space go to VRAM. `UMEM_PLACE`, `UMEM_VRAM_MAX_MB`, `VICTORY_UMEM_POOL_PLACE` and
`VICTORY_UMEM_POOL_KIND` are gone; launchers that still set them set nothing.

- Evidence: b0/b3 above (-7.7 ms GPU per present, 0 refusals both); stream-spikes n1 (all GTT) against a1/a2 (b3 arm):
  boat drive 17.4 against 20.1 fps, first cutscene 13.8 against 16.8 fps; every ABBA of the chain (stream-spikes,
  dstorage, image-create, cmdpool-2, title-waits, vram-3) ran on the b3 arm (logs: `UMEM_PLACE=auto`, `placed by
  space: true`, umem line `vram 1 blocks 0 MB, gtt 11 blocks 2405 MB, gtt-wc 1 blocks 2199 MB`).
- Not evidence: the maintainer's play test of test-1129b (play/runs/1129-123923) ran with commits forced to GTT: its
  generated inner.sh (from struct-writer/inner-rt.sh) set `UMEM_PLACE=gtt VICTORY_UMEM_POOL_KIND=gtt` after the
  launcher's export (log: `UMEM_PLACE=gtt`, `vram 0 blocks, gtt 15 blocks 4612 MB`); only the pool's placement by
  space took effect there.
- Merge build (<scratch>/merge1129/bin, runner without those variables): umem line `umem: on (title GPU memory
  placed by umem by its attributes, VRAM title memory at most 1024 MiB)`, `vram 1 blocks 0 MB, gtt 13-14 blocks
  2413-2417 MB, gtt-wc 1 blocks 2199 MB | spills 1 ... errors 0`, pool errors 0, as the b3 arm. Prison and boat gates
  PASS against main's (all-GTT) references; boat stream-in b1 no device loss.
- **Open (no switch needed):** which half gives the gain, the 0x2404 heaps in GTT-WC (2.2 GB, spilled by the cap)
  or the write-combined pool allocation (768 MB) in VRAM; b2 alone was confounded by let-go churn. A repeat b0/b3
  pair and a split arm would settle it. The cap goes when one VRAM budget covers title memory and the arena (row 5).

## Title memory under GPU-written images is backed twice (rtmem, 2026-12-01)

- Boat start (<scratch>/rtmem/runs/r2, main f1fd83ee5 + census, `UMEM_MEMREPORT=1`): the title memory umem backs
  under vkback's GPU-written arena images (render target, depth, UAV; 980 of 1,188 with an address in `targets_at`) is
  **1,590 MB VRAM + 58 MB GTT cached**, each physical byte once (merged by backing address). It sits in the 0x2404 WC
  heap (0xd8a800000) and the 0x2404 WC view space (0xfac900000), i.e. in the memory the contract places in VRAM: about
  half of umem's 3,031 MB VRAM title memory. Our arena images (~4.0 GB) hold the same resources a second time.
- Texture copies' source ranges: 1.33-1.66 GB backed, all GTT cached, needed (the title or DirectStorage writes
  them); 0 MB overlap with the GPU-written ranges.
- GPU-written textures are not in `placed_at` (only `targets_at`, one id per address); the census uses `img_bytes`
  as the length. *Solid* for the order of magnitude (one run, every line identical); exact MB limited by those two.
- Structural fix candidate: bind GPU-written images in place over their title memory (umem's chunks export since
  #121), arena copy only where size/alignment/run do not fit. Open: whether anything reads those pages in place
  (texback writes a few back), and how many targets fit.
- Census code: worktree VIctory-wt/rtmem, branch rtmem 94bcc4d61 (`umem::Memory::backed_by_kind`, residency.rs
  `mem_report`); diagnostic, not merged.
- **Update (rtsize, 2026-12-01, <scratch>/rtsize/runs/s2-s3, branch rtsize 08ef77fc8):** the gap from ~4.0 GB of
  images to 1.7 GB backed is **title aliasing, not size**. Of 4,041 MB (our arena pieces): RADV larger than the title's
  data planes +47 MB net (518 images +59, 108 -11; `frame::texture::console_layout`); same title address overlap
  162 MB (312 pairs, 0 with the same description); reserved but uncommitted 0 MB; **the same physical pages under
  different title addresses 2,136 MB** (committed 3,831 -> backed 1,696). Device memory shared by pairs: 2,331 pairs,
  5,486 MB pairwise, 2,019 of them at different title addresses: transient targets time-sharing memory (few pairs
  bound in the same frame: 11-25). Only 6 pairs (61 MB) share a description, which is the stale-contents risk that
  `alias_at` (exact address) does not cover.
- rtmem's "208 images without an address" is wrong: all 1,188 have their own address; `targets_at` keeps one id per
  address, so the later image displaces the earlier ones (`Targets::own` now keeps each).
- So in-place binding could save up to ~4.0 GB VRAM (the arena share), not ~1.6 GB. 518 images (1,369 MB ours) do
  not fit in the title's data-plane size; 670 (2,672 MB) do; alignment/run not measured yet. Aliasing in place
  needs UNDEFINED/clear on first use after a switch, as the title does on the console.
- Census: `UMEM_MEMREPORT` memory line "GPU-written arena images ..." (vkback rtsize.rs, umem census.rs `under`/`pieces`);
  ~1.2 ms per report (median, max 4.9 ms) on the renderer thread.

## Chunks without export: the title's CPU views mmap the driver's DRM fd (rtinplace, 2026-12-01)

Not on main: this describes branch greenfield/rtinplace (not merged). Main still exports its chunks (OPAQUE_FD).

- **Why chunks must not be exported for render targets in place** (*Solid*, RADV 26.3.1 source + probe
  <scratch>/rtinplace/probe/probe.c under VVL): an image bound to exported memory must declare the handle type
  (VUID-vkBindImageMemory-memory-02728). RADV then (a) requires a dedicated allocation for every external image whose
  tiling is not LINEAR, whatever the handle type (radv_device.c `requiresDedicatedAllocation = external_handle_types &&
  tiling != LINEAR`, VUID-01445; the reason is the BO metadata `radv_GetMemoryFdKHR` writes for importers), and (b)
  turns DCC and HTILE off for every external image (radv_image.c `radv_use_dcc_for_image` unless DRM-modifier tiling,
  `radv_use_htile_for_image` requires `!external_handle_types`; RADEON_SURF_SHAREABLE). Sparse + external images are
  refused (radv_formats.c `get_external_image_format_properties`). LINEAR + OPAQUE_FD binds cleanly, but depth cannot be
  linear (FORMAT_NOT_SUPPORTED for D32, D32S8). OPTIMAL colour and depth on plain memory at an offset: clean.
- **How the CPU views work without export** (*Solid*, probe alias.c): plain HOST_VISIBLE memory, vkMapMemory once; the
  kernel's description of that mapping (`PROCMAP_QUERY` ioctl on /proc/self/maps, Linux 6.11+) names the render node
  and the BO's mmap offset; `mmap(MAP_SHARED|MAP_FIXED)` of RADV's own render-node fd at that offset works at any
  further address, coherent both ways. Dead ends: `mremap(old, 0, ...)` duplication fails with EFAULT (TTM mappings are
  VM_PFNMAP/VM_DONTEXPAND); our own `open()` of the node cannot map the offset (EACCES: DRM grants mmap offsets per open
  file); VK_EXT_map_memory_placed maps whole memories only on RADV (`memoryMapRangePlaced` unsupported).
  **The DRM fd maps only from a BO's first page** (amdgpu's mmap is `drm_gem_mmap`, an exact lookup of the object's
  offset: EINVAL for offset + 64 KiB). A piece further into a chunk is mapped together with the bytes before it at a
  free address, moved to the title address with `mremap` (same size: a move, which VM_PFNMAP allows) and the prefix
  unmapped. Cost (umem bench, release): re-pointing a 64 KiB CPU view 7-9 us against 3-4 us through the dma-buf.
  The fd is matched by the node file's st_dev/st_ino (what /proc reports, 0:9 here), not the char device's st_rdev.
- **This depends on RADV/libdrm internals, outside the Vulkan spec but not against it:** libdrm `amdgpu_bo_cpu_map`
  mmaps the device fd at the BO's offset, and we find that fd (by device number, and by mapping a test allocation both
  ways) and the offset through /proc. The validation layers see nothing of the extra mappings. A driver that does it
  differently fails umem's setup check (`chunk.rs` `Mode::pick`) and umem exports its chunks as before (loud line at
  start; render targets then stay in the arena). `UMEM_CHUNK_EXPORT=1` forces that fallback (rule 41).
- Code: greenfield/rtinplace 3273b3716 (umem `chunk.rs`; `make_linear_in_place` on plain memory: no external info,
  PREINITIALIZED -> GENERAL keeps the contents per spec). Validation runs: <scratch>/rtinplace/report.md.
- Reference for aliasing once targets are in place (vkd3d-proton command.c): an enhanced texture barrier with
  LayoutBefore UNDEFINED becomes an oldLayout UNDEFINED transition (discard; metadata initialised), with or without the
  DISCARD flag (FIXME there); a legacy aliasing barrier is only a memory barrier, and the UNDEFINED transition is
  deferred to the activating full-subresource command (full clear, full CopyResource, Discard).

## Fork hints from issue #17 (VIctory-xmem, a contributor's RX 9070, 2026-12-01): page churn and texture slack

Measured on the xmem fork's D3D12 path, not on greenfield: hints for our placement and arena design, not facts about
umem/vkback.
- **"Never CPU-touched" does not mean "won't be touched".** Pages moved to VRAM by its residency went back down
  because the CPU touched them: prison cell 17-19 % of moved pages in 7 min, open world 55 % (20.2k of 36.5k);
  very few within 1 s, most after 30 s to a few minutes; the "seen, never touched" source churns as much (10.1k of
  20.5k). A longer quiet period before moving would catch little. Fps: cell +10 %, open world equal with worse 1 %
  lows. For our placement (step 4 of the design above): a page's past CPU silence is a weak predictor in streaming
  scenes; measure churn before moving pages on that basis.
- **Texture-pool slack:** 64 MiB blocks left ~3.3 GB of slack; 16 MiB blocks + best fit + compaction of sparse blocks
  (GPU copy, descriptor swap) brought it to ~100 MB in the cell (VRAM peak -1.2 GB, fps unchanged until residency
  used the room: +6 %), but 1.3 GB while driving (streaming outpaces compaction) and stutter when compaction starts.
  Our arena: 0.8-1.1 GB free in 32-34 blocks in the boat start (`memory:` line), 256 MiB largest free range.
