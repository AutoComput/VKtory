# Upstream review 11-29: every fork commit since ffe310eb2 against greenfield/main

Agent uprev, 2026-11-29. The triage is `<scratch>/forksync/1129/triage-2.md`; its detail files and tools are in
`<scratch>/uprev/` (gpu-hints.md, hle-formats.md, table.tsv, presence.py, xl/, lds/). Hand-off:
`<scratch>/uprev/HANDOFF.md`.

## Current state

- 3,475 fork commits not in greenfield/main dedupe to 2,703 groups (patch-id, then subject). Most of the
  translator's 548 groups are Wave32-host forms, tests, or already on greenfield in substance. greenfield
  runs host wave 64 (xlate-port.md). *Solid* (subject class plus code checks).
- **Greenfield translates all 19,112 store containers with 0 failures** (uprev/xl base run, f258a8dc3). So fork
  fixes that only turn a refusal into a translation change nothing for the current store. What matters is fixes
  of silent semantics. *Solid.*
- Ported (merge-ready branches, check files in coord/merge-checks/):
  - greenfield/up-shader-1, 9 commits (889b87182 dropped, see below):
    - s_min/s_max SCC (ae8967c37): greenfield used the generic D!=0, silently.
    - s_lshl1-4_add SCC (also ae8967c37).
    - v_readlane/v_writelane lane wrap (be3beed05 lane part, 6f4813ca7).
    - SDWA SEXT on 16-bit results (c8c891387).
    - v_cmpx VOP3/SDWA always write EXEC (61ce014a9).
    - signed s_add/s_sub SCC (9790ba0c8).
    - neg flips a NaN's sign (74b155425).
    - abs/neg on shift-add and align ops (ea7dff79f).
    - v_mad_i64_i32 literal sign extension (5a8a79296).
  - greenfield/up-vkback-1: placed textures clash only head-to-head (71add4c99).
  - greenfield/up-xmem-remap: a remap or copy that cannot be served changes nothing, and refusals are loud
    (6ea4529f0 + 605182c69).
- The neg change (74b155425) alters 13,920 of 19,112 DXIL files: `-0.0 - x` (a precise fsub) becomes an XOR of
  bit 31. Both give the same value except for a NaN's sign, so a whole-store diff that includes it says nothing about
  the other commits. Attribute them with a build that leaves it out (uprev/xl `sh1noneg2`).
- Without the neg commit, up-shader-1 changes 836 compute shaders, and all of them are the lane wrap
  (`subgroupShuffle(x, findLSB(ballot) & 31u)`; differs only for an empty mask). **The SCC, SDWA, v_cmpx, abs/neg-shift
  and v_mad_i64 fixes are latent: no shader in today's store hits them.** They were still ported, as ISA-correct
  lowering for containers not seen yet. *Solid* (classify.sh over all 836).

- Device 0x1c8/0x218 refusals lose nothing: the title makes every such pipeline from containers of the same
  shaders (up-ports-3 census, below). List slot 0x470 = OMSetSampleMaskX, ignored, used ~75x a frame (row smask).

## Findings worth keeping

- **A fork fix written against its own lowering needs that lowering checked on our side, not only the ISA claim.**
  889b87182 (origin) drops the EXEC guard for VALU ops with an SGPR result, because "the result is written
  whatever EXEC holds and the guard is never used". That is true in origin's lowering. Greenfield's
  v_readfirstlane uses the guard to find the first lane in EXEC (lower.rs `first_lane(a, guard)`). The port turned
  `shuffle(x, findLSB(ballot(guard)))` into `subgroupBroadcastFirst(x)`, which reads the first host-active lane
  even where EXEC was narrowed without a branch. The whole-store DXIL diff caught it with no run (CS
  25a77d8c...); the commit was dropped. *Solid.*

- **Fork fixes found by the RDNA2 "oracle" (62eed99c7, a differential fuzzer against an RDNA2 interpreter) are a
  class greenfield has too:** scalar results in divergent flow (b67d15dbd, 4a3166e68 = d212aea94, 6e16352fa),
  and SCC rules. None of the divergent-scalar fixes is on greenfield. They are the next translator batch. Porting
  the oracle to Vulkan would find this class on our own host. *Solid* (code checked; game effect not measured).
