# Learnings: the greenfield Vulkan path

What measuring and debugging taught us, so the next session or agent starts from
it instead of rediscovering it. These are findings, not rules. Each topic has its
own file; keep every file under about 300 lines and split a topic once it grows
past that.

Every number came off this machine: RX 9070 XT (gfx1201, 16 GB VRAM), 31 GB of RAM,
Linux kernel 7.3, Mesa/RADV 26.3.1, Proton Experimental 11. Re-measure on any
other machine.

- **Rules for every agent and change (read first):** [../AGENTS.md](../AGENTS.md)
- Known gaps in the D3D12 reference: [d3d12-path-gaps.md](d3d12-path-gaps.md)
- victory-gpu mechanisms and their vkback status (check before building, rule 9): [parity.md](parity.md)
- Open work: [../TASKS.md](../TASKS.md)

## Statuses

Every entry that rejects an idea or reports a limit carries one status:

- *Solid*: measured cleanly, and nothing it depended on has changed.
- *Under changed conditions*: the measurement was fine, but something it ran
  under is gone. The entry says what to retry.
- *Inconclusive*: one run, or within the run-to-run noise.
- *Superseded*: the code it describes was replaced. The entry stays for the fact
  it measured.

**Corrections** (a diagnosis that turned out wrong) are marked
`**Correction:**` and kept, not overwritten. They are the most valuable entries,
because each one was an estimate or guess standing in for a measurement.

## Index

Every topic file starts with a "Current state" summary: read that first. Start with
running-the-game.md (how to run), then your topic.

**Running and tools**

| File | Topic |
| --- | --- |
| [running-the-game.md](running-the-game.md) | Run hygiene (GPU and build locks, RAM, tmpfs, MangoHud), unattended runs, reading the log, RenderDoc and RGP on the live game |

**Current vkback work (live, standalone)**

