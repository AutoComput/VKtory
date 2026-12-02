# Running the game and probes

## Current state (2026-12-02)

- Every run: `tools/lock.sh gpu` with `GPU_RUN_MSG`, `wineserver -k` inside the lock, MangoHud on
  (off for captures). Every build: `tools/lock.sh build` (one at a time, low priority). Measurement
  runs take no shots and hold the build lock.
- Tools that work: RenderDoc capture of the live game (replay of a world capture does not fit
  in RAM yet), RGP headless under Xvfb (wrapper untested), Vulkan validation layers,
  `VICTORY_STACKS`, perf from a user-space package, hardware watchpoints (DR0-3).
- Open: one shared, parameterised run script in the repo instead of each agent's copy in
  the scratch dir (docs/TASKS.md).
- With `VKTORY_SAVE` and `VKTORY_LOCK=1`, the GPU lock covers save backup, activation, the title run,
  and restoration. Otherwise a second run can replace the shared prefix save before waiting for the
  GPU lock (reproduced with two concurrent fixture runs, 2026-12-02).

## Rules that came from incidents

- **A lock error stops the command.** Only lock contention should wait. An invalid or unwritable
  lock path must fail before launching the build or the measured run, since running through it would
  make both the results and the shared GPU state unreliable.

- **Locked launches use a new shell.** `tools/play.sh` exports the resolved checkout path and
  run options to the shell started by `tools/lock.sh`. With `VKTORY_ROOT` only set in the
  parent shell, a measured launch used `/tools/proton-run.sh` and exited 127 before starting Wine.

- **Every GPU or game run goes through**
  `tools/lock.sh gpu <label> <cmd>`, and runs
  `wineserver -k` inside the lock when done. Set `GPU_RUN_MSG="<what this run tests, under 60
  characters>"` in the environment of tools/lock.sh gpu: the maintainer's status line shows the label,
  elapsed time and that message (2026-11-27).
- **MangoHud is on for every run** (since 2026-11-27, in tools/lock.sh gpu): `MANGOHUD=1` plus a
  `MANGOHUD_CONFIG` with fps, frame time, CPU/GPU load and clocks, VRAM, RAM and IO. It is a Vulkan
  layer, so it draws onto vkback's swapchain in the game window. Its fps is vkback's present
  cadence, not the title's frame time (use VKB_LAT for that). Capture runs (RenderDoc, RGP) set
  `MANGOHUD=0` so the overlay's draws stay out of the capture. VKB_LIVE_SHOT reads the image
  before the present, so shots don't show the overlay.
- **Builds go through the build lock** (`tools/lock.sh build <label>
  <cargo command>`): one build at a time, at low priority (it adds `nice -n 19 ionice -c3`; pass
  `-j 6`), so measurement runs keep at least 10 cores. Note the load average with every
  measurement run.
- **Hardware watchpoints work under Proton, but don't trust DR6/DR7 in the handler.** DR0-3 set via
  SetThreadContext trap on own and other threads (<scratch>/drprobe). Wine sometimes delivers the
  trap with DR6 and DR7 empty; a handler that passes those on as unhandled 0x80000004 kills the
  title (crash runs c11, c13). Claim every single-step without the trap flag and find the slot by
  content (crates/victory-loader/src/drwatch.rs, 2026-11-27).
