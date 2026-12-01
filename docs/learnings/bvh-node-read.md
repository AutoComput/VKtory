# bvh-node-read: a triangle node read whole (2026-11-30)

Measured from a local scratch dir (the containers, a translate dir before and after the change,
`vk-xlcost --isa` assembly), not committed. GPU A/B pending (the maintainer runs the game).

## Current state

- **The walkers are latency-bound, not instruction-bound.** A 26 % instruction cut
  (`VICTORY_FLAT_REPORT`) left the serialised GPU time unchanged, and the wave-anchor experiment
  removed most builder waterfall loops with no GPU-time change (`xlcost.md`). So the question is
  node-fetch latency in the traversal inner loop, not static instruction count.
- **A triangle node test made four dependent node-fetch groups per leaf.** In the translated
  `CS_RaytraceVBuffer_RayBinning` (6d7fe774) and `CS_Primary_GatherVBuffer` (3592426e), each
  `image_bvh64_intersect_ray` leaf test read the id dword at byte 60 (one waterfall loop) and then
  each of the triangle's three vertices at its own per-lane byte offset (three more loops). ACO
  emits one `s_load_b128` descriptor load, a `buffer_load` group and a wait per loop, so the three
  vertex reads ran one after another. *Solid* (RADV assembly; e.g. 6d7fe774 before: BB308 id at
  `offset:60`, BB315/BB322/BB329 each three `buffer_load_b32` at per-lane addresses).
- **Reading the node's whole 64 bytes once merges them into one loop.** With
  the change the leaf test is 16 contiguous `buffer_load_b32` (offsets 0..60) in
  one `s_clause` behind one descriptor load and one wait, and the vertex words are selected from
  them (four `v_cndmask` a component). A node is 64 bytes on a 64-byte boundary and every vertex
  lies inside it, so the bytes read are exactly the old bytes: the result is bit-identical (the id
  dword is word 15; the vertex selection picks `words[3*vertex + c]`, the same address the old
  per-lane load used). Reading more of the same 64-byte line adds no cache-line traffic.
- **Static cost and gain (RADV, vk-xlcost):**

  | shader | waterfalls | buffer_loads | instructions | code bytes |
  |---|---|---|---|---|
  | 6d7fe774 without / with | 339 / 318 | 900 / 942 | 29,650 / 29,750 | 169,776 / 171,312 |
  | 3592426e without / with | 287 / 263 | 755 / 803 | 26,131 / 26,249 | 149,408 / 151,200 |

  Waterfall loops drop by 21-24 per program (about 6-8 per inlined node test: one leaf site each
  in these two programs is a triangle path), instructions +0.3 %. The three vertex waits become one,
  which is the memory-level parallelism the change is for. *Solid* (counts); GPU time *inconclusive*
  until the A/B.
- **Not a prefetch: DXIL cannot keep one.** A read issued to warm the next node's line has to stay
  alive (DXIL `rawBufferLoad` is pure and is removed when unused) or be tied to an opaque-false
  result (a correctness risk). That needs a dxil-spirv load intrinsic or the planned direct SPIR-V
  translator (`docs/TASKS.md`, "New direct SPIR-V translator"), so it is not done here.
- **The console's own code**, for comparison (isa-disasm of 6d7fe774): the walker's leaf loop sits
  at 0x0b80-0x0d40; the leaf test is one `image_bvh64_intersect_ray` at 0x0df4, the instance-node
  entry at `+48` read by `global_load_dwordx4` at 0x0e4c. The console issues no separate per-vertex
  loads; the hardware reads the node. Our four loops are translation overhead, not title work.

## What to measure

- `gpuprof` serialised GPU ms and per-pipeline dispatch ms for 6d7fe774 (`CS_RaytraceVBuffer_RayBinning`)
  and 3592426e (`CS_Primary_GatherVBuffer`), plus fps, before and after the change, interleaved
  (A B B A), the standard boat/prison scenes. The expected gain is in the RT/GI walker dispatches,
  not the frame total.
- The on-card node test (`intersect_tests::the_triangle_node_read_as_a_whole_matches_the_reference_on_the_card`)
  under Proton compares the one form dword for dword with `crate::bvh`.

## Open

- A 32-bit box node (`kind 5`) still looks its second half up again (`bvh_second_half`), so it keeps
  three loops (children, first half, second half) though the halves almost always share one 2 GiB
  view. Reusing the first view with a fix-up for a node that starts exactly at a 2 GiB boundary is
  the same class; not measured, not done.
- The whole-node read adds 16 `v_cndmask` + 4 compares per triangle test. If the GPU A/B is flat
  or worse, this is where the cost is (VALU), and the change is dropped (rule 24).
