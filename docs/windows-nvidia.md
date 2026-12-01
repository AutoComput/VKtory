# Windows and NVIDIA

VKtory on Windows itself (no Wine), on an NVIDIA card. The target system stays Linux + RADV
([README](../README.md)); everything here is behind `cfg(windows)`, a device limit or a switch.

Measured on: RTX 5070 Ti (16 GB), driver 621.40, Windows 11, 24 threads, 64 GB RAM.

## State

- The title boots, plays its intro at 30 fps and reaches the world.
- The world shows the right picture (lit rooms, textures, shadows, HUD) with the ray-tracing structure
  builder on and the wave64 compute programs in their exact 32-lane forms.
- World frame, Series X (3840x2160), nearly all of it GPU time (recording takes 0.08-0.15 s):

  | Run | Frame | Picture |
  |---|---|---|
  | structure builder on | 1.9-2.0 s (0.5 fps) | right |
  | `VKB_NO_RTBUILD=1` | 1.0-1.1 s (1 fps) | rooms too dark |

- Series S (`-Console series-s`) loses the device about 10 s into the world: a shader reads an address
  that is no memory (twice in two runs, at presents 1251 and 1274).

## Building and running

```powershell
tools\build-tools.ps1        # once: glslc and dxil-probe under %LOCALAPPDATA%\victory
scripts\play.ps1 -Tables <BCPack tables file> -More @{ VKB_PIPE_WAIT_MS = '50' }
```