- **Screenshot runs are not measurement runs.** *Superseded 2026-11-29 (fastshot):* a shot now costs the renderer
  12-37 us (present/shot.rs; tools.md "Screenshots"); before, it stalled the renderer 1.5-2.7 s per shot (perf agent, i3,
  2026-11-27: blit wait plus a 33 MB PPM and the raw source written on the renderer thread). MEASURE=1 still takes no
  shots (their copies and the writer threads' CPU are not part of the measured scene). Measurement runs take no shots and hold the build lock for the game part
  (`flock <lock dir>/build.lock ...`), so no build competes. The load
  average before a run says little: it is mostly the previous run's game. Never kill processes you didn't
  start. Probes that take seconds and under 1 GB of RAM may skip the lock while
  the maintainer plays.
- **/tmp is tmpfs, which means RAM.** On 2026-11-26, 9 GB of agent temp files
  (replay PNGs, Wine test prefixes, texture dumps) in the session scratchpad
  squeezed the playing game into compressed swap (zram). Put big files under
  `<scratch>/`.
- **Never restore the full 14 GB capture while the game runs** (swap reached
  17 GB).
- A long replay holds the GPU lock and blocks the maintainer. Check
  `<lock dir>/gpu.holder` before starting one, and keep
  replays short.
- The game dump `$VKTORY_GAME_DIR/` is read-only.

## Unattended runs

- `VICTORY_KEYS_FILE=<windows path>` plus
  `$VKTORY_DATA/probes/autorun.sh <run-dir> <world-secs>` presses Enter
  every 4 s until the log shows at least 1000 draws per frame three times in a
  row, lets the world run, then ends the run by killing its own `timeout`
  process.
- Run-folder template: `inner.sh` from a recent live run, for example
  `<tmp>/live-play/inner.sh` (env switches, Proton prefix
  `$VKTORY_DATA/proton-capture`, keys file).

## Reading a run

- Per-frame line: `victory_gpu::host: X fps, Y ms/frame (...)`. Strip ANSI codes
  first (`sed 's/\x1b\[[0-9;]*m//g'`). World frames have at least 1000
  draws/frame.
- `dropped N/frame without a host pipeline: <reason>` names the reason. "a stage
  of the ray-tracing structure builder, which is off" is expected; "being made"
  means pipelines still compiling.
- umem status: `victory_hle::modules::umem: umem: vram ... gtt ... | errors N`.
- Before blaming code for slowness, check `free -g`, `/proc/pressure/{memory,io,cpu}`,
  `top` (wineserver, backups like restic), and the GPU's `gpu_busy_percent`.
  `perf` and `strace` aren't installed system-wide. perf runs from a user-space package
  (`<scratch>/cpu/perfpkg/root`, `--user-callchains`; how to use it: vkback-live-cpu.md and
  perf-spikes.md, "How to run / profile now").

## Debugging tools: check first (2026-11-26)

- **Correction / lesson:** we spent hours hand-tracing a black vkback window before
  noticing that neither RenderDoc nor the Vulkan validation layers were installed. Rendering
  debugging is a solved problem: install and use the standard tools before writing ad-hoc dumps.
- Installed 2026-11-26: `renderdoc` 1.46 (implicit layer `/etc/vulkan/implicit_layer.d/renderdoc_capture.json`,
  enable with `ENABLE_VULKAN_RENDERDOC_CAPTURE=1`; in-app API `/usr/lib/librenderdoc.so`; no Python
  module, so analyse with `renderdoccmd convert -c zip.xml` or `qrenderdoc --python`) and
  `vulkan-validation-layers` (`VK_LOADER_LAYERS_ENABLE=*khronos_validation*`,
  `VK_KHRONOS_VALIDATION_LOG_FILENAME=<file>`).
- Both work on vkback's own native Vulkan device inside the Wine process (the unixlib).
- The old "RenderDoc can't capture the live game" note (port2/vk30, boot RAM blow-up) is fixed:
  the cause was RenderDoc keeping a copy of the 2.46 GB shared vkback pipeline cache; vkback
  skips the shared cache under RenderDoc since greenfield/main 753dd4c0. See the next section.

## RenderDoc on the live game (2026-11-27, capture-tools r1-r10)

Scripts: `<scratch>/capture-tools/` (`run.sh`, `inner.sh`, `replay.sh`, `py/cb.py`,
`py/capopts.py`, `bin/procmem.sh`). *Solid:* taking a complete world capture (r6, r10).
*Not solved:* replaying it. A 20 GB world capture doesn't fit on this PC yet (point 7). Each step on its own works
(`OpenFile` succeeds on r6 and r10; driver Vulkan, local replay supported).

1. Build vkback from greenfield/main (753dd4c0 or later skips the shared pipeline cache under
   RenderDoc; `RDC_XDG=1` in `inner.sh` does it for older builds). Make a run dir, copy in
   `victory.exe` and `libvkback_unix.so`.
2. **Use a warm cache.** `VK_FROM=<earlier run dir>` makes `run.sh` reflink that run's `vk/`
   (containers and translated shaders) into the new run. *Superseded 2026-11-28 (shader-db.md):* a build
   with the shader databases keeps containers and translations in the shader store and every run reads them
   there; its run folder has no `vk/` cache to carry over, `VK_FROM` does nothing for it. A cold run drops every draw whose pipeline is
   still "being made" for its first minute (r7: 825,190 graphics and 58,245 compute ops; r8 on r7's
   cache: 1). A capture taken cold shows a frame the title never meant (r6 was cold; r10 is warm and
   is the reference capture). After a translator change (TRANSLATOR_VERSION bump) re-prewarm
   (`<scratch>/int/prewarm.py`, which takes the loop limit from the cache folder name) or make one plain
   run first.
3. Start it inside the GPU lock:
   `VK_FROM=<warm run> RDC_AT=20 RUN_SECS=1500 ./run.sh <run-dir>`. `run.sh` sets `MANGOHUD=0` for
   RenderDoc runs (tools/lock.sh gpu turns MangoHud on, and its overlay draws would land in the capture).
   `inner.sh` sets `ENABLE_VULKAN_RENDERDOC_CAPTURE=1`, `RENDERDOC_DEBUG_LOG_FILE=<run-dir>/rdc.log` and
   `RENDERDOC_CAPOPTS` (softMemoryLimit 2048 MB, made with `py/capopts.py`: without it RenderDoc holds
   all initial states in RAM and the run dies). `RDC_AT=<s>` touches `<run-dir>/shot.rdc` that many
   seconds after the world loads, and vkback captures one frame to `<run-dir>/shot-rdc_capture.rdc`.
4. **The run ends on RenderDoc's `Written to disk` line** (core.cpp:2225), not on a timer. With
   `RDC_AT` set, `run.sh` gives autorun no world limit, and `inner.sh`'s capture watcher ends the run
   (its own `timeout` process) once that line is in `rdc.log`. It gives up when `Finished capture`
   doesn't come within `RDC_WAIT` s (default 300). Progress goes to `<run-dir>/capture.txt`.
   *Why:* r5 was ended by the autorun timer 1 min after `Finished capture`. `Finished capture` only
   ends the frame; the .rdc was 2.35 GB and qrenderdoc said "File is corrupted: Unrecognised section
   type".
5. Numbers (r10, warm, 2026-11-27): about 1.5 min from the trigger to `Finished capture` (the
   frame runs at a few fps under the layer), then 2.5 min of writing; 253 s in all. The capture section
   is 19.7 GB raw and 6.6 GB on disk (zstd, 32 %): it holds every referenced VkDeviceMemory whole,
   and umem's pools are a few huge allocations, so all title memory goes in. RenderDoc deletes its
   `rdoc_*.bin` temp files itself once the write completes (none were left after r6 or r10; only an
   interrupted write like r5's leaves them). MemAvailable bottomed out at 6.6 GB (memguard ends runs
   below 3 GB).
6. Open it headless with `replay.sh <file.rdc> <out.txt> [script.py]`. It runs
   `QT_QPA_PLATFORM=offscreen qrenderdoc --python` inside the GPU lock (a replay uses the GPU and as much
   RAM as the game), logs MemAvailable, qrenderdoc's peak RSS and swap use to `<out.txt>.mem`, and ends
   qrenderdoc below `MIN_MB` (default 4096) MemAvailable. The default script `py/cb.py` lists the
   draws (`LIST=<n>`, 0 = all) and dumps one draw's shaders, constant buffers (bytes as hex and floats,
   or the variables of push-constant blocks), SRVs/UAVs and render targets (`EID=<event id>`, default: the
   first draw with >= 1000 indices and a pixel shader after the middle of the frame). API used:
   `rd.OpenCaptureFile`, `OpenFile` (check it first: a truncated file fails at once), `OpenCapture`,
   `GetRootActions`, `SetFrameEvent`, `GetPipelineState`, `GetShaderReflection(stage).constantBlocks`,
   `GetConstantBlock(stage, i, 0).descriptor` (`resource`, `byteOffset`, `byteSize`), `GetBufferData`,
   `GetCBufferVariableContents`, `GetReadOnlyResources`, `GetReadWriteResources`. More examples
   (vertex output, render-target min/max): `<scratch>/live3-rd/vs.py`. End scripts
   with `os._exit(0)`, or qrenderdoc keeps running.
