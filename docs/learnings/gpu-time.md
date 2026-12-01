# GPU time per present on the settled cell (gpu-2, 2026-11-27)

Branch `greenfield/gpu-2` (worktree `<checkout>`), off greenfield/main 4fd2fc72. Runs,
scripts and microbenchmarks in `<scratch>/gpu2/` (`run.sh`, `settled.py`, `probe/`). Earlier GPU work:
perf-spikes.md hand-off 6 (clamp prologue, 62 -> 34 ms).

## Current state

- **Correction (2026-11-28, cpu-perf-1.md):** every "GPU ms per present" and "GPU busy %" below that came from
  `<scratch>/gpu2/settled.py` is too low by about a quarter. The script keeps only serials that have a `submit`
  line in the lat trace, and the submission thread merges batches under one line. With every timestamp pair
  (`<scratch>/cpu-perf-1/tools/gpuidle.py`) the baseline g1 reads **42.2 ms GPU per present, 67 % busy**, not 33.5
  and 52 %; sysfs `gpu_busy_percent` agrees with the higher figure (g1's own gpubusy.txt, last 15 s: 66 %; today's
  runs 69-76 %). Differences between
  arms measured the same way may still hold. The per-pass table (gpuprof) is not affected.
- Baseline g1 (main 4fd2fc72 + gpuprof tags): **33.5 ms GPU per present**, 15.6 fps settled (CPU-bound at ~64 ms),
  GPU busy 52 %, GTT budget 15.9 GB. Per frame ~14.5k ops (4.4k dispatches, 5.0k draws, 5.1k ExecuteIndirect),
  712 title barriers (all `BarrierGroupsFull`), ~830 barriers, 128 clamp prologues, 18 submits.
- **No pass or shader dominates.** 205 lists; the costliest pass is 2.4 ms (852 dispatches). The frame is a long
  tail of small ops plus ~15 single compute dispatches of 0.3-0.8 ms. Table: `<scratch>/gpu2/g1-table.md`.
- Ruled out by measurement (details below): DCC / image flags, L2 flushes from global barriers, clamp batching,
  t254 directory and indirect scratch in VRAM.
- **Biggest single dispatch: the ray walker f22a76fc (1.0-2.7 ms), slow from one directory lookup + waterfall loop
  per title load by address** (gpu-3, below: "Title memory by address"). A shared lookup per address register pair
  is 3-13x faster in a probe. Buffer device addresses are slower (ruled out). *Made (memflat, greenfield/memflat):*
  the real reason for one waterfall per dword was the writable view; with read-only copy views and one lookup per
  run, f22a76fc's hot-path loops drop 376 -> ~105 offline (below, "memflat", code 14d9ea28). GPU A/B pending.
- **Fixed:** dynamic state re-recorded at every draw (2a3ab95c): -2.0 ms GPU per present in two same-binary A/Bs (33.9 -> 31.9 on 4fd2fc72, 33.7 -> 31.7 on cf6c589a; below).

## Measuring

