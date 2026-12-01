# Fork comparison for greenfield (2026-11-27 ~20:30, maintainer, read only)

No fork has a Vulkan/vkback path (0 commits under greenfield/, *vkback*, *vulkan* on origin, fxceless, avatarmanz,
slaktarn, belobug, dexnom, trustno1). All forks are D3D12. What carries over to greenfield is the **shared crates**:
`victory-formats` (detile, BCPack, layouts) and `victory-shader` (the DXIL generator vkback feeds to dxil-spirv), plus
victory-gpu logic to mirror.

Fork commits under the shared crates that greenfield/main (2d4f44a9) lacks (by hash; some are cherry-picked under
other hashes — check with `git log --cherry-pick --right-only greenfield/main...<fork>` or by subject first):

| Fork | formats | shader |
|---|---|---|
| origin/main | 11 | 106 |
| trustno1/main (VIctory-NVIDIA) | 19 | 103 |
| dexnom/main | 10 | 63 |
| fxceless/main | 3 | 24 |
| belobug/a-publier | 1 | 14 |
| avatarmanz/main | 1 | 12 |

## Candidates for the texture item (plan Next 2), all apply clean onto greenfield/main (merge-tree check)
- **6726920a** (trustno1, from fxceless 06702fe8 / upstream PR #3111) BC7 via BCPack: modes 0-3, 6, 7 with nonzero
  control bits 4:3 swapped channel precisions and dropped the p-bit; only modes 4/5 have rotation. greenfield decodes
  BCPack with the same crate (victory-formats/src/bcpack.rs), so wrong BC7 colours apply to vkback too. Strongest lead.
- **320c93a3** (trustno1, after victory-amd bddfb4a5) a texture with only its smaller mips present detiles from its
  start: streaming textures arrive smallest-mips-first, so this may be part of "wrong while streaming".
- d2855055 reject overlapping depth slices; 76e18849 reject multisampled linear layouts (robustness).

## Shader correctness candidates not found in greenfield/main by subject (verify, then cherry-pick)
- origin 4f57f46f cube samples with gradients take their level from the gradients
- origin 77fd8195 cube-map face coordinates read denormals as zeros
- origin 77053a0c accuracy fixes for discards, f16 rounding, denormals, med3, signed zeros
- origin 2286e038 key immediate sampler slots by descriptor words and comparison mode
- origin 4a53da72 a loop that leaves to a no-output end is no discard
- trustno1 41b4a056 early depth test kept (VICTORY_EARLY_DEPTH, off; plan Next already lists early depth)
- fxceless cd935520 (20:3x sync) open water without dark patches: water light's tile lists take a slot per lane
  (victory-shader emit/water_tile_slots.rs, shared crate; may matter on 64-lane console waves on our card too).
Found under other hashes (probably in main): 31f662bc (~9a6c829d), 8177c4fa (~1c8dd315), 6acade55 (~011735ff).

## Streaming / memory ideas from forks (D3D12-side, mirror the idea)
- dexnom 5f4c3df4: global mapping lock -> range lock (same class as streaming-4's umem lock commits); upload starvation.
- fxceless 3461f52f VICTORY_GPU_DETILE: detile on the card in a list prelude (byte-exact vs CPU) — vkback already has
  detile.comp; boat's texback runs it in reverse.
- belobug 7e82cf51 texture store detile on its own thread (world-entry dip only, per streaming-4).
- trustno1 dd330794 "Streaming, copy queue, texture pools and a shader cache that survives rebuilds".

Each merge into greenfield needs a screenshot run (AGENTS.md rule 24) and, for shader changes, TRANSLATOR_VERSION bump.

## tex-fork results (2026-11-27, tex-fork agent, CPU only; no game run yet)

Branch `greenfield/tex-fork` off greenfield/main 2d4f44a9 (worktree <checkout>):

| Commit | From | What |
|---|---|---|
| 0c8c83ce | trustno1 6726920a (fxceless 06702fe8) | BCPack BC7: rotation bits only for modes 4/5 |
| 7bd651a0 | origin 77fd8195 (hand-port, lower.rs hunk) | v_cube* coordinates flushed (ftz) before pick/negate; TRANSLATOR_VERSION 4 -> 5 |
| ec05cb08 | 320c93a3 + d2855055 + 76e18849, into greenfield/frame/src/tiling.rs | held textures detile from their start on the CPU; overlapping depth slices / linear MSAA refused |

**BC7 fix is a no-op on the game's data.** victory-hle's dstorage always decodes with `Tables::builtin()`
(bcpack-tables.bin). Of its 512 ctrl7 words (285 used: modes 0-3 x64, 0 x16, 4 x8, 5 x4, 6 x1) and 255 BC7
dictionary controls (mode 6 x251), none has mode 0-3/6/7 with bits 4:3 set, so `rotation()` returns what the
old code did for every block the title can produce: 0 changed blocks (proof by table scan, no decode needed;
no before/after PNGs since there is no difference). Kept as the spec-correct guard. **BCPack BC7 is not the
cause of the garbled textures.**

**vkback does not use victory-formats' texture.rs.** greenfield/frame/src/tiling.rs is a copy ("ported
unchanged ... minus its tests", rule 3 duplicate). 320c93a3, d2855055 and 76e18849 were already in
victory-formats on greenfield/main (content check 45/45, 33/33, 14/14 added lines) but not in the copy.
The 320c93a3 gap is a real vkback bug: `TextureInfo::hold_from` shrinks `tiled_bytes` to
`bytes_from(read_from(first))`, live.rs (`info.detile(&tiled).ok()`, ~live.rs:1448) reads exactly that much for the
CPU detile of memory outside umem, and the copy's detile demanded the whole `Layout::size`: TooSmall, dropped
silently by `.ok()` (rule 5). The GPU path (`detile_runs` -> `runs`, passes the whole size) was fine. How many
textures take the CPU path in play is not measured (needs a run: count `hold_from != 0` with umem kinds empty).
The other texture.rs fork commits missing from the copy are tests or perf only (2ad0a1ef's MAX_EXTENT,
7078f1e7's checked offsets are in).

**Shader candidates (content check against greenfield/main, not subject):**
- 4f57f46f cube gradients: present (greenfield took it from dexnom 921d8d3b; lower.rs `63 if kind == 5`,
  emit/cube_lod_tests.rs).
- 2286e038 sampler slots by words + comparison: present, refactored into `register_sampler` (lower.rs ~7646).
- 77fd8195 cube ftz: missing, ported (lower.rs hunk only; its probe test is in origin's semantics_tests.rs, which
  greenfield never had, GPU-bound). translate-dir on n19's 2,617 world shaders (cache a5575688): 579 translations
  change (310 CS, 268 PS, 1 VS), 0 failures, translation deterministic (150 re-run, 0 differ). Semantics differ only
  for denormal cube coordinates; not a likely cause of big texture garbage either.
- 77053a0c accuracy bundle: mostly not portable as a cherry-pick (842 lines into a diverged lower.rs/structure.rs).
  greenfield has its own versions of parts: max/min signed zeros (`max_min`, VICTORY_RDNA_FLOAT, 20b98342),
  v_cvt_f16_f32 nearest even, legacy-mad ftz, `helpers_read`. Missing: MODE-tracked f16 rounding (`round16`),
  denormal flush of min/max/select operands (`max_min_flushed`), the discard-lanes-stay-helpers structuring, floor/rndne
  denormal handling, NaN saturation of cvt. Not ported (size and risk; a separate hand-port task if wanted).
- 4a53da72 loop exit to null export is no discard: N/A, it fixes origin's discard structuring (from 77053a0c), which
  greenfield's structure.rs does not have.
- cd935520 water tile slots: N/A on vkback. It only acts when `host_max_wave() == 32`; vkback's translate-dir sets 64
  and pipejob.rs forces requiredSubgroupSize 64. Also a hash-matched single-shader patch (rule 21).

**Other lead (not ported):** dexnom 570a941e has XOR swizzle patterns for the `_X` modes (Series X 32 pipes / Series S
8). greenfield (both copies) leaves `_X`/`_T` unaddressable; vkback counts them (`tiling: ... xor 692` in n19 and
vram/m1
vk.log, vs ~99k swizzled) and gives them `Source::None` (host-rendered). If any of those 692 are title-filled, they'd
come up empty. Worth a census of which XOR textures are sampled without a host write.
*Census done 2026-11-27 (tex-xor): 0 of 137 XOR textures in rec5 lack a RT/DS/UAV flag, so none are
title-filled; the 570a941e R_X tables are ported anyway (greenfield/tex-xor). See xor-swizzle.md.*

Tests: victory-formats 42 pass, victory-shader 218 pass (non-windows), frame 9 pass (hold_from test fails without
ec05cb08), vkback policy 4 pass.

What a verify run should show (maintainer's combined boat + prison run): BC7 no change (proven above). Cube ftz: only cube
lookups with denormal direction components (reflections/sky on exact axis directions), expected invisible. Held-texture CPU
detile: streamed textures from memory outside umem that came up empty or stale after `hold_from` should now fill. Grep
vk.log for the `held_refills` / `images from a level above 0` counters, A vs B. No before PNGs: no CPU decode differs on
the game's data (BC7) and the held path needs live title memory.

## Fork sync 2026-11-30 (maintainer, read only)

Remote `foxhound` added (github.com/readmet3xt-lab/foxhound, maintainer 2026-11-30). avatarmanz and belobug answer
"repository not found" (deleted or private); their local refs stay. Since the last fetch only trustno1 moved
(716a0c99d..41adb5516, 13 commits); origin, fxceless, dexnom, texbirds, slaktarn: nothing newer than 11-28.

**foxhound** = a D3D12 fork of origin at ffe310eb2 plus 46 commits (11-28..11-30): launcher, DLSS, FSR 3 frame
generation, NVIDIA/32-lane shader work, texture pool. Mostly D3D12- or other-card-only. What matters here:
- **4349ab56e (v0.8 squash), victory-hle dsp.rs + dsp/convolve.rs:** mono 1024-frame convolutions computed: reverb
  and the world's speakers (TVs, phone calls), whose sound goes through the DSP alone. greenfield's dsp.rs still
  outputs silence, so phone calls/TVs are silent here. Port candidate (queue row dsp-convolve). NOT portable as is:
  its gain (x2 over the textbook 1/2048) was set "by ear" (rule 30, PHILOSOPHY): the scaling must come from the
  hardware's definition or a console reference, or be the textbook value with the doubt recorded.
  *Ported 2026-11-30 — the original work is trustno1 eca45ac ("Audio DSP: compute mono convolutions…",
  Omnicrash), which the foxhound squash carries; cherry-picked, gain defaulted to the textbook 1/2048 with the
  doubt recorded, uncomputed kinds loud (see `docs/learnings/dsp-convolve.md`). The queue row's items left:
  the schedule block's scaling.*
- 6c67166d4 (v0.8.1 squash): xasync.rs (+113), display.rs, fidelityfx.rs changes; "fewer crashes": read xasync
  for a correctness fix before anything else.
- 7e776fd61 ocean height map SW_64KB_R_X read-back tiling (port of DoubleGhosty/cool_fox d9f3ea6f8, another fork,
  not a remote): D3D12 read-back path; greenfield has its own SW_64KB_R_X equation (victory-formats xor.rs). Hint only.
- Not relevant (wave32 / NVIDIA hosts): 4ec928a61 particle emitters widened, 85b56b990 water on 32-lane cards,
  03ab73969 NVIDIA float forms.

**trustno1** new: write-watch/refresh perf (897b0f924 refused ranges kept 64 frames, 9780f5c46 page parts coalesced
into copy runs, 36c23d49d small copies by SSE2 in the fault range, abf4fe079 parallel small copy runs): D3D12
write-watch path; ideas for boat30's copy/flush cost only (rule 30: measure here). 0ba02ea2e start crash at
+0x247af2d on monitors below 1440 lines or taller than 16:9 (native-size); 32b386699 warm-up with a short list.

### cool_fox (remote `coolfox`, added 2026-11-30, maintainer)

github.com/DoubleGhosty/cool_fox: D3D12 fork of origin at ffe310eb2 (11-24) with 610 own commits to 11-30; 283 of
them are in neither foxhound nor trustno1 (by patch-id): <scratch>/uprev/coolfox-only-1130.txt, the 103 touching
victory-hle/formats/loader/shader with subjects in coolfox-only-shared-1130.txt. Much is wave32-host, NVIDIA,
upscaler or launcher work (not ours). presence.py finds almost none of the rest on greenfield (0-26%), but our
translator differs, so presence is only a first filter: an agent reviews by code (queue row coolfox-review).
Candidates worth reading first (rule 30: correctness shown, not "looks right"):
- 2fa85affc Shader: preserve EXEC on stores behind wave-wide SCC branches (+wave64 test). Same class as our
  wave-wide v_writelane work (distshadow, rows wavewide-desc / distshadow-residue).
- 87ed9d30e round full-width unsigned integer conversions once (#2186); 13e600dfb f16 inline constants in whole-wave
  v_add_f16; 200319b9f VALU scalar destination past the registers refused at decode; cb1468d89 deferred lane-mask
  exchange ordered at its definition; 22479d78f a pair half written in the join block is no join (#111);
  1febfd8f9 / f7d5b50f9 one back edge per loop header; caec50304, 0e525f12f, 5b7c5aed7 undefined/zero query and
  swizzle results; 7fbf561c3 interpolation modes per signature row, mesh outputs take the title's modes.
- HLE: XAsync publishes the final status before removing a completed call (race); loader multi-buffer reachable
  stubs for clzero loops; "Know the title's placeholders where Wine cannot tell"; Linux/Proton prologue 1.5 s ->
  0.2 s a frame; DSP convolver (11-28, likely the source of foxhound's 4349ab56e).

### Whiplash (zip snapshot, reviewed 2026-11-30)

Review: <scratch>/forks/whiplash/whiplash-review.md (Haiku, checked by the maintainer). AMD tree = avatarmanz
cd8dfc06 + 42 files (+6,091/-150). No must-port. The 16-byte BVH node-read alignment fix repairs a vector load their
branch added; ours reads nodes as 4-byte dword loads (intersect.rs ~284), not affected. Ideas only: per-copy memory
waterfall (vs our memory_flat), hardware RayQuery experiment (zero rays traced). Their docs: the title's RT is compute
traversal with only the node test in hardware; compacted-size read-back race open in their tree.

### cool_fox triage checked (2026-11-30)
<scratch>/uprev/coolfox-triage.md (Haiku). Maintainer check: XAsync completion race (9a430e071) is real and present
in ours (xasync.rs `is_current`, `done: bool`): small HLE port. Lane-mask SCC branches split per lane (34e99a33b,
9a4aa8d3e, 2fa85affc): our translator splits per lane too (what distshadow narrowed for v_writelane); needs a real
look, same family as wavewide-desc/distshadow-residue. One back edge per loop header (1febfd8f9): probably moot (all
19,112 store shaders translate through dxil-spirv without a hang), robustness only.

## Native D3D12 measurements (Marvisak/VIctory#3703, comment 2026-11-29, RTX 4090, Windows; read 2026-11-30)

Standalone D3D12 tests plus title runs from upstream's unified-memory RFC. NVIDIA/Windows numbers, so hints for us,
not facts about RADV. What maps onto our Vulkan/umem setup:
- **Tile mapping cost is per call, not per tile:** one `UpdateTileMappings` with K regions is 6-24x cheaper on the
  card than K calls (256 calls 39-55 ms card time vs 1.6-3.5 ms batched). Our analogue is `vkQueueBindSparse`
  (umem's bind flushes: tens of thousands per run, binds merged per flush). Worth one microbench on RADV: cost per
  call against binds per call, then decide whether flushes should merge across more remaps (TASKS.md "Remaps during
  streaming: GPU binds").
- **Where bytes live:** card reads 865 GB/s from VRAM (and from the VRAM-backed upload heap) vs ~20 GB/s from host
  RAM; **shader stores 134 GB/s vs 0.7 GB/s**. If any GPU-written title memory still sits in GTT on our side, that
  is a large cost: check how much shader-written title memory is in GTT (TASKS.md "Memory placement: VRAM vs GTT",
  GTT master + VRAM replica plan; C2 already took the CPU view off GPU-only memory).
- **CPU reads of VRAM-backed CPU-visible memory are ~0.045 GB/s** (block copy), ~6 MB/s dword by dword: same finding
  as ours when the whole pool went to VRAM and boot became unusable. Only CPU-write-only memory belongs there.
- **Copy-back readers (D3D12 path only):** of copied-back pages the title touched ~7%, ~77% only the layer's own
  code, ~16% nobody. We have no copy-back; nothing to port.
- **Same physical pages at two CPU addresses** (147,768 mapping calls in one run): umem already handles this
  (CopyPageMappings, one page at many addresses).
  For the planned GTT master + VRAM replica it matters again: the replica must follow the physical page, so a CPU
  write through either address marks the same replica stale.
- **RAM speed:** DDR4-2133 -> 3200 took ~32% off their frame time with no code change. Name RAM speed with any
  performance number (README contributing rule 4 asks for the machine).