7. **Replay RAM is the blocker (hand-off, 2026-11-27 03:20).** Every buffer with a device address is
   force-referenced (RenderDoc vk_resource_funcs.cpp:2257, "we can't track when it's used by address"), and
   vkback's in-place title memory is BDA, so every world capture holds all title memory (~20 GB). No capture
   option shrinks it (refAllResources is already off). Stock RenderDoc keeps a host-visible upload copy of
   every memory object's initial contents for the whole replay (vk_initstate.cpp ~1573-1647), on top of the
   memory itself.
   Replays of r10 (`<run-dir>/cb*.txt.mem` holds the curves):
   - Stock 1.46: 24.5 GB used plus 5 GB swap after 36 s, still loading; the guard ended it at 2 GB.
   - Patched (`RDOC_MEM_DIRECT=1`, host-visible memory contents written in place, no upload copy): RSS
     8.2 GB, then "radv/amdgpu: Not enough memory for command submission" and device lost at 21.6 s.
     GTT is capped at 16 GB (TTM, `mem_info_gtt_total` 15993 MB), and with `UMEM_PLACE=gtt` the
     title's 12.6 GB of GTT plus the image upload copies go over it.
   - Patched plus `RDOC_GTT_TO_VRAM=1` (GTT memory types allocated from the host-visible VRAM type,
     ReBAR): RSS 10.1 GB, MemAvailable 1.4 GB at 24 s; the guard ended it. 12.6 GB of title memory
     plus vkback's 7.9 GB of VRAM don't fit in 16.3 GB of VRAM, so the kernel evicts to system RAM.
   Patched build: `<scratch>/capture-tools/rdbuild/lib/librenderdoc.so` (v1.46 sources in
   `capture-tools/src/renderdoc`, diff `rdbuild/victory-renderdoc-1.46.patch`). It is used only for replay,
   through `LD_LIBRARY_PATH`, which beats qrenderdoc's RUNPATH. `replay.sh` uses it by default
   (`PATCHED=0`: system library). Placing title memory in VRAM at capture time is no way out: the boot
   stalls (memory-placement.md, vkback-live-textures-pipelines.md).
   Next steps, cheapest first:
   - (a) Also skip the upload copies for images: apply them once at load and free them, accepting that
     render targets aren't reset when replaying backwards.
   - (b) Free the upload copy of each memory object after its first apply: same caveat, but works
     without the remap.
   - (c) Capture with less title memory resident: an earlier scene, or a lower `VICTORY_UMEM_MAX_TOTAL_MB`
     if the title copes.
   - (d) GFXReconstruct, which replays without keeping initial copies.
   - (e) Replay on a machine with 64 GB.
   Keep the r10 .rdc (6.6 GB, warm, c51a0cb4) as the test capture; r6's (cold) can go once the
   maintainer approves.

