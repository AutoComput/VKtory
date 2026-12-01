# A8_UNORM: UI text missing in menus and the HUD (2026-11-30)

## Current state

- *Solid* (fixed): DXGI 65 (A8_UNORM) is made as `VK_FORMAT_A8_UNORM_KHR` (VK_KHR_maintenance5), and its views
  take no swizzle, as vkd3d-proton (utils.c:106; resource.c `vkd3d_set_view_swizzle_for_format` swizzles
  (0,0,0,R) only where A8 is emulated as R8). Before, vkback made A8 as R8_UNORM with the (0,0,0,R) view swizzle.
- Symptom fixed: text in scrolled or clipped UI areas was missing (controls menu: the left list and the tab names
  between LB/RB; the notoriety HUD), other text was fine.

## What the trace showed

- The UI target (3840x2160 RGBA8) got only the background and one label pipeline; the text pipelines drew and
  wrote nothing there. They draw through a full-screen A8_UNORM mask (3840x2160) that stayed empty.
- The mask is a render target: the pixel shader exports the coverage in alpha. An R8 attachment keeps red and
  drops alpha, so every write to the mask was lost and the text drawn through it was masked out.
- **Correction:** the first suspect was the stencil test (the text pipelines bind the UI's D16S8 DSV, stencil
  cleared to 7). A trace with stencil and depth state per draw showed stencil and depth off on every UI pipeline.
- **Correction:** making A8 images A8_UNORM_KHR alone made *all* text vanish: the views kept the R8 emulation's
  (0,0,0,R) swizzle, and red reads 0 on an A8 image. The fix needs both halves (format and no swizzle), as
  vkd3d-proton has them.

## Notes

- A8_UNORM_KHR needs VK_KHR_maintenance5; vkback enables it when the device has it (`dev.rs`), RADV does. There is
  no R8 fallback for devices without it (vkd3d-proton keeps one).
- No unordered (storage) views of A8 images were seen in ~70 minutes of play. RADV (Mesa 26.3, RX 9070 XT) does list
  storage support for A8_UNORM_KHR, linear and optimal (`vulkaninfo --show-formats`), so one would work. `fmt::dxgi`'s table and frame's `vkformat` row both name A8_UNORM_KHR now; vk-texdiff compares
  A8 views on both sides as A8_UNORM_KHR.