- `<shot>.gpuprof` (live.rs) now also reports `gpuprof pass N list L (title id): ms in ops, pipelines; targets;
  top pipelines` (top 40) and `gpuprof list L: ms in ops` for every list (gpuprof.rs `ProfTags`, 38454e1b). A pass
  is a render pass instance (targets' formats and size) or a run of one op kind between render passes.
- The marks serialise the profiled frame: 40.8 ms in marked spans against 33.5 ms unmarked, so overlap is small
  (~18 %); the ranking holds, the sums are upper bounds. The "sync" class (7.1 ms in 14.7k spans, 0.48 us each) is
  mostly the marks' own cost per op.
- The direct-mode clamp prologue (sync.rs `clamp_prologue`) has no marks: its GPU time is not in gpuprof. The
  microbenchmark below covers it.
- `run.sh` with `PROF=50 STABLE_MIN=55 EXTRA_ENV="VKB_LIVE_SHOT=<run>/shot"` profiles one frame at world+50 s and
  still ends on STABLE_STOP.

## Ruled out

- **DCC (colour compression) is on for vkback's images; no format list or usage change is needed.** *Solid.*
  On GFX12, RADV's DCC does not depend on MUTABLE_FORMAT, format lists, STORAGE usage or layout:
  `radv_are_formats_dcc_compatible` returns true for gfx12 (radv_image.c), `gfx12_enable_dcc` is set for every
  non-linear surface (ac_surface.c), and compression is a per-BO page attribute set for VRAM without CPU access
  (radv_device_memory.c `RADEON_FLAG_GFX12_ALLOW_DCC`; vkback's arena uses memory type 0, DEVICE_LOCAL only).
  Microbenchmark `probe/rt` (200 fullscreen constant-colour draws, 3840x2160): RGBA16F 8.13-8.15 ms for all eight
  flag sets (vkback's MUTABLE + STORAGE + GENERAL, format list, plain, ATTACHMENT_OPTIMAL, dedicated), i.e.
  1.6 TB/s effective against 0.64 TB/s raw, so compression is active in all of them; RGBA8 3.5-4.1 ms with no
  ordering by flags. parity.md's "format list missing: possible DCC loss" does not apply to this GPU.
  Not true on GFX11 and older (RADV disables DCC for mutable formats without a compatible list there).
- **L2 flushes from vkback's global barriers:** none on GFX12. `radv_image_is_l2_coherent` is true for gfx12
  ("Everything is coherent with TC L2") and `can_skip_buffer_l2_flushes` holds, so MEMORY_READ/WRITE barriers only
  invalidate L0/K$ and wait for the source stages. *Solid* (source read, mesa-26.3.1).
- **HTILE in GENERAL:** depth images keep TC-compatible HTILE in GENERAL (`radv_layout_is_htile_compressed`), and
  `RADV_DEBUG=img` shows a HiZ surface for vkback's D32/D32S8 flags. *Solid* (source + probe `probe/dcc`).
- **Batching the ExecuteIndirect clamps:** `probe/cl`, 128 prologues of 40 clamps with a compute-to-indirect barrier
  each: 0.37 ms as one (1,1,1) dispatch per clamp (vkback), 0.34 ms as one 64-wide dispatch per prologue. The clamps
  cost ~0.4 ms of GPU a frame; batching saves 0.03 ms (it may still save CPU recording time). *Solid.*
- **t254 directory and indirect scratch in BAR VRAM** (`VKB_ROOT_VRAM=1`, g3 against g1, same build, GTT budget
  15.90 / 15.90 GB): 33.8 against 33.5 ms GPU per present. No gain in the live frame either (replay: no difference,
  handoff-vkback-batching.md). *Inconclusive* (one run a side, inside the noise).
- **GPU-only title heaps in VRAM:** not testable this way. A one-run A/B that put heaps with the console attribute
  0x800 in VRAM (g2) placed 0 blocks there: every umem heap in the cell is 0x2404/0x2004-class. The GPU-only 0x801
  memory is the page pool, which our CPU DirectStorage decode writes (memory-placement.md), so it cannot simply go
  to VRAM. The toggle was not kept. What GPU reads of title buffers over PCIe cost is still unmeasured.
- **Barrier scopes:** 950 of the ~1,300 barrier entries in a frame are ALL_SHADING -> ALL_SHADING (mostly UAV ->
  UAV, from a textures-5 trace), so the title's own scopes are as wide as vkback's global barriers; narrowing them
  to the title's SyncAfter would move RADV's wait point from PFP to ME only. Not measured; small expected gain.

## Dynamic state per draw

- **Every draw re-recorded nine dynamic states** (viewport, scissor, stencil reference, blend constants, depth
  bounds, depth write, stencil write mask, topology, restart). RADV marks a state dirty on each vkCmdSet* call
  without comparing values (radv_cmd_buffer.c `radv_cmd_set_viewport`, `radv_cmd_set_stencil_reference`, ...) and
  writes the context registers again before the draw (`radv_emit_viewport_state` uses plain
  `radeon_set_context_reg_seq`), so every draw rolled the context. vkd3d-proton sets them only when dirty
  (command.c:8405-8464).
- Fix 2a3ab95c (pipestate.rs `DynSet`): skip values the command buffer already holds; reset with each new command
  buffer (bind cache reset) and forget topology/restart at mesh draws. `VKB_DYN_CACHE=0` = old recording.
- Result: g1 33.5 -> d1 31.9 ms GPU per present (same GTT budget 15.90 / 15.93 GB); the profiled frame's draw class
  11.4 -> 9.2 ms (g2/g3, other builds of the same base: 11.5 / 10.8). A/B on the same binary (d1 on / d0b `VKB_DYN_CACHE=0`, GTT budget 15.93 / 15.91 GB): **31.9 against 33.9 ms GPU per present**, draw class 9.2 against 11.4 ms. Again on merged main cf6c589a (m1 on / m0 off, same binary, GTT budget 15.90 / 15.91 GB): **31.7 against 33.7 ms**, draw class 9.6 against 11.3 ms. *Solid* (two A/B pairs on two bases, -2.0 ms each). Picture at world+40 (s1, cache on) against s0 (main binary): same frame except the collar, where s0 shows a dark band and s1 a white collar; maintainer run int/n13 (same character, main without this change) shows the white collar too, so the band is a transient on s0's side, not this change (`<scratch>/gpu2/collar-s0-s1.png`, `collar-others.png`). *Inconclusive* (one shot a side); a repeat pair would settle it. d0 (cache off) lost the device at present 1958 (known class, binds.txt kept, reported).
- Same class, not fixed (rule 21): vertex buffers (`cmd_bind_vertex_buffers2` per slot) and the index buffer are
  bound again at every draw (lib.rs draw path). They dirty VBO descriptors and index packets, not context
  registers; gain unmeasured. Push constants per draw are needed (root data).

## Long tail (maintainer's follow-up, not finished)

- **Barrier groups: almost all needed.** Of the 714 `BarrierGroupsFull` calls in a frame (textures-5 trace t26),
  681 have at least one entry that orders a write; 20 are all SyncAfter=NONE or read -> read and 13 more add only
  SyncBefore=NONE entries. vkback already emits one barrier per run of consecutive groups (`need_barrier`), which is
  what vkd3d-proton's batching gives; emitted barriers (~690 a frame from the title) are about one per group because
  ops separate them. Skipping the 20-33 read-only groups would cut ~3-5 % of the barriers. *Solid* (count), gain
  not measured; not done.
- **RGP capture on the merged build failed** (r1): RADV consumed the trigger but wrote no .rgp; the log has
  "radv/amdgpu: failed to set new pstate. (-16)" (EBUSY setting the stable power state SQTT wants). Retry when
  nothing else holds the pstate, or check `power_dpm_force_performance_level`. MESA_VK_TRACE also disables vkback's
  pipeline cache, so the frame runs at ~10 fps while pipelines build: capture later than world+52.
- **RGP since the second device went** (issue #35, RX 6800, Mesa 26.3.1, stock): `MESA_VK_TRACE=rgp`,
  `MESA_VK_TRACE_TRIGGER=<file>` (each touch of the file captures one frame; touch it 150 s or more into the world),
  `RADV_THREAD_TRACE_INSTRUCTION_TIMING=true`. The `.rgp` goes to /tmp, 0.5-0.9 GB a frame. If a process still holds
  two Vulkan devices, the second gets the pstate EBUSY above and captures nothing; issue #9 has a RADV patch for
  that case (`radv_sqtt.c`: go on when the performance counters are busy). Captures run at profile_peak clocks
  (~1.5x longer times).

## Title memory by address (gpu-3, 2026-11-27)

Probe `<scratch>/gpu3/probe/ba` (`ba.c`, `chase.comp`; `BA_ROBUST=1` turns on robustBufferAccess2 as umem does,
`BA_PLACE=gtt` puts the "title memory" in GTT, `BA_MODES=` picks modes): 1M lanes chase 32 steps of 64-byte nodes,
16 dword loads a node, through a 64 KiB-page directory into 8 copies, as `lower.rs` `memory()` / `memory_flat()` do.
Results in `out-*.txt` next to it. Static census, `<scratch>/gpu3/sh` (native console ISA vs RADV stats of the live
translation, `tab.sh`).

- **Only 14 compute shaders use the directory (t254)**, in the settled cell's shader cache (2,576 shaders,
  `root_srvs` contains 254 in meta.json); all are ray programs that walk structures (native `image_bvh64_intersect_ray`
  + `global_load_dword`). One of them, **f22a76fc, is the costliest single dispatch of the frame**: 1.00 / 1.05 ms
  (gpu2 m1, d1) and 2.66 ms (gpu3 x1-loaded) in gpuprof. 3592426e (0.51 ms in g1) is the other big one. *Solid* (census, three gpuprof frames).
- **Why they are slow: one directory lookup and one waterfall loop per title load.** `memory_flat` looks up the
  address including the instruction's immediate offset, so `global_load_dword v, v[2:3], off offset:16/20/24/...`
  from the same register pair each get their own lookup (different SSA), and ACO wraps each non-uniform SSBO load in
  its own `readfirstlane / s_load_b128 / s_wait_kmcnt` loop. f22a76fc: 99 native `global_load_dword` -> 402
  `buffer_load_b32` in 381 waterfall loops, 3,579 -> 11,543 real instructions (3592426e: 6,905 -> 20,797, 671 loops).
  The other slow dispatches expand 1.05-1.5x only (2dc364df 1.53, 940c2635 1.40, ce30cb33 1.19, df11dcd0 1.05).
  *Solid* (ISA counts).
- Probe, VRAM, robustness on (lanes per node 64 / 8 / 2 / 1): **today's pattern** (lookup + note per dword) 0.85 /
  2.65 / 14.5 / 27.5 ms; **one lookup per node** 0.28 / 0.51 / 1.20 / 2.15 ms: 3x to 13x faster, the more the
  lanes of a wave diverge. The missing-page note's branch costs nothing (lookup per dword without it: 0.71 / 2.41 /
  15.0 / 30.5). In GTT the divergent cases are 14x apart too (77 vs 1,108 ms at 2 lanes a node). *Solid*.
- **Exact form that keeps the gain:** one lookup at the base address (register pair without the immediate offset),
  every load of the group at `start + within + offset`, and lanes whose `within + offset` leaves the base's 64 KiB
  page fixed up with their own lookup **after all of the group's loads** (0.37 / 0.54 / 1.21 / 2.15 ms). Fix-ups
  placed right after each load (in a branch) split the group again into one waterfall per load (0.54 / 1.46 / 13.6 /
  25.9 ms): NIR's non-uniform lowering only shares a loop between adjacent accesses with the same index. Not
  implemented: needs `memory_flat` to keep one lookup per address register pair and defer the crossing fix-ups to
  before the first read of the loaded registers (victory-shader `lower.rs`, a translator change).
- **Ruled out: buffer device addresses for title memory.** Loading through a 64-bit GPU address (directory entry =
  the copy's address, or one sparse-window range at base + address) is *2x slower* than the SSBO path once the lanes
  of a wave read different nodes (VRAM, 1 lane a node: 5.3 ms vs 2.1-2.4 ms; GTT 271 vs 153 ms), and only ~10 %
  faster when a wave shares a node. On RDNA4/RADV `global_load` of scattered addresses loses to `buffer_load`
  here. *Solid* (probe), so sparse windows are no reason to switch the translator to raw pointers.
- **robustBufferAccess2 stops RADV from merging dword loads** (`nir_opt_load_store_vectorize` with
  `robust_modes |= ssbo`, radv_pipeline.c:305-311): the probe's 16 dword loads stay 16 `buffer_load_b32` with it
  and become 4 `buffer_load_b128` without; +75 % when a wave shares a node (0.26 -> 0.46 ms), nothing measurable when
  lanes diverge. Only matters where the translation splits loads into dwords (the by-address path); descriptor
  buffer loads keep their vector width (2dc364df: 21 `buffer_load_b128` for 9 native dwordx4). Per-pipeline
  `VK_EXT_pipeline_robustness` could lift it for these 14 shaders; not tried (the console bounds-checks its
  buffer loads, so dropping robustness elsewhere would change results).
- **RDNA4 compiler crash lead (belobug f9623872, "a size query is not reused"):** AMD's Windows compiler
  (amdxc64) crashed on 29 `CS_RaytracingResolve` pipelines when victory-shader's REUSE pass merged two
  `getDimensions`. vkback compiles through dxil-spirv + ACO, not amdxc: in w1/b1/a1 (gpu-3, 5,000+ compute
  pipelines) no pipeline failed; the only "compute pipeline unavailable" reason is "being made (pipeline on a
  worker, the frame's wait budget spent)", and the only skip is the structure builder (on purpose). *Solid* for our
  path; no port needed.
- Subgroup size (84ccf3e7): same binary, `VKB_WAVES=64` (old) a1 32.1 ms GPU per present against default w1 33.3 /
  b1 32.3 ms (run order w1, a1, b1; GTT budget 15.91 / 15.91 / 15.92 GB): no gain. *Inconclusive* (one run off, the
  two on-runs 1 ms apart). The vertex/index bind cache (e50ec3e4) is not measured yet; x1 (gpu-3, 18:28) ran while
  the machine was loaded (load 13.7, 9.6 fps) and is not usable for the A/B.

### memflat (2026-11-27, branch greenfield/memflat)

- **Why every title load had its own waterfall loop, even with a shared handle:** Mesa's
  `nir_lower_non_uniform_access` (mesa-26.3.1, `add_non_uniform_instr`) puts accesses with the same handle in one
  loop only when `nir_intrinsic_can_reorder` holds, i.e. the SSBO is NonWritable. `memory()` made every copy handle
  a raw UAV (dxil-spirv binding 5, writable), so f22a76fc's BVH node reads (one handle per 64-byte half since the
  translator first had them) still got 1 `buffer_load` per loop: 376 loops, all of 1 load (ACO assembly of
  `radvstats`). gpu-3's probe used `readonly` copies, which is why its mode 4/9 shared one loop. *Solid* (source +
  ISA). (`s_and_not1_wrexec` back-edges counted; `<scratch>/memflat/count.sh`.)
- **Fix 1, read-only views:** vkback writes every copy's view in bindings 4 and 5 (directory.rs `sync_memory`), so a
  load may use the SRV handle (props 11, binding 4, NonWritable): same descriptor bytes, same robustness range,
  same null slot. Only in programs with no `global_store`/`global_atomic` and no spilled table (the builder stores
  by address, and is coherent). Host setting `emit::set_memory_read_views` (vkback's translate-dir only; the D3D12
  path has one descriptor per slot and keeps the UAV). shortcut, not proven: a UAV store over title memory and a
  later by-address load of the same bytes in one thread could be reordered; the 14 t254 programs store only through
  typed UAVs and a counter.
- **Fix 2, one lookup per run** (`lower/memory_flat.rs`, design above): consecutive `global_load_*` (only `s_nop`/waits
  between) reading the same address-register values under the same guard take one lookup at the first load's address;
  each load at `byte + (off - off0)`; for each later load, lanes with `within + d` outside [0, 64 KiB) load again
  through their own lookup, after all loads (probe mode 11). Same for the 16-byte groups of an `s_load_dwordx8/x16`
  by address. Bit-identical: where the page is the first load's, the byte equals today's; crossing lanes take
  exactly today's path; the missing-page notes write the same values (fewer duplicates).
- **Offline, ACO (radvstats, pipeline creation only), 9 slow shaders of gpu-3** (`<scratch>/memflat/{base,expA,new,new-off}`):

  | shader | instructions | waterfall loops (static) | loads per loop |
  |---|---|---|---|
  | f22a76fc before | 16,137 | 376 | all 1 |
  | f22a76fc read-only views only | 13,699 | 135 | 12x15, 4x10, 3x20, 2x6, 1x84 |
  | f22a76fc both (default) | 13,944 | 135, of which 30 are fix-ups behind an off-page branch | 9x5 (the 5 runs), 12x15, ... |
  | 3592426e before / after | 29,029 / 25,522 | 668 / 284 | |

  Hot path of f22a76fc (fix-ups skipped unless a lane crosses a page): ~105 loops instead of 376, ~61 directory
  loads instead of 91. The other 7 shaders are unchanged. `VKB_MEMFLAT=0` gives byte-identical SPIR-V to the old
  translator for all 9. *Solid* (static counts); GPU time not measured yet (`<scratch>/memflat/abba.sh`).
- **Same class, not fixed (rule 21):** `intersect.rs` `bvh_second_half` still makes its own lookup at +64 for a
  128-byte node (fxceless f299fba1 reads it through the first half's view when on the same page; there the loads sit
  in other blocks, so a shared loop needs more than this change). fxceless's `memory_near` (same commit, fxceless/main)
  shares lookups across a block with a page compare and a branch per load: per gpu-3's probe that keeps one
  waterfall per load (mode 10); not ported. avatarmanz ffe310eb / ca48fbea are about descriptor waterfalls over the
  console's own loops (per-lane table offsets), not memory by address: no overlap.
- Not done: per-pipeline `VK_EXT_pipeline_robustness` to merge the dword loads (gpu-3 item c), and a CPU check of
  the bytes (no lavapipe installed).

## Open / next steps

**Hand-off gpu-3 (2026-11-27 ~20:50).** Branch greenfield/gpu-3 = 84ccf3e7 (subgroup size as vkd3d-proton) + e50ec3e4
(vertex/index binds only where changed) + merge of greenfield/main 2d4f44a9; vkback 65 tests pass, both sides build
(binaries `<scratch>/gpu3/bin-m2`). Runs `<scratch>/gpu3/run.sh` (now holds the build lock and copies START saves),
`prof-ab.sh`, `abba.sh` (ABBA of X = default, O = `VKB_WAVES=64 VKB_VB_CACHE=0`, same binary; set bin-m2).
Next, in order:
a. ABBA x1 o1 o2 x2 on bin-m2 (4 short settled runs, gpuprof at world+50): answers both commits; drop the switch
   whose answer is "no gain" (rule 17) or keep the code if it is neutral and mirrors vkd3d-proton.
b. Translator: one directory lookup per address register pair (`lower.rs` `memory_flat`): for a run of adjacent
   `global_load_*` on the same VGPR pair (no write to the pair in between), look up the base address once, emit
   all loads at `start + (lo & 0xFFFF) + offset`, then for each load a fix-up branch for lanes whose
   `(lo & 0xFFFF) + offset` leaves [0, 65536) (their own `memory()` lookup), placed after the whole run. Probe
   mode 11 is the target form. Check with radvstats (`<scratch>/gpu3/tools`, `sh/stats-*`): f22a76fc's waterfall
   loops (381) should drop to about the number of address pairs. Then a gpuprof A/B on the walker.
c. Optional: `VK_EXT_pipeline_robustness` storageBuffers off for the 14 directory shaders only, if b leaves dword
   runs unmerged (measured +75 % on coherent waves in the probe).

1. Measure with RGP (overlap, context rolls left, wave occupancy) on a d1 build: the serialised marks cannot show
   overlap, and ~5k mesh indirect draws of ~20 us each ran one at a time in r1.
2. Vertex/index buffer binds only when changed (above).
3. *Partly done (gpu-3):* the ~15 single compute dispatches of 0.3-0.8 ms (2dc364df, 940c2635, ce30cb33, f22a76fc, 34fb51b8, 3592426e,
   df11dcd0): compare their translated SPIR-V against the DXIL (VGPR count, waterfall loops, t254 address
   translation per access). This is the translator's cost, not the backend's.
4. GPU reads of title buffers over PCIe (all title memory is GTT): still unmeasured; needs the page pool's 0x801
   memory in VRAM, which needs DirectStorage to decode into RAM staging first (memory-placement.md rule).
5. Context rolls from pipeline binds: not measured.
