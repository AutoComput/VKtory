# Picked constant buffers read past the descriptor buffer (issue #75, 2026-12-01)

## Current state (Solid on the RX 9070 XT, Mesa 26.3.1)

- **Cause of the Series S device loss (#75):** a heap-picked buffer read with scalar loads branches on its
  stride entry (victory-shader `lower.rs`, the `picked` path of the scalar buffer load). The constant-buffer
  branch (stride 0: any CBV, or no buffer view) was moved by `raw_twin` to the twin index
  `min(i, 2^21-1) | 2^21`, but as a CBV handle. dxil-spirv maps every heap CBV to set 0 binding 6
  (UNIFORM_BUFFER). vkback keeps CBV twins in binding 4, never in 6.
  - Since #34 (binding 6 = `heap_slots` slots, the last binding of set 0), that read lands 2^21 slots into
    binding 6, i.e. `end + 0xd00000` (13 MiB past the end of the descriptor buffer). That is exactly the fault
    page on the RX 9070 XT (0x1f000000, end 0x1e300000) and on the RX 6650 XT (0x23000000, end 0x22300000),
    although their image descriptors differ in size. Only the 16-byte slots of the last binding line up both.
  - Before #34, binding 6 had 2^22 slots, so these reads hit its null fill: the constants read as zeros,
    silently.
- **How to decode such a fault:** a constant byte distance past the end of the descriptor buffer means
  "last binding, fixed index"; divide by that binding's descriptor size (16 B for buffers on GFX10-12).
- **Fix (branch ss75-devloss, 23293082e):** the constant-buffer branch reads binding 6 at the title's slot
  (the slot's CBV or the binding's null, the bytes the twin was meant to hold).
- **Check:** `<scratch>/ss75b/tools/cbvtwin.py <shader db>` lists SPIR-V that indexes binding 6 at a twin
  index. Before the fix: 639 of 4,552 translations. After: 0 of 4,577.
- **Runs (Series S, 120 world s):** main 440caf954 faulted 2 of 2 (<scratch>/ss75, present ~920). The fix
  ran 2 of 2 clean (<scratch>/ss75b/runs/fix-boat: 2,820 presents; fix-prison: 2,565 presents).

## Open

- The translator still clamps view indices to 2^21-1 (`set_view_heap_limit`, "the null slot below the
  twins"), and the twin index to `(2^21-1) | 2^21`. Since #34 neither slot exists in the typed bindings
  (`heap_slots` = 1,245,184): a garbage index in [heap_slots, 2^21) reads past its binding. For binding 6
  that goes past the buffer end again (stride entries there are 0, so the CBV branch runs). Not seen in a
  run yet. A task needs to own it.
