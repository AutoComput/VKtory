# Target-less draws in the boat cutscene (flickercap, 2026-12-01)

Tool: vkback `tlcap.rs` (`VKB_TLCAP`), greenfield/flickercap; catalog entry in `docs/tools.md` ("Target-less
draws over 3 frames"). Runs: <scratch>/flickercap/runs/s1-s3 (scripted F9 marks, boat start without cutscene skip, base
main 0abee3ec1). TASKS item: "Shadows flicker on a character in the boat start cutscene".

## Current state

- *Solid (s1-s3, 12 marks):* the boat cutscene draws 4-6 target-less draws a frame. Three to five of them rasterise
  volumes into an **80x45 tile grid** (2560/32 x 1440/32): viewport `0+80, 45-45` (y flipped), scissor 80x45, triangle
  lists, cull FRONT, conservative rasterisation ON, sample count 1, ForcedSampleCount 0, depth clip off. Their UAVs: one
  R8_UINT tile flag image and R32_UINT tile bitmasks (contiguous bit runs: depth-bin occupancy per tile), input an
  R32G32_SFLOAT 80x45 image (per-tile depth range). One more is a **640x360** draw (PS 4273011b..., one image atomic OR,
  viewport depth 0..0, cull BACK, conservative off) whose UAV slot came with no op (index slots or an earlier call;
  also with `VICTORY_VKBACK_DEDUPE=check`), so which image it writes is not known yet. *Solid (s3, 4 marks x 3
  frames):* it is none of the UAV-capable 640x360 images: the before/after copies around it changed 0 texels in all
  of them. Its shader scatters: the texel is `ConvertFToU(TEXCOORD x constant-buffer scale)`, so the image size is
  not the viewport's. *Solid (s4, s5):* resolved through its descriptor table: an R32_UINT 640x360 image. It is all
  zero before and after the draw in every frame of 2 marks, and an indirect draw (pipe 0x51861a30 in s4) reads it.
  The 640x360 draw itself is an ExecuteIndirect draw, so its vertex count comes from the GPU. Either it draws nothing
  in this scene or what it ORs is 0. Next: read its indirect arguments at a mark.
- *Solid:* **no missing barrier (brief cause 1).** Every first read of a written tile image (dispatches 0x352c3c70 /
  0x33ae44e0 / 0x33b24950 in s1) had title barriers naming that image or all UAVs in between (9-162), and vkback turns
  every title barrier into a global barrier before the next op (`barrier` -> `need_barrier` -> `pre_op_precise`).
- *Solid:* **no unordered writes (cause 2).** The pixel shaders only use order-independent operations: 5ad3a82b...
  atomic Or x40, SMin/SMax/UMax x10 (buffers and R32 images) and a store of the constant 1 to the R8 flag image;
  c3f65a5e... and 4273011b... image atomic Or only (`tlcap.py --spirv`). No interlock (no ROV).
- *Solid:* **state honoured (cause 3):** conservative rasterisation is made (80 pipelines with it in s1), nothing in
  `host_state` is dropped for these pipelines. **Area (cause 4):** the 16384x16384 render area does not clip the 80x45
  and 640x360 viewports.
- *Inconclusive:* tile masks between consecutive frames: in a near-still two-character shot (s1 mark 2) 0.6-3% of
  tiles differ and few flip A-B-A (f0 == f2 != f1): 0 of the flag image, 1 and 9 of two bitmasks. One of the 9 sits
  next to a face (tile 27,15: 0x0 -> 0x1e -> 0x0). With the per-frame jitter changing the depth-range input in every
  tile (3265 of 3600 between frames), conservative binning can differ at edges on the console too. This does not show
  a fault in the target-less pass. The flicker may come from its inputs (the depth range, the volume list) or its
  readers. Next: a maintainer F9 mark at the moment the face shadow flickers, then compare the tiles over the face.

## Found on the way

- *Solid, a deviation of its own:* 5ad3a82b... stores the constant 1 (bits 0x1, float 2^-149) to the **R8_UINT** flag image
  through a **float-typed** storage image (`OpTypeImage %float 2D ... Unknown`, `OpImageWrite`). Vulkan wants the
  view format's numeric type to match the image's sampled type. RADV stores the bits (the copies show 1). The type comes
  from victory-shader `emit/lower.rs` (image store lowering: "stores are taken to write all four channels of a float
  format (the console converts by the view's format)", `textureStore.f32` for every store except the counter case).
  TASKS item: "Image stores are float-typed whatever the view's format".
- vkback drops a pipeline's SPIR-V once it is made (`pipe_made`), so any in-run shader scan must read the shader
  store (`db/tr-*.sqlite`, table `spirv`).
- The PE side leaves out slot reads a list already sent (victory-gpu record.rs dedupe). A per-op slot set is only
  complete with `VICTORY_VKBACK_DEDUPE=check`, and even then the 640x360 draw showed none.