## RGP (Radeon GPU Profiler) headless

RDTS lives in `<scratch>/tools/rdts`, Xvfb/xdotool in
`<scratch>/tools/xpkg/root` (user-space). *Solid* for the manual steps
(done 2026-11-27 on `<scratch>/cpu/g37/rgp`); the wrapper `capture-tools/bin/rgp.sh`
(`open <file.rgp>`, `pane expensive|events|...`, `click`, `key`, `shot <png>`, `close`) is
untested.

0. Capture (from perf-spikes.md hand-off 1): `MESA_VK_TRACE=rgp
   MESA_VK_TRACE_TRIGGER=<run-dir>/rgp.trigger RADV_THREAD_TRACE_INSTRUCTION_TIMING=false` in the
   run's env, then `<scratch>/cpu/rgp.sh <run-dir> <secs after world...>` touches the trigger and
   moves the captures (RADV writes them to `/tmp/<exe>_<date>_frame<N>.rgp`) into
   `<run-dir>/rgp/`. g37 has four world frames (frames 1628-1631, ~230 MB each). Tracing drops
   the world to ~0.6 fps.
1. `LD_LIBRARY_PATH=$X/usr/lib $X/usr/bin/Xvfb :77 -screen 0 1920x1080x24 -nolisten tcp &`
   with `X=<scratch>/tools/xpkg/root`.