- **BCPack BC7 dictionary layout is contested between forks.** LF2000 0ecaa8cb9 (greenfield's code) skips the
  repeated widths word. trustno1 f9de61c52 reads it as pixel 0's index, "as BCPack.dll does", with no evidence
  given. The shipped table fits greenfield's layout: words 17-31 are 0 in all 255 entries, word 16 is nonzero in
  233. Only a BCPack.dll differential settles it. *Inconclusive*; not ported.
- **The fork's LDS-bounds face exemption (9eb44fa6d, a hash list) does not apply at host wave 64.** The face
  programs' COMPUTE_PGM_RSRC2 LDS size covers their ds_*_b16 accesses. In 289 compute programs the record's
  lds_byte_size (+0x4c) is smaller than the RSRC2 granule size, and greenfield bounds by RSRC2 (native.rs
  `lds_bytes`). Almost all mesh containers have lds_byte_size 0. Tool: `<scratch>/uprev/lds/ldscheck.py`.
  *Solid* for the sizes. Faces in the interview and store cutscenes were never looked at on greenfield.
- **D3D12-path fixes that point at vkback gaps** (gpu-hints.md; helper claims with file:line, partly checked):
  - CopyPageMappings is a queue operation on the console (40d8ca511, e80187fd0). This confirms vram-3's
    "unmapped from the future".
  - A GPU label write to a fence address sets no events in vkback.
  - One-shot bakes may read textures that are still dirty.
  - The indirect clamp runs in the epoch prologue.
  - Destroyed shader-visible heaps are never removed.
  - Null-UAV spin loops are not counted.
- **Save:** greenfield's XGameSave provider still answers the blocking calls `missing` (0x18/0x38/0x50).
  trustno1 4af086de0/62b5f7d4e implement them ("a title on the blocking save path never saved"). Handed to the
  save agent.
- **Locally generated files a fresh worktree lacks:** crates/victory-loader/src/pool_sites.rs (.git/info/exclude,
  derived from the title) and greenfield/vkback/shaders/*.spv (glslc output, gitignored). Without them the PE,
  victory-hle tests and vkback tests do not build. Copy both from a built worktree (e.g. VIctory-gf-merge1129).

## up-ports-2 (agent up-ports-2, 2026-11-29 evening)

Branches (check files in <scratch>/coord/merge-checks/): greenfield/up-shader-2, greenfield/up-gpuhints,
greenfield/up-hle-2. Scratch and chains: <scratch>/upports2/.

- **trustno1 reverted PR #479 on 11-29 (a1fe8350e, "trees and foliage flicker and vanish" on their wave32 host).**
  #479 holds be3beed05 + 6f4813ca7 (lane wrap, s_min/s_max SCC: already on main via up-shader-1) and d212aea94 +
  6e16352fa. Not bisected inside #479 there. *Solid* (commit text); what it means for our host 64 is open: our gates
  pass, a maintainer look at trees is the check.
- **belobug b67d15dbd (wave max over "the latest path's lanes" at every scalar join and loop exit) does not fit our
  lowering.** It predates our per-lane waterfall lowering (resource::Waterfall, ffa663571) and own_bits first-lane
  reads: those SGPRs hold each lane's own value by design, and a wave max at their joins would give every lane one
  lane's descriptor. Same lesson as 889b87182: read our lowering first. *Solid* (code read).
- **The divergent-scalar class done the console's way: take the lane branch wave-wide.** 6e16352fa's scalar_splits
  (a scalar a lane region writes, mixed at a join after it) plus our loop extension (a scalar written in a loop
  region and read after it with no join) feed widen()/structure_wide. Store diff vs main e09592339: joins 1,066 CS
  (450 wanted; 340 CS_RaytracingResolve*, also CS_Tree_BatchCull*, Slod/Simple_BatchCull, shadow tiles, screen
  probes), loops 910 more CS (457 wanted), 0 failures; 7 programs cannot be widened (stderr says so). Example
  (CS 0b07d50b): a divergent branch picks a sampler index (s_mov 67 vs 64); the console's wave takes 67 once any lane
  is inside; we did it per lane. Example (CS_DefragHeap 02384a60): a vccnz loop exit that the console takes for the
  whole wave. *Solid* for the DXIL; the picture effect is not measured beyond the gates.
- **d212aea94's class (a compare's lane mask joined past a lane branch) is wide but mostly harmless:** counting it as
  "any mask phi that differs across a lane region" (scalar_splits with masks) changes 1,317 more CS; but a per-lane
  join is only wrong where the region's mask bits for skipped lanes differ from the old ones (a raw v_cmp), not where
  the compiler merged with EXEC itself. Not ported (needs d212aea94's CompareJoins analysis; reverted upstream).
  *Inconclusive.*
- **n/a here:** 4a3166e68 and 366a9786c (refusal fixes; 0 store failures; our mask joins go through structure
  phi_masks), 4a53da724 (our structure has no discard detection), 24661842c (no console-flow scc_bit; saveexec SCC
  is already the new EXEC, structure.rs sop), v_div_fixup_f16 commits (not lowered, unused by the store),
  6bbb6bcaa's mesh-group part (all 6,687 store mesh programs are wave64 with 128 threads, MESHCOUNT variant).
- **The f16 FMA double rounding is a known, documented shortcut** (lower.rs "fused f16 multiply-adds as FMad in f32"):
  c4ee3d246 & co. make it exact at ~60 instructions per op. A perf/accuracy decision, not ported. *Solid.*
- **XMemAllocDefault does get graphics memory types:** memtype 1 (64 MiB, 2 MB pages), 7 (~32 MB), 3 (64 KiB blocks),
  ~96 MB in the prison, all served from the host heap above 2^40 before 2c3d96931's port (GPU blind to it).
  *Solid* (count dbb1ba00c). Link to the black-world symptom: see the check file of up-hle-2.
- **gpu-hints counts:** released shader-visible heaps 0 and fence-value label writes 0 in the cell/boat gates (both
  fixes latent there). Indirect clamps after in-epoch shader writes: ~5,000 a present as an upper bound; the real
  count with VKB_CLAMP_VERIFY=1 (up-gpuhints): prison 60 s, 102,170 at-risk dispatches checked in line, 0 changed; house camera walk 180 s (issue #124, cab86d1, a contributor's run): 2,442,363 checked in line of 11,835,169 clamps, 0 changed. Not a gap. Copies/labels can not be read early (each is its own epoch). No
  loop-limit spins (prison-perf's costliest dispatch 1.11 ms). Refused refills are dominated by 'texture title
  memory partly outside umem', not by the refresh budget (42 'fill ring full' in a boat gate). *Solid* (run logs).

- **victory-shader's card tests never ran on greenfield** (cfg(all(test, windows)): wave64_tests, valu_tests,
  waterfall_tests, ...). Under Proton wine with Proton's dxvk dxgi.dll + vkd3d-proton d3d12.dll beside the test exe they
  run on the RX 9070 XT (<scratch>/upports2/tests-shwin.sh). First result: up-shader-1's
  mad_i64_i32_sign_extends_literal_addend failed ('Unsupported v_mad_i64_i32': the port fixed an operand of an
  instruction we never lowered); lowered on up-shader-2 (2b304646f), passes on the card. *Solid.*

- **Device 0x1c8/0x218 (Deserialize{Graphics,Compute}PipelineStateX) fail only at boot:** 16k-32k / 2k-4k calls within
  ~1 s, none in the world: the title loading its console pipeline cache. For 0x218 the forks showed a container
  fallback (0x1f0) follows; for 0x1c8 that is unverified. The 'not implemented' warnings are not by themselves dropped
  draws. *Solid* for the timing (gate logs); fallback for 0x1c8 *open*. *Superseded 2026-11-29:* in part: they come during loading
  interleaved with the normal creations, not as one burst, and the 0x1c8 fallback is proven (up-ports-3 section).
- **The 2c3d96931 port did not move 'texture title memory partly outside umem'** (boat 507k after vs 461k/512k
  before): that counter is unmapped pages inside umem's range, not the host-heap memtypes. *Solid.*

## up-ports-3 (agent up-ports-3, 2026-11-29 evening): loosepipe and the hand-off's open list

Branches (check files in <scratch>/coord/merge-checks/): greenfield/loosepipe, greenfield/shwin-tests,
greenfield/xmem-pad. Scratch, runs and the offline script: <scratch>/upports3/.

- **Every pipeline the title asks of 0x1c8/0x218 (Deserialize{Graphics,Compute}PipelineStateX) is also made the
  normal way, from containers of the same shaders.** The deserialize calls and the normal creations interleave
  (the title tries its driver cache, then falls back per pipeline), not a burst first. Boat run census4: 0x218
  2,680 of 2,680 distinct descriptions made in one normal pipeline in the same run; 0x1c8 13,728 of 13,754 made
  with both stages together. The 26 left were not made yet when the 90 s run ended: 25 have their shaders in the
  store from other runs, 1 has a stage never seen (content not reached). Prison (census3): 13,513, still
  falling. vkback had no 'graphics/compute pipeline unavailable' note in the gates, so no draw went without a host
  pipeline. *Solid* (census runs census3/census4, census_offline.py).
- **How the shaders were matched: the deserialized code is a different compilation.** It is the console driver's
  own code: 3 more instructions before `s_inst_prefetch 3` (0xbfa00003), other registers. No byte match exists in
  the store's 19,120 programs, and the best 12-byte-window overlap is ~1/3, the same as with unrelated programs.
  But the console compiler writes the shader hash into the first six instruction words. Bytes 0-1, 8-13 and
  20-23 match between the two (1,950 of 1,952 graphics stages and 42 of 42 compute stages of the first 957
  descriptions). Neither the 0x43 metadata record nor an XDAT kind 0x10 blob gave a usable key. *Solid.*
- **Decision: 0x1c8/0x218 stay refused (deliberate, proven fallback), no implementation.** Loading them would need
  the 388-byte driver register packet decoded, and would run the driver's code without the FSSM stage data
  (inputs, outputs, export patches) our translator reads from containers. If it succeeds, the title skips its
  container pipeline (trustno1 3453125b5: 0x218 answered dropped 29 % of the draws on that fork). The same
  shaders reach us through the fallback, so nothing is lost. The log line now says so (device.rs
  `refused_deserialize`, info level). *Solid* for the fallback. The only gain loading could give (fewer
  creations at boot) is not measured.
- **List slot 0x470 (newer slot 142) is OMSetSampleMaskX with real masks** (trustno1 0938dd9b0): prison run, ~75
  calls a frame in the world, 30 % non-trivial, 11 distinct u64 values. They are whole 16-bit groups (4 pixels of
  a 2x2 quad x 16 samples), in complementary pairs (LOD fade dithers). greenfield ignores it (list.rs), so both
  LODs draw every pixel during a fade. Queue row smask. *Solid* (diag counter `slot_470`).
- **Card tests on main: two failures were stale tests, not translator bugs.** stub_pipeline_is_created asked
  vkd3d-proton to refuse a zero container hash (only Windows' runtime checks it). rdna_forms_give... listed
  v_mad_legacy_f32, which 3ad8fffda made always fused. Fixed on shwin-tests; the third failure
  (mad_i64_i32_sign_extends_literal_addend) is up-shader-2's lowering. *Solid.*
- **6c1e01974 (XMemAllocDefault double padding) applied to greenfield:** an aligned block cost size + 2 x align
  (the Windows System allocator pads over-aligned layouts again). Ported on xmem-pad, with a HeapSize test.
  7cd552bd6 (watched_reservation bounds) is n/a: greenfield has no watched_reservation. *Solid.*
- **Skipped on purpose:** d212aea94's mask class (reverted upstream for tree flicker; needs a CompareJoins-style
  analysis of 1,317 CS, and our gates pass; revisit only with a visible symptom). 6d8049539 (texbirds mixed
  export joins in pixel shaders; the jar agent's area). The f16 FMA rounding set (a perf/accuracy decision for the
  maintainer, see up-ports-2). SuspendX 0xb8 (answered not-implemented before).

## Method notes

- `presence.py` (share of a commit's added lines found verbatim in greenfield) is only a first filter. Hand-ports
  and refactors hide real presence, and short diffs give 0% for code that is there.
- An ID-insensitive diff of two DXIL files: `dxil-spirv X.dxil --output X.spv`, `spirv-cross X.spv
  --vulkan-semantics`, `sed -E 's/_[0-9]+/_N/g'`, then diff. It shows the semantic change per shader with no run.
