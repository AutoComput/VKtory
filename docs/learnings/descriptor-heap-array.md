# Descriptor heap as one array (vk-mutprobe, 2026-12-01)

## Current state (2026-12-01)

The probe (`greenfield/vkback/src/bin/vk-mutprobe.rs`, docs/tools.md "One-mutable-binding
descriptor heap probe") answered the design questions for replacing set 0's seven typed
bindings with one `VK_DESCRIPTOR_TYPE_MUTABLE_EXT` binding on the reference card
(RX 9070 XT, RADV GFX1201, Mesa 26.3.1). Everything below is *Solid* for this driver; the
slot payload layout is the driver's own, so it is re-probed after a Mesa bump
(`cargo run -p vkback --bin vk-mutprobe`, seconds). No game run; the probe builds its own
device and one test pipeline. The direction decision itself is open (docs/TASKS.md
"Descriptor heap as one array", issue #57, the maintainer holds it).

- `VK_EXT_mutable_descriptor_type` and the `mutableDescriptorType` feature are offered, and so is
  `VK_EXT_descriptor_heap` (features `descriptorHeap`, `descriptorHeapCaptureReplay`): RADV 26.3
  advertises it unless `RADV_DEBUG=noheap` is set (`radv_physical_device.c`:
  `.EXT_descriptor_heap = !(RADV_DEBUG(instance, NO_HEAP))`). vk-mutprobe and vulkaninfo on the
  reference system both report it (2026-12-01); a first probe run that printed `false` had it hidden
  some other way. Both routes are open.
- Per-type descriptor sizes (GFX12): sampled/storage image 32 B, uniform/storage texel
  16 B, uniform buffer 16 B, storage buffer 16 B; descriptor buffer offset alignment 4.
- Today's seven typed bindings (layout::make): 235 MiB of set-0 layout and 12,910,592
  per-stage descriptors against `maxPerStageResources` 8,388,606 (the 01688/01687/03428
  VUIDs). One mutable binding with the six allowed types (sampled, storage image,
  uniform texel, storage texel, storage buffer, uniform buffer), count
  `RAW_TWIN + heap_slots` = 3,342,336: per-slot 32 B (the largest of the allowed types),
  set-0 layout **102 MiB**, per-stage descriptors **3,344,393** - the VUIDs go. The
  allowed-type list does not change the slot size as long as one 32-B type is in it (the
  four-type list without UBO/UTB is also 32 B; storage-buffer-only is 16 B). The full-size
  buffer allocates device local and BAR-mapped (`use_direct_descriptors` has room; heap
  16,304 MiB).
- **One slot holds ONE descriptor at the slot start.** The ACO assembly of the test
  shader shows every access kind loading the whole slot (`s_load_b256` at
  `binding_offset + index*32`, offset alignment 4) and running on those bytes:
  `buffer_load_b32` (raw), `buffer_load_format_x` (texel) and `s_buffer_load_b32` (UBO)
  on the first 16 bytes, `image_load`/`image_store` on all 32. There are no per-type
  sub-offsets inside a slot.
- The payload matrix (one valid descriptor in the slot per dispatch, the kinds of the
  same family reading it): **all cells true**. One image descriptor serves sampled fetch
  (`OpImageFetch`), storage read (`OpImageRead`) and storage write (`OpImageWrite`); one
  buffer descriptor serves uniform texel fetch, storage texel read, raw SSBO load AND
  store, and UBO load. The sampled vs storage image type bits (word 7, 2 vs 3) and the
  texel format bits (R32UI) do not gate these ops on RADV. So each family is provably
  one array.
- **A descriptor read through the other family's op faults the GPU.** An image
  descriptor's bytes through a buffer op (and vice versa) produced a GPUVM fault twice;
  a half-written slot faults too. On the console a cross-read reads garbage (the
  descriptor bytes are defined); on RADV it is a device loss. A strict one array (slot i
  holding one descriptor for image AND buffer kinds) carries that risk on any
  shader-kind/view-kind mismatch the title produces, and a nulled slot there can hold
  only one family's null. The seven typed arrays of today's layout keep cross-family
  reads on their own binding's null - any port preserves that guarantee or solves the
  fault otherwise.
- `vkGetDescriptorEXT` with `VK_DESCRIPTOR_TYPE_MUTABLE_EXT` does **not** compose a
  slot: it writes a 6-byte header only. Descriptors are written as concrete types
  (exactly what descjob does today into the typed bindings).
- Null slots read zero through every kind with no fault, using the run's own null forms:
  a buffer descriptor at address 0 with `VK_WHOLE_SIZE` range (descjob's `buf_blob`) and
  an image descriptor with a null view under `nullDescriptor`.
- Pipelines over descriptor-buffer sets need
  `VK_PIPELINE_CREATE_DESCRIPTOR_BUFFER_BIT_EXT` (vkback's `pipejob::make` sets it; the
  probe's first build did not and VVL flagged 08117/08600).
- Under the Khronos validation layer the probe's one-binding usage (six shader variables
  sharing binding 0 of a descriptor-buffer set, mutable list, the dispatches above)
  reports **no validation errors** - the shared-binding precedent (vkd3d-proton's
  `VKD3D_BINDLESS_MUTABLE_TYPE`, state.c:8174-8203, same pinned dxil-spirv b540c8a2) is
  confirmed on RADV. A two-binding shape (image family and buffer family as separate
  mutable bindings) is the same result.

## Open

- The matrix proves the buffer family with R32UI descriptors. Whether a typed view's
  texel-form descriptor (a non-R32 DXGI format) also serves the structured and raw reads
  of the same slot is untested - a desccheck-style test with real strides and formats is
  the next check before any game run.
- The direction decision (issue #57): one array, a family split, raw records or raw
  addresses. A two-family backend is measured in a local branch (binding 0 image family,
  count `heap_slots`; binding 1 buffer family incl. the texel buffers, count
  `heap_slots + RAW_TWIN`; per-stage 4,589,577, set 0 89 MiB, write path 9 positions to
  3) and is held until the call.

## Notes

- The probe's first search phase (placing a concrete blob at candidate offsets and
  dispatching) was removed: the ISA already gives the answer (offset 0, no sub-offsets)
  and the search read half-written slots (faults).
- The MUTABLE-typed get_descriptor header (6 bytes, varies per run) is dumped, not
  dispatched.
