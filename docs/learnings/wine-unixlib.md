# Linux code inside Wine/Proton

## Current state (2026-12-01)

- Settled: all Linux work (mmap, ioctl, Vulkan) runs in a Wine unix library loaded by name
  (class 1002), with no Wine headers; umem and vkback share one Vulkan device there.
- Settled: Wine's MEM_DECOMMIT/MEM_RELEASE would clobber umem mappings, so victory-hle's xmem
  hooks keep Wine off umem ranges.
- Settled (2026-11-27): no thread may be inside a unix call when the process ends, or Rust aborts
  with "panic in a function that cannot unwind" (section below); every call goes through
  `victory_gpu::unixgate`.
- Settled (2026-12-01): Wine's first thread stacks lie at the start of the title window
  (0x1_0000_0000), and vkback's live guards made them read-only; the guards now take title
  memory only (section at the end).
- Open: wineserver at 100 % CPU while the world streams in (one observation, *inconclusive*).
- Related: Wine's windows and X errors for the presenter in present.md; sharing memory with
  winevulkan/vkd3d (KMT import) in vkd3d-fork.md.

## Calling Linux code from the PE side (2026-11-26, solid)

- **Proton traps raw syscalls from PE code** (status 0xC0000005). A PE-side
  `mmap` or `ioctl` doesn't work, so all Linux work goes through a unix library.
- A Wine unix library works under Proton Experimental 11 with **no Wine headers
  and no builtin DLL**. The PE side calls `NtQueryVirtualMemory` with class 1002
  (MemoryWineLoadUnixLibByName) and the `.so` path, then calls through
  `__wine_unix_call_dispatcher`. Crates: `greenfield/wine` (umem-unix, umem-pe).
- It is thread-safe from 8 PE threads at once (umem stress test).
- A unix library can own its own Vulkan device next to vkd3d's. For the Vulkan
  backend, umem and vkback must share ONE device, so the GPU can read umem
  allocations directly.

## Wine habits that break our mappings (2026-11-26, solid)

- GPU memory mapped over Wine-committed ranges survives file I/O, VirtualProtect
  and VirtualFree in a test exe (probe `wine-alias`).
- But in the game, **Wine's MEM_DECOMMIT/MEM_RELEASE clobber our mappings.** The
  fix is to hook the title's paths in `victory-hle` xmem.rs (`XMemVirtualAlloc`,
  `title_virtual_free`, `XMemMapPhysicalPages`), so Wine never touches umem
  ranges.
- wineserver handles file access. While the world streams in, it can sit at 100%
  CPU, and the game waits on it (seen 2026-11-26 in the first minutes of the
  world). *Inconclusive*: it coincided with RAM pressure and a backup.

## vkd3d-proton under a throwaway prefix (2026-11-26)

- vkd3d-proton DLLs go into the prefix's system32, with
  `WINEDLLOVERRIDES="d3d12,d3d12core,dxgi,d3d11,d3d10core=n,b"`. Without DXVK's
  dxgi as well, vkd3d can't find d3d12core.

## Process end with a thread inside a unix call (2026-11-27, *solid*: backtrace c1, fix 0ad9ca67)

- Symptom: closing the window (port2 vk35) and every title crash (vk38, perf5 b-85a6021f, correct/c1)
  ended with `panic in a function that cannot unwind` and an abort, with no panic message before it.
- `RUST_BACKTRACE=1` (correct/c1): `panic_cannot_unwind` <- `vkback_unix::live_done` <-
  `__wine_unix_call_dispatcher` <- `start_thread`. When the process ends, Wine ends each thread with a
  forced unwind (`pthread_exit`). A PE thread that is inside a unix call (the fence watcher waits up to
  50 ms in `live_done`) unwinds into the library's `extern "C"` entry, which cannot unwind: abort.
  Runs ended by `timeout` (SIGTERM, EXIT 143) never showed it: only the title's own ends do.
- Not the fix: `extern "C-unwind"` entries. Forced unwinding through frames with destructors or
  `catch_unwind` (both are in the entries) is undefined behaviour in Rust.
