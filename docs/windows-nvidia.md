# Windows and NVIDIA

VKtory on Windows itself (no Wine), on an NVIDIA card. The target system stays Linux + RADV
([README](../README.md)); everything here is behind `cfg(windows)`, a device limit or a switch.

Measured on: RTX 5070 Ti (16 GB), driver 621.40, Windows 11, 24 threads, 64 GB RAM.

## State

- The title boots, plays its intro at 30 fps and reaches the world.
- The world shows a picture: HUD, characters, lights, fog. Lighting is wrong (unlit silhouettes, haze):
  the ray-tracing structure builder is off in these runs and some wave64 compute programs have no exact
  32-lane form yet.
- World frame: 0.85-0.95 s (about 1.1 fps), nearly all of it GPU time; recording takes 0.10-0.16 s.

## Building and running

```powershell
tools\build-tools.ps1        # once: glslc and dxil-probe under %LOCALAPPDATA%\victory
scripts\play.ps1 -Tables <BCPack tables file> -More @{ VKB_PIPE_WAIT_MS = '50'; VKB_NO_RTBUILD = '1' }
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
| `VKB_NO_RTBUILD=1` | the ray-tracing structure builder's pipelines are left out (three of its dispatches cost 0.3 s a frame here) |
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

| Part | Time | |
|---|---|---|
| Compute dispatches | ~545 ms | 2,800 dispatches, spread over many programs |
| Epoch prologues | ~440 ms | 11,000 a frame at ~38 us: barrier, descriptor copies, one clamp dispatch per ExecuteIndirect record, barrier (sync.rs `close_epoch`) |
| Draws | ~64 ms | 3,900 draws |

## Open

- Exact 32-lane forms for the wave64 compute programs the translator refuses ("wave-wide branches in a
  thread group of several console waves").
- The cost of an epoch prologue on this device.
- The structure builder on this device (lighting without it is wrong).
