# vkback: the renderer (Vulkan, RADV)

vkback records the title's command lists straight into Vulkan while the title runs. It is built into
`libvkback_unix.so` (`greenfield/wine/vkback-unix`), the Unix side of Wine, and driven by `live.rs`: the
title's calls arrive as an event stream (vicrec's format) and are recorded on Vulkan as they happen.
Shaders come from the translator (console ISA to DXIL, `crates/victory-shader`) through dxil-spirv; title
memory is GPU memory at the console's addresses (`greenfield/umem`).

The offline capture tools (`vk-replay` and friends) are gone; the remaining tools are in `src/bin/`
(`vk-store`, `vk-xlcost`, `vk-mutprobe`, `vk-scopetest`).

Read first: `docs/AGENTS.md` (the codebase rules) and `docs/learnings/`. Every switch is documented where
it is read and listed in `greenfield/tools/policy/toggles.txt`.