2. `env -u WAYLAND_DISPLAY DISPLAY=:77 QT_QPA_PLATFORM=xcb RadeonGPUProfiler <file.rgp>`.
   Without `env -u WAYLAND_DISPLAY` Qt opens RGP on the maintainer's real desktop and the Xvfb stays
   black.
3. Drive it with xdotool (same `LD_LIBRARY_PATH`) to resize the window and click panes, and
   take screenshots of its window with `DISPLAY=:77 import -window root shot.png`.
4. RAM peaks at ~4.5 GB while it loads a capture: don't open one while a game run is going.
5. No pass names in RGP or RenderDoc, and none are coming from the title: <title exe>
   has PIX compiled out (2026-11-27). The exe has no PIX strings (ASCII or UTF-16) and no PIX event
   runtime import. No list slot without a method was called in r5-r10 (every unmapped slot logs
   "method not implemented" once, so PIX BeginEvent/EndEvent/SetMarker would show up there).
   The queue's marker slots 11-13 now log once
   ("queue PIX marker or event called", greenfield/capture-tools 43082cf7), and r6/r10 logged
   nothing. Labels would have to come from vkback itself (e.g. per command list or per pass kind),
   not from forwarding.

## When a run is slow: measure first, theorise second (2026-11-26)

- **Correction / lesson:** on 2026-11-26 the vkback boot delay and intro lag were blamed first on
  shader compiles, then on a "wait that times out" (from one `top -bn1` sample, which is
  unreliable for per-thread %CPU). Both were wrong. One stack dump showed the real cause in
  minutes: CPU reads of VRAM.
- Checklist, in this order, before any theory:
  1. `VICTORY_STACKS=<s>,<s>` (victory-loader `stacks.rs`) during the slow phase: where is
     every thread?
  2. Per-thread CPU over several seconds (`top -H -d 2 -n 3`, the last sample), not one snapshot.
  3. A/B placement: rerun the same phase with `UMEM_PLACE=gtt` and the pool kind `gtt`. If the
     speed changes, it is placement (CPU reads of VRAM/WC).
  4. GPU busy (`gpu_busy_percent`) and vkback's profile line.


## Skipping the prison-cell cutscene (maintainer tip, 2026-11-27)

Holding pad A after the loading screen skips about 2 minutes of cutscene into the cell. On the
stand-in pad A is Enter. The keys file takes `<key> <seconds>` lines to hold a key (greenfield/main
after 2026-11-27 ~10:00); autorun.sh appends `Enter ${SKIP_HOLD:-10}` when it first sees world frames
(SKIP_HOLD=0 keeps the cutscene). Older exes ignore that line with a warning. Confirmed by the
maintainer on run int/n2 (10 s hold, 2026-11-27).
