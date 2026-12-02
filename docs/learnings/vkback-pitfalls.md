# vkback: pitfalls found while bringing the replay up (2026-11-26)

Everything here was measured with `vk-replay` on rec5-v2 (present 3 unless
noted). Status is *solid* unless marked.

## Current state (2026-11-27)

- Still true for live: the push-block layout (root VAs, then maintainer words; PS at word 32), the
  console's placed buffer views (count/stride at `d[6]`/`d[7]` for SRVs), the t255 stride
  table, raw twins at slot + 2^21 for CBVs and buffer views, and the indirect clamp with a
  product limit (2^21 groups).
- Replay-only now: the replay mechanics, memory and cost numbers, and the GPU-time studies of
  present 3 (they predate live; the live numbers are in vkback-live-cpu.md and perf-spikes.md).
- *Superseded 2026-11-27 for indirect dispatches (parity.md):* `shaders/clamp.comp` runs x up to
  2^20 as victory-gpu 84eae352; direct dispatches not checked.
- Open: dispatches over 65,535 groups are clamped, not spread across z as fxceless does (no
  `USER_DISPATCH_SPREAD` or spread code found in greenfield/main's vkback or victory-shader on
  2026-11-27, by a name search only).
- The builder-check lesson (mirror `of_builder`, fail open) is at the end; vkback now takes
  victory-gpu's own decision per pipeline (211d763f, live-bridge.md).

## Push constants and user data

- A shader's push block is one struct `{v2uint root VA ×n, uint ×user_dwords}`.
  Root descriptor i sits at word `base + 2i`; maintainer word k at
  `base + 2n + k` (n = number of root descriptors of that shader). Reading it off
  the SPIR-V (`OpMemberDecorate %RootConstants … Offset`) is the reliable way.
- **Stages share one push range, but their user-data index maps differ.** Mesh
  and pixel shaders of one pipeline overwrote each other's words when merged by
  union. Fix: translate pixel shaders with a push base (our probe copy has
  `--push-base 32`, `greenfield/vkback/tools/probe.cpp`): VS/MS/CS at words 0..,
  PS at 32... Both blocks must fit 32 words (a note is raised otherwise).
  *This was a real bug, but it did not explain the empty G-buffer.*
- dxil-spirv's `offset_in_words` for the root-constant CBV is relative to the end
  of the descriptor area, not to word 0; the descriptor-count argument must also
  cover the base. Setting only the offset pushed maintainer words to word 66+.
- The maintainer-data kind codes in the translator meta are `RootType::Other(x) = 6 + x`
  (0x100 memory base, 0x101/2 view address lo/hi, 0x104/5 root address, 0x106
  dispatch threads). `user_dwords` = max index + 1 rounded up to 4 (matches
  `HostShader::user_data_dwords()`).

## Console buffer views (the capture's descriptors)

- **Placed buffer views** (no resource object) carry their layout in a console
  variant of the D3D12 desc: SRV element count at `d[6]`, stride at `d[7]`; UAV
  count `d[4]`, stride `d[5]`; the D3D12 FirstElement field holds other bits.
  The view starts at the placed address. Format 39 (R32_TYPELESS) means raw.
  Treating `d[3]` as FirstElement made every view start in the wrong place.
- **The stride table (t255):** CBV slots must hold 0; raw/structured/typed
  buffer views hold stride | 0x80000000 for integer formats. A CBV entry of 1
  sent shaders down the buffer path.
- **Raw twins:** a buffer picked by computed index is read through slot + 2^21,
  which must hold a raw view of the same bytes for CBVs *and* buffer views (we
  first wrote it for CBVs only).
- ExecuteIndirect records: clamp them in a tiny compute pass first. A garbage
  Dispatch record `[0x45495676, …]` (a descriptor tag read as args) clamped only
  per axis still launched ~10^9 groups and reset the GPU; add a product limit
  (we use 2^21 groups).
- **Offset alignment is per descriptor type** (2026-12-01). `view_align` took the larger of the
  storage and the uniform minimum for every view. Where they differ (NVIDIA 620.73: 16 and 64;
  RADV: 4 and 4) nearly every storage view then counted as off its alignment and went to an exact
  copy (exact.rs): 16,300 views were null for lack of room in one window of the log. A storage
  view is checked against the storage minimum now, a CBV (binding 6 and its raw twin) against both.

## Replay mechanics

- **Backend ticks are not monotonic.** List calls tick with their own, older
  sequence numbers. The Execute's sequence number is the max seen so far; use
  that to decide which CPU memory writes (MEMORY/SAME events) a list sees.
- Descriptors written while recording change what earlier recorded ops see.
  Hence one submit per op until the descriptor path was reworked (see
  vkback-descriptors-and-hangs.md). `VKB_BATCH=1` batches anyway and gives wrong
  results for reused slots; it also lost the device at the 11th submit.
- `queue_wait_idle` after a hanging op returns OK; the device is reported lost
  at the *next* submit. An empty submit right after each op names the culprit.
- A GPU hang here is a **timeout** (about 2.0 s every time), not a fault. The
  hung dispatch of one group took 2063 ms before the ring reset.
- Pipeline statistics queries (`VKB_STATS=1`) split "no geometry" from "no
  fragments": mesh invocations and clipping invocations were non-zero while
  fragment invocations were 0.
- Mesh shader debugging: patch the SPIR-V text to also store SV_Position, the
  primitive indices and the first loads into a host-visible buffer via a
  device-address constant (`VKB_MSDEBUG=1`). It found the real cause in minutes.