- Fix (greenfield/correctness 0ad9ca67): `victory_gpu::unixgate::dispatch` counts calls under way and
  refuses new ones once `close()` ran; `close()` waits up to 2 s for those under way. Called on every
  way out: the title's TerminateProcess of itself, its unhandled-exception filter, CRT abort/terminate,
  lifecycle `end`, d3d12x device removed, and the CRT's exit before the loader ends the other threads
  (`victory_loader::before_threads_end`). Not covered: the loader's `end_process` after its 5 s
  deadline. Any new PE client of a unix library must call through `unixgate::dispatch`.
- Tool: `<scratch>/correct/tools/close-window.py <substring>` sends WM_DELETE_WINDOW (python-xlib;
  xdotool/wmctrl are not installed), so a run can end through the title's own close path.

## Live guards on Wine thread stacks (2026-12-01, *solid*: captured, fixed in `live_protect`)

Measured on an RX 7900 XTX (RADV), Ryzen 7 7800X3D, GE-Proton 11-14, Series X mode, not on the
machine named in README.md.

- Symptom: SIGSEGV of the whole process a few minutes into the world, no PE context in the log.
  First fault in `ntdll.so!__wine_syscall_dispatcher+9` (`pop 0x70(%rcx)`, the syscall frame) at
  0x1_001f_e3f0, a thread whose TLS is at 0x1_001f_f6c0; Wine's `segv_handler` then dies with
  SI_KERNEL. The core shows `[0x1_0000_0000, 0x1_0020_0000)` read-only.
- That range is two Wine thread stacks of 1 MiB: the main thread's (`__wine_main` ->
  `virtual_alloc_thread_stack`) and one `NtCreateThreadEx` makes at process start. It is also where
  xmem's `address_range` starts the title window (`1 << 32`); the title's first umem mapping came
  2 MiB above. The title names addresses in it anyway: a buffer view (vkback: "buffer view over
  memory umem does not back") and a texture at 0x1_0000_0000.
- vkback asks to guard every texture filled from title memory (`watch_texture` -> `OP_LIVE_GUARDS`
  -> `live_guard`), whether umem backs it or not. `live_protect` tried the run in one
  `VirtualProtect`; Wine refuses one across two views, and the block-by-block retry made all 32
  blocks read-only. Unlike `guard`, it never asked `is_view`.
- Caught with GDB on mprotect/pkey_mprotect/mmap/munmap/mremap over the range: 32
  `mprotect(block, 0x10000, PROT_READ)` from `NtProtectVirtualMemory` (kernelbase `VirtualProtect`)
  on two PE threads; /proc/<pid>/maps showed the stacks `r--p` the same second, and the core's
  faulting thread was the one at TLS 0x1_001f_f6c0.
- Fix: `live_protect` guards only blocks `is_view` accepts (`live_title_block`), as `guard` does;
  the others stay writable, are counted in `LIVE_NOT_TITLE`, and the first 16 are logged. The same
  run from a blank save then passed the point: the refusals logged for 0x1_0000_0000 onwards, both
  stacks `rw-p` throughout, no core.
- Open: why the title names addresses below its first umem mapping, and whether the title window
  should be reserved before Wine makes its first threads, so no Wine allocation can land in it.
- Cost (2026-12-02, *solid*: #171, A B B A): asking `is_view` per guarded block halved the world fps on an
  RX 9070 XT (boat start 13.5/14.2 fps vs 25.0/26.4 without it). Under Wine a `VirtualQuery` walks the region's
  page bytes to its end with `virtual_mutex` held (~100 us; Flezzonkeys' trace, TheRifai's counter #219), and
  every thread that touches memory waits on that mutex. Blocks are guarded again thousands of times a second
  while the world streams in. The guards now keep what the runtime gave the title (`title_owns`,
  watch/umemranges.rs) and ask Windows at most once per other block. Rule of thumb: no `VirtualQuery` (or any
  call into Wine's virtual memory code) on a per-block or per-draw path.