`play.ps1` builds `victory.exe`, `vkback_unix.dll`, `vk-store`, `translate-dir` and `rect-gs` into
`%LOCALAPPDATA%\victory\bin\current`, sets the switches a run needs and starts the title. Each run gets
a folder under `%LOCALAPPDATA%\victory\runs` with `err.txt` (the PE side's lines), `vk.log` (vkback),
and `shot-markN.png` for every F9 (or `-Marks N`: one every N seconds once the world shows).
`-GpuProf N` profiles one frame N seconds into the world (`gpuprof` lines in `vk.log`).

## What differs from the target system

| Area | Linux + RADV | Windows + NVIDIA |
|---|---|---|
| Renderer library | `libvkback_unix.so` through Wine's unixlib | `vkback_unix.dll`, same call table, called directly (`victory_gpu::unixgate::load`) |
| Title memory (umem `os.rs`) | amdgpu buffer object, its dma-buf mapped at the title's address | pagefile section; its home view imported with VK_EXT_external_memory_host, further views at the title's addresses over placeholders |
| Memory kinds | VRAM, GTT cached, GTT write-combined | all host memory (only that can be shown at a fixed address) |
| Title window | one 128 GiB sparse buffer at a requested address | two 64 GiB sparse buffers at consecutive addresses the driver chooses (64 GiB is its largest; all sparse buffers share 128 GiB) |
| Sparse bind grain | 4 KiB | 64 KiB |
| Changing part of a mapping | `mmap(MAP_FIXED)` replaces it | the views there are unmapped and mapped again; a thread that meets the gap waits in a fault handler. Pool views are 64 KiB each so a page change replaces whole views |
| Presentation | xcb surface on the title's X window | Win32 surface on the title's window |
| Subgroups | 32 to 64 lanes | 32 lanes: `VICTORY_HOST_MAX_WAVE=32` selects the translator's 32-lane forms; no stage asks for more than the device runs |
| Constant views | uniform buffers (offsets on 4 bytes) | storage buffers, `VKB_CBV_SSBO=1` (uniform buffers start on 64 bytes there, storage buffers on 16, where the title's views sit) |
| D16_UNORM_S8_UINT | native | D32_SFLOAT_S8_UINT (the device has no such format) |
| Tools' output | pipes | files (a pipe read waits for every holder of its other end, and another process can inherit it) |

## Switches added for it

| Switch | What |
|---|---|
| `VICTORY_HOST_MAX_WAVE=32` | translator and dxil-probe: the card's waves have 32 lanes |
| `VKB_CBV_SSBO=1` | constant views are storage buffers (vkback layout and dxil-probe) |
| `VKB_PIPE_WAIT_MS=N` | a draw waits N ms for its pipeline, then is left out until it is made. The driver compiles a pipeline in about 5 s; with the default (60 s) a cold cache holds each frame once per pipeline |
| `VKB_NO_RTBUILD=1` | the ray-tracing structure builder's pipelines are left out (they cost about 0.9 s a frame here; rooms are too dark without them) |
| `UMEM_FAULT_LOG=1` | a line for each fault in title memory that umem's handler passes on, with the recent mapping changes around it |

Both `VICTORY_HOST_MAX_WAVE` and `VKB_CBV_SSBO` are set by `play.ps1`.

## What the device does differently (findings)

- A read of an unmapped GPU address loses the device (RADV reads zeros). A lost device logs the driver's
  fault record with the owner of each address (`umem::Memory::fault_report`, VK_EXT_device_fault).
  Found with it: the overlay's panel buffer freed while a command buffer in flight still read it.
- `vkCreateImage` with a format the device does not offer faults inside the driver; `make_image` asks
  `vkGetPhysicalDeviceImageFormatProperties` first.
- Imported host memory binds into sparse buffers; the card copies through it at 10-12 GB/s.
- A view remap (map + bind + wait) takes 25 us, a commit and decommit 41 us (umem `sparse_timings`).

## Where a world frame's GPU time goes

`gpuprof`, one frame, serialised (the parts overlap in a normal frame):

| Part | Builder on | Builder off | |
|---|---|---|---|
| Compute dispatches | ~1574 ms | ~577 ms | 3,700 / 2,900 dispatches. Longest with the builder on: 3b90165a 285 ms (107 dispatches), c519f7a7 278 ms (one), cb6adcc6 118 ms, 5cf00dc3 118 ms, f22a76fc 109 ms, 269b802f 80 ms, 3cf39f44 77 ms |
| Barriers and descriptor copies | ~590 ms | ~306 ms | 16,000 a frame |
| Draws | ~89 ms | ~90 ms | 6,300 draws |

## Shader reads from imported host memory

A compute shader reading 1 GiB of words through a device address, the same words in VRAM and in
imported host memory (a million threads, 64 reads each; best of three):

| Reads | VRAM | Host memory | |
|---|---|---|---|
| each index from the word before, over 1 GiB | 6.9 ms | 620 ms | 90x |
| each index from the word before, over 1 MiB | 1.4 ms | 211 ms | 155x |
| in order, over 1 GiB | 2.2 ms | 464 ms | 211x |
| each index from the word before, over 64 KiB | 0.3 ms | 0.8 ms | 3x |

All title memory is imported host memory here, so every texture, buffer and structure the title's
shaders read costs this. It is the frame time: the profile's long dispatches are the ones that read
much title memory, and the card reports itself busy at a low power draw.

## VRAM copies of title blocks

umem `shadow` keeps a VRAM copy of a 64 KiB block and binds it in the title window in place of the
host pages; vkback `vramcopy` chooses the blocks: buffer memory the GPU reads and does not write, guarded
against CPU writes by the PE side's texture-watch guards, copied after a second without a write, let go
at the first write. `VKB_VRAM_COPY=0` turns it off, `UMEM_SHADOW_MB` bounds the VRAM.

World frame, structure builder on (one run each):

| Run | Blocks in VRAM | Frame | Dispatches | Barriers and descriptor copies |
|---|---|---|---|---|
| no copies | 0 | 1.9-2.0 s | 1574 ms | 590 ms |
| copies of blocks the GPU only reads | 1.0 GB | 1.9 s | 1206 ms | 654 ms |
| `VKB_VRAM_COPY=3` (study: also the buffers the GPU writes; the CPU then reads old bytes there) | 1.9 GB | 1.2-1.3 s | 720 ms | 501 ms |

Of the title's memory, 4.0 GB belongs to textures the GPU writes (their images are the renderer's own)
and 1.0 GB to buffers made for unordered access, written through unordered views: those are the
buffers the long dispatches read and write. About 70 MB is written by the CPU every few seconds and
stays host memory.

## Open

- Five compute programs keep per-lane branches (e4a9f58e, 2da4beb3, aab1b3c7, 52ab310c, 0ae69044).
- The cost of an epoch prologue on this device.
- Buffers the GPU writes, in VRAM with the CPU's reads served (copied back when the CPU touches them): the study mode shows 0.7 s of the frame there.
- The blocks the CPU writes every frame (constants), read by every shader from host memory.
- 16,000-18,000 barriers and descriptor copies a frame at ~30 us each (0.5 s).
- Two dispatches that stay long with their buffers in VRAM (c519f7a7 283 ms, 5cf00dc3 117 ms).
- The Series S device loss.