| File | Topic |
| --- | --- |
| [geometry.md](geometry.md) | Buildings and characters: buffer views cut at umem mapping ends (sparse windows), bindless slots never sent, culling chain, sparse cost |
| [heap-sync.md](heap-sync.md) | Standalone victory-gpu sends every heap slot (the HostHeap was never made); staging heaps out of the descriptor index space |
| [descriptor-heap-array.md](descriptor-heap-array.md) | One mutable binding for the descriptor heap (issue #57): the probe answers (slot = one descriptor, no sub-offsets, sizes, payload matrix, cross-family fault, nulls, VVL clean) |
| [title-crash.md](title-crash.md) | The title crash at +0x4e9b54a/+0x4e9b578/+0x4e9b645: a use-after-release of an upload chunk's node list; what is ruled out, the open lead |
| [perf-spikes.md](perf-spikes.md) | Renderer frame time and spikes: perf hand-offs 1-3, slot-read regression fixed, profiling setup, write_view as the next cost |
| [dstorage.md](dstorage.md) | DirectStorage in the stream-in: per-request stage log, the guards-lock notice cost, slow-disk periods; DS falling behind does not make the long frames (row 6s2) |
| [dsp-convolve.md](dsp-convolve.md) | The audio DSP's convolution (TVs, phone calls, reverb were silent): the response layout the title hands over, the overlap-save algorithm, the output-scaling doubt (textbook default), what stays silent and loud |
| [cbv-twin-fault.md](cbv-twin-fault.md) | Issue #75 Series S device loss: heap-picked constant buffers read at binding 6 slot 2^21+i, 13 MiB past the descriptor buffer since #34; fault decode by distance past the end; fix and the open clamp gap |
| [cmdpool-fault.md](cmdpool-fault.md) | The m2 device loss (SQC read in RADV's 32-bit window): trim ruled out, address decode, CPU checks + dbuf0 sentinel + GPU-AV all clean; command-buffer recycling (VKB_CB_RECYCLE) removed the trim stall |
| [vram.md](vram.md) | VRAM over a session: the arena stops at 36 blocks; memory no allocation names (RADV command-pool free list, trimmed), memory report by owner |
| [gpu-time.md](gpu-time.md) | GPU time per present on the settled cell: per-pass/list gpuprof, DCC/L2/clamps/root buffers ruled out on GFX12, dynamic state per draw (fixed) |
| [vkback-live-cpu.md](vkback-live-cpu.md) | Live renderer CPU history (419 to ~50 ms): perf on Wine threads, direct descriptors, slot cache, submission thread, latency chain |
| [vkback-live-textures-pipelines.md](vkback-live-textures-pipelines.md) | Texture refresh by reported writes, setup batching, linear textures in place, texture budget, depth twins, pipelines within the frame budget |
| [texback.md](texback.md) | Shader-written textures the title's CPU reads (the ocean maps, the sinking boat): which are linear on the console, write-back pass, linear UAVs in place |
| [tex-diff.md](tex-diff.md) | Texture fills, vkback vs the D3D12 path texel by texel (vk-texdiff); 1-/2-byte formats with mips were never GPU-filled (fixed) |
| [a8-unorm.md](a8-unorm.md) | UI text missing (controls menu lists and tabs, notoriety HUD): A8 masks made as R8 dropped the alpha export; A8_UNORM_KHR without swizzle, as vkd3d-proton (fixed) |
| [bink.md](bink.md) | The Bink intro: planes written through other views of their pages; guards that cover and re-cover them (fixed) |
| [present.md](present.md) | vkback presents into the title's own Wine window: winex11 property, child window, xcb, limits |
| [d3d12-path-gaps.md](d3d12-path-gaps.md) | Where the D3D12 reference is a limitation or gap, not ground truth (views not on 4 bytes, dropped indirect mesh dispatches) |
| [parity.md](parity.md) | Parity inventory: each victory-gpu / vkd3d-proton mechanism, its vkback counterpart and status; ranked gaps (depth bounds, stencil SRVs, swizzles, interlock, alpha to coverage) |

**Foundations (memory, shaders, descriptors)**

| File | Topic |
| --- | --- |
| [memory-placement.md](memory-placement.md) | umem: VRAM/GTT kinds, CPU read bandwidth, GPU VA limits, the memory table, the page pool, demotion to RAM |
| [memory-timeline.md](memory-timeline.md) | What holes in title memory are (UMEM_TIMELINE): texture holes = partial re-poll of streamed-out textures, strict-abort views = title-crash zeroed words, title memory outside umem counted (host heap via CPU only) |
| [flatva.md](flatva.md) | title memory as one flat GPU range: what exists (sparse windows), the 116 by-address programs, RADV replay/PRT limits, sparse bind cost per range, merge ceiling, VA footprint |
| [shaders-dxil-spirv.md](shaders-dxil-spirv.md) | victory-shader to DXIL to SPIR-V: coverage, interface, coherence, Proton's dxil-spirv overflow, translator ports and the prewarm loop limit |
| [vkback-descriptors-and-hangs.md](vkback-descriptors-and-hangs.md) | Descriptor layout and buffers, the silent-hang lesson, debugging GPU hangs on RADV |
| [vkback-pitfalls.md](vkback-pitfalls.md) | Push-block layout, console buffer views, the stride table, indirect clamps; replay mechanics and cost numbers |
| [wine-unixlib.md](wine-unixlib.md) | Running Linux code from inside Wine/Proton, and Wine's habits that break our mappings |
| [prior-art.md](prior-art.md) | shadPS4, AnyPS5, XCL, VIctory forks: what to take, licences; their memory/texture/coherency models, uffd and GTT-cap kernel facts |
| [picture-gate.md](picture-gate.md) | Run scripts judge the picture themselves: shot points, references, GATE=1, JUDGE=auto for bisects; design of the lockstep/hold title clock and of renderer diffs |
| [vkback-fix-1.md](vkback-fix-1.md) | The audit's three bugs fixed (2026-11-28): descriptor writes that overtook the helper thread's batch (A0, with its counter), refused texture refills and first fills (A1: a third to two fifths of the watched textures cannot be refilled at a run's end), slots nulled on a failure that kept their cached words (A2); what is still open |
| [vkback-fix-2.md](vkback-fix-2.md) | Audit part 1b's top items fixed (2026-11-28): the 4,095 copy numbers checked and counted (U1) and returned with the memory (U2), the shader cache keyed by the translator's fingerprint (A24: every cache folder moved once), cache files written whole and unusable entries remade (A25), translation panics and stuck pipelines as typed, counted states (A26), the source box of an upload (A27); counters for Busy lookups and typeless resolves; the structural answers that are still open |
| [cpu-perf-1.md](cpu-perf-1.md) | Where a frame goes, per thread and per chain (2026-11-28): the settled cell is 70 % GPU-busy (42.5 ms a present; gpu-time.md's 33.5 was an undercount), a frame is a serial chain of title, renderer and GPU; vkQueueSubmit cost 2.4 ms each because of 1,782 pool buffer objects (64 MiB chunks: 0.37 ms); list recordings built on their own thread; why renderer savings alone do not raise the frame rate; tools for the lat trace |

**History (bring-up logs and closed questions)**

| File | Topic |
| --- | --- |
| [live-bridge.md](live-bridge.md) | Dated log of the live bridge bring-up: recorder hooks, umem pool, standalone mode, first picture, the black world (SRV union one word early) |
| [replay-and-capture.md](replay-and-capture.md) | What the offline VICREC02 replay can and cannot tell you |
| [d3d12-path-costs.md](d3d12-path-costs.md) | Where frame time goes in the old D3D12 path: the 62-68 ms baseline |
| [vkd3d-fork.md](vkd3d-fork.md) | Sharing GPU memory between umem and winevulkan/vkd3d (export, KMT import); the fork spike (closed) |
| [upstream-review-1129.md](upstream-review-1129.md) | Every fork commit since ffe310eb2 reviewed (triage 2): what was ported, what is contested (BCPack), what is a symptom-hider; whole-store DXIL diff method |
| [fork-compare.md](fork-compare.md) | What the community forks have that greenfield lacks (shared crates only; no fork has a Vulkan path): BC7/BCPack and partial-mip detile candidates |
| [distshadow.md](distshadow.md) | The distant-shadow walkers' wild pointers were lane writes lost in per-lane branches: writelane/readlane regions wave-wide, scalar_splits speed, residue counted at run time |
| [flickercap.md](flickercap.md) | The boat cutscene's target-less draws (80x45 tile binning, a 640x360 atomic pass): barriers, order-independent writes, state and area checked by F9 marks (VKB_TLCAP); float-typed stores into UINT views |

## What belongs here

A learning is something the next reader needs and cannot get from the code or
the git log, and it stays true as written (or carries a status saying when it
stopped being true).

Belongs here:

- A measurement: the number, the machine, how it was taken, its status.
- A cause: why something broke or was slow, and how to recognise it next time
  ("a short pipe write means a full pipe as much as an unmapped range").
- A fact about the console, the title, the driver, the kernel or the hardware
  that the code relies on, with its proof.
- An idea that was tried and rejected, with the reason, so nobody retries it
  blind.
- A correction of an earlier entry.

Does not belong here:

- A changelog: what a commit changed, or how the code used to look ("X now
  does Y", "the copy that stood here had drifted and was replaced"). That is the
  commit message. A fix earns an entry only for its lesson: the cause, and how
  to spot the same thing again.
- A description of what the code does now. That is a comment at the code;
  link to it if a finding needs it.
- Plans and open work. Those go in the task list.

## How to add a learning

- Put it in the topic file it belongs to, as a short dated entry: the finding,
  the number, how it was measured (command or log line), and its status.
- No topic fits? Create a new file and add one line to the index above.
- When a later finding contradicts an entry, add a `**Correction:**` (or
  `*Superseded YYYY-MM-DD:*`) under it with a pointer to the correcting section.
  Don't delete the old text.
- Keep the file's "Current state" summary (5-15 lines: what is known, what is open,
  which branch or commit has the fix) up to date when you add an entry. Long stacked
  hand-offs go under a "History" section that keeps every number, run id and commit
  still referenced.
- One fact, one place: link to the file that has it instead of copying it.
- This folder lives on branch `greenfield/learnings`, with a shared worktree at
  `<checkout>`. Agents edit the files there directly and
  commit only `docs/learnings/` (`git -C <checkout>
  commit docs/learnings`). Another agent may be editing too, so commit just your
  own files.