## Memory and cost numbers

- A dry-run collector (root views, CBV/buffer views, indirect args, copies)
  gives the title memory to commit: present 3 needs 1.16 GiB, presents 1-3
  1.8 GiB. 12,973 root views point at no resource; each gets a 1 MiB window by
  default (`VKB_WINDOW` shrinks it; 64 KiB gives 1.29 GiB).
- Restore: 957 MiB in 2-5 s; 182 MiB in 0.8 s. The first attempt used 21 GB of
  RAM because already-merged (start,end) pairs were merged again as
  (start,len). Restore in batches of ~384 MiB.
- 933 shaders translate in 9 s (translate-dir over a directory, then
  dxil-probe in 8 threads); cached by container hash.
- Per-op replay of present 3 (2043 dispatches, 299 draws, 957 indirect): about
  2 minutes.
  **Correction (2026-11-26):** 91 s of that was the replayer's texture provider, which
  restored each title-memory texture with its own walk over memory.bin and events.bin
  (~140 ms per texture). With one restore pass for all textures (vk-replay, b2be2a4d)
  present 3 takes 5.1 s per-op and 2.55 s batched, warm caches. *Solid.*
- Cold Mesa shader cache: RADV needs about 75 ms per pipeline here (present 2: 1243
  pipelines in 93.6 s). Warm: 0.15 s vkCreate for 797. *Solid.*
- Steady state, second replayed frame (present 3 after 2, batched): 0.30 s
  record+submit, of which ~35-40 ms is vkback's own per-frame CPU work (recording,
  pre_op, descriptor writes at 0.9 µs each), 80 ms waiting for the GPU, the rest new
  objects/pipelines and unattributed time. GPU busy 118 ms per frame (timestamps).
  `vk-replay` prints the split (`prof` lines; `--first N` per present). *Inconclusive*
  (one run each). Presents 1-3: about 6 minutes with mesh debug.
- Extra device features needed: descriptor indexing, BDA, vulkanMemoryModel,
  robustness2 (null descriptors), mesh shader, shader quad control,
  fragment barycentric, maximal reconvergence, descriptor buffer. umem has
  `Config::full_features` for a device shared with the renderer.
- **GPU time of present 3 is mostly barrier bubbles** (2026-11-26, one run each):
  109 ms busy with a global barrier before every op, 38 ms without (output then
  races). Dispatches: 2043, 43 µs each with barriers vs 12 µs without. Title memory in
  VRAM vs GTT: 109 vs 121 ms. Details: handoff-vkback-batching.md, GPU time study.
  *Inconclusive.*
- **Precise sync from the title's barriers** (ba9fa228): present 3 GPU busy 109 ->
  72 ms, bit-identical output. 708 title barriers + 179 list ends give 860 epochs; each
  global drain costs about 15 µs plus the lost overlap. Timestamp pairs must be closed
  in recording order, or a prologue cb recorded inside a body skews them (first draft
  read 60 ms). *Inconclusive* (two runs).

## Dispatches over 65,535 groups (2026-11-26, from fxceless 06702fe8)

- Indirect compute records in the world ask for up to 115,200 groups in x (fxceless run 319);
  D3D12 and RADV cap each dimension at 65,535. fxceless spreads such dispatches across z and
  the shader maps `(x + z*row, y)` back, leaving past the asked count (user-data code
  USER_DISPATCH_SPREAD). vkback's indirect clamp (product limit 2^21) must do the same
  instead of clamping, or the world loses work. Not ported to our translator yet: fxceless
  uses user-data code 0x104, which our translator already uses for USER_ROOT_ADDRESS.
- **GPU measurements here vary by about 10 ms per run** (same build: 60 vs 71 ms for
  present 3). The per-op timestamp marks add 5-20 ms; use `VKB_MARKS=0` for totals.
  *Solid* as a caution.
- **Present 3's GPU time is a few long dispatches:** 27 dispatches of 3 pipelines take
  35-40 ms (one (1,1,1) dispatch alone 12-16 ms), while 1814 dispatches under 5 µs take
  1.1 ms. Narrower barrier scopes, merged render passes and bind caching measured no
  gain. *Inconclusive* (one or two runs each).
- **Compare GPU time with the D3D12 path only with the structure builder off**
  (`VKB_NO_RTBUILD=1`, mirrors victory-gpu's spilled-table rule): it costs about 29 ms
  of present 3 (751 dispatches) and the D3D12 path never runs it. Builder off: about
  42 ms, of which one single-group dispatch (`02384a60...`, a groupshared CAS queue)
  takes 12.4 ms. *Solid* (three runs each).

## Correction: the structure-builder check must mirror `of_builder` (2026-11-26)

- **Lesson:** a read-only review suggested making vkback's builder check "fail closed" and
  run off the renderer thread. We implemented it (508617ea) without reading the D3D12 path.
  That path decides at CreatePipelineState, synchronously and in-process
  (`crates/victory-gpu/src/pipeline.rs` `of_builder`: native_programs plus spill::is_spilled),
  and fails **open**. vkback then dropped every dispatch of a new compute pipeline until
  its check answered (about 14,000 "dispatch dropped (check under way)" in 3 min), right at
  the world switch where the culling compute runs. Suspected cause of empty indirect
  records and a black world (being verified).
- **Rule:** a suggested change to a D3D12-boundary behaviour, even from a review, is checked
  against the D3D12 path's code before it is implemented. The PE side already computes
  `builder`; send it with the pipeline event instead of re-deciding in vkback.
