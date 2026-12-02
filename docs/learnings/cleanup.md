# Cleanup: the D3D12 path removed from the PE side (2026-11-29)

Agent: cleanup. Branch greenfield/cleanup (worktree VIctory-gf-clean). Inventory with the full list:
<scratch>/cleanup/inventory.md. Runs and numbers: <scratch>/cleanup/runs/, metrics.sh.

## Current state
- No host D3D12 device is made any more (vkd3d-proton is not initialised by the PE side). crates/victory-gpu
  went from 107.6k to 21.1k lines; victory.exe from 15.5 to 8.0 MB. VICTORY_VKBACK is gone on both sides:
  vkback standalone is the only mode.
- What stays on the PE side: the console objects' method tables, the recorder (vicrec events to vkback-unix),
  the fence watcher and landings, the draw state that decides a draw's descriptor slot reads (draw.rs, from the
  PE translation), the heap sync (descriptor/sync.rs, sent.rs), the page watch (watch.rs: heap tracking and
  vkback's texture guards), the umem/HLE hooks, list uploads.
- 140 s world, same script, main 2696602c against cleanup (prison / boat): picture gate PASS on both (against
  main's own bursts); slot reads per list call 5.518 -> 5.520 / 7.165 -> 7.206; fps 15.15 -> 16.23 / 19.18 ->
  20.38; VRAM peak 12878 -> 12101 / 12895 -> 12298 MB; game RssAnon 3181 -> 2963 / 3344 -> 3072 MB; startup
  to world 42 -> 48 / 43 -> 44 s (one sample each: the prison difference is not borne out by the boat).

## Why the host device was still there in standalone (finding)
The draw state only ran when a title list had a host list (list.rs `with_state` -> `host_list`), and a host
list was a real ID3D12 command list on the vkd3d device. Those lists were recorded and never executed; their
only job was to make `draw::State::bind` run, which sends the slot reads vkback consumes (vicrec SLOTS). The
host textures, twins, targets and shadow buffers the D3D12 path made for those never-run lists held 1.9-2.3 GB
of VRAM (vram-struct s2-census). Gating `host()` alone would have been wrong twice: no slot reads at all, and
list.rs `defer_write` then wrote bottom-of-pipe values on the CPU at record time ("without a host GPU nothing
runs later: write now").

## Why the removal was safe
- The decoupled draw state reads the same slots: per list call 5.5177 -> 5.5195 (prison, +0.03 %), 7.165 ->
  7.206 (boat, +0.6 %: the conservative epoch leaves out a few repeats fewer). Its epoch
  (the repeated-table dedupe) is bumped at barriers, copies, clears, resolves and syncs, a conservative stand-in
  for the host list's `changed_something` (texture transitions, refreshes).
- A pipeline's slot reads no longer depend on vkd3d accepting its root signature or on host mesh support: no
  pipeline is refused for a host reason now.
- The translator settings the host device probed (view heap limit 2^21-1, raw twins at 2^21, waves of 64, RDNA)
  are one definition, `victory_shader::emit::set_vkback_host(lanes, rdna)`, used by the PE side and by translate-dir (which
  had a hand-kept copy of them).
- Behaviour that changed on purpose: the PE side no longer starts translating last run's pipelines early
  (pipeline/library.rs went with the D3D12 pipeline cache); `GetDeviceRemovedReason` answers S_OK; the target
  stand-in formats (R9G9B9E5 etc.) are not asked of vkd3d any more (vkback uses the title's formats anyway).
- Flags removed as answered (cleanup-triage.md): VKB_DYN_CACHE, VKB_VB_CACHE, VKB_CACHE_BIND, VKB_DESC_ASIDE,
  VKB_FILL_BYTE_RUNS, VKB_DETILE_ROWS, VKB_FILL_RING_MB, VKB_UPLOAD_RING_MB, VKB_SETUP_MB, VKB_LAG_MB,
  VICTORY_UMEM, VICTORY_UMEM_POOL, the three VICTORY_UMEM_*_MB limits (at the values every run set),
  VICTORY_UMEM_POOL_CHUNK_MB, VICTORY_NO_WATCHDOG; plus 243 D3D12-path `gpu` flags whose code went.

## Pitfalls met
- rustc's dead-code warnings for "methods a, b, c are never used" point at the first one only: cutting by name
  cut same-named methods of other impls (watch.rs `note`, `take`). Cut multi-item warnings by hand.
- Cutting a struct leaves its `impl` blocks: cut those with it.
- Items used only by tests are flagged dead in the lib build: run the test build (native and
  `cargo xwin test --no-run`, the exe runs under plain wine) after a dead-code round.
- Two watch.rs tests (hole publishing, bits answered) failed after the removal: what drove those paths
  (`look_at_holes`, the ask-ahead) was the D3D12 submission's; the tests went with it.

## Left
- watch.rs (2,681 code lines) still carries D3D12-era structure (ask-ahead remains, hole publishing): a pass of
  its own with a gate.
- The PE translation, draw.rs and shader_cache go with the queued row "vkback computes its own slot reads".
- victory-shader `emit::host` (D3D12 test harness) and `victory translate --pipelines`: translator area.
- vkback flags still on the triage's REMOVE list (in lib.rs/live.rs/arena.rs and others: LINEAR_INPLACE,
  MERGE_PASS, NARROW, CLEAR_CONVERT, MARKS, PRESENT_CALL, ROOT_VRAM, SYNC, TEX_POLL, TEX_LAZY, TITLE_KIND,
  GPUCMP, KEEP_DESTROYED, FAULT_SITES, ARENA_BLOCK_MB, STATS, HEAP_SLOTS, TRANSLATE_THREADS, PIPE_THREADS,
  WINDOW, XOR_DETILE, UMEM_BIND_COALESCE), VKB_SHADER_OVERLAY (*done 2026-11-30:* the maintainer kept the line, the switch is gone), VICTORY_POOL_NO_ASSERT
  (needs a decision: it hides a title assert), VICTORY_SHADER_LOOP_LIMIT (translator area).
