# Debugging tools catalog (AGENTS.md rule 33)

Read this before building a tool; extend an entry rather than writing a second tool. One entry per tool:
question it answers, how to run it, where it lives, cost, limits. Entries marked *(to complete)* were seeded by the
maintainer from reports; the owning or next agent fills in the exact commands.

## Picture: which draw is wrong, and why

### Pixel history of one frame (pixprobe)
- **Answers:** which draw/dispatch writes what at chosen screen points in one frame; first op that writes NaN/Inf,
  huge values, or nothing at all (missing geometry). Found the jar's glass draw and the shore hole (shore-jar).
- **Run:** write `<run>/shot.probe` (lines `x y [win]`, coordinates 0..1) while a run goes; the next frame runs
  per-op and `<run>/shot.probe.txt` lists every changed square per op (op, pipeline shaders on first use, centre
  texel, min/max, nan/inf). `<scratch>/shorejar/hist.py <probe.txt> [point] [--bad] [--img id]` = one point's history.
- **Drivers:** `<scratch>/shorejar/autoprobe.py <run> jar|shore` (arms on a detected scene), `prun.sh <name> jar
  [ENV=..]` (run + autoprobe, ends when done), `probe-play.sh` (maintainer drives, F9 = screenshot + probe frame on a
  6x5 grid).
- **Where:** vkback `pixprobe.rs` (greenfield/shore-jar 9031d2e23), `Dev::buffer_readback` (cached memory).
- **Cost:** one game run under the GPU lock; the probe frame takes ~5 min for ~16k ops; the game freezes meanwhile.
- **Limits:** only changes are logged; one probe at a time; the file is appended across probe frames.

### Every value of one pixel shader in one frame (VKB_VALDUMP)
- **Answers:** which instruction of a pixel shader first computes an out-of-range value (huge, NaN, garbage) at
  chosen texels, and from which inputs (texture fetches, cbuffer loads, interpolants, quad reads): all ~10k 32-bit
  values of the shader at a 32x32 texel square, per arrival (up to 3: two draws, overdraw), from ONE probe frame.
  No bisect, no rebuild per step. Found the jar/bottle speckles' cause (a quad read of a lane that had left: jar.md).
  Replaces the output swap VKB_DUALSRC_SHOW (removed b9a2529ae).
- **Run:** `VKB_VALDUMP=<pixel hash prefix>` in the run env (needs `VKB_LIVE_SHOT`), then a pixprobe request
  (`<shot>.probe`): the square is centred on its FIRST point (0..1 of the 2560x1440 target; `:<w>x<h>` after the
  hash for another size). If no invocation lands there, vkback re-arms a probe at the frame's largest |source 0|
  texel of that shader (twice at most); vk.log: `vkback valdump: ... largest source 0 <v> at x,y; valdump done`
  (`valdump empty`: the shader did not draw that frame). The largest-source-0 number alone is a quick metric.
  User-driven: `[BIN=..] VALDUMP=<hash> <scratch>/jar/valdump-play.sh` (saves/user, F9 = probe at the screen
  centre). Automatic: `VALDUMP_WAIT=1 <scratch>/jar/prun.sh <name> jar VKB_VALDUMP=<hash>` (autoprobe; only
  good for scenes it detects).
- **Read:** `python3 greenfield/tools/valdump.py <run dir> [--px X,Y --layer L] [--thr T] [--trace <spirv id>]`:
  arrivals per texel, texels whose SV_Target exceeds 65504, every value above `--thr` in program order with its
  instruction and operand values, `--trace` = dependency tree of one id following its largest operands.
  Reads `<run>/shot.valdump.bin` + `valdump-<hash>.spv/.slots` (the module as patched, `spirv-dis --raw-id` ids).
- **Where:** vkback `valdump.rs` (patches the pipeline's SPIR-V copy in `pipejob::make`: a store of every scalar
  result through a baked-in buffer device address; atomic arrival counter; atomic max of |SV_Target0|), armed and
  dumped from `pixprobe.rs`. greenfield/jar fd0a70c3b, 26ae0d2fe.
- **Cost:** one run; the patched pipeline is slower in EVERY frame (all invocations store, outside the square to a
  dummy slice): debug runs only. 160 MB host buffer; the dump file is ~130 MB per probe frame.
- **Limits:** one shader (hash prefix) per run; helper invocations store nothing (their values only show through a
  live lane's quad reads); `main` only (not called functions); 32-bit scalars only (no bools, no vectors before
  extraction); the slots of a value defined in a loop hold its last iteration.

### Console ISA vs translated SPIR-V (isa-disasm)
- **Answers:** what the console's own code does (exec masks, s_wqm, DPP fi/bound_ctrl, export patches, kill
  pattern), to compare line by line with the translation's SPIR-V. No run needed.
- **Run:** container from the shader store:
  `sqlite3 "file:$HOME/.local/share/victory/shader-store/source.sqlite?mode=ro" "select writefile('ps.bin', code)
  from container_code where stage='pixel' and hash like '<prefix>%'"`, then
  `greenfield/tools/isa-disasm/target/release/isa-disasm [--words] ps.bin > ps.s` (build once:
  `cd greenfield/tools/isa-disasm && tools/lock.sh build <label> cargo build --release -j 6`). The translation:
  `translate-dir <in dir> <out dir>` then `~/.local/share/victory/vkback/dxil-probe <out>/PS/<hash>.dxil x.spv
  --push-base 32 --user-dwords <n>` and `spirv-dis --raw-id x.spv` (<scratch>/jar/xl/xl.sh does both for every
  container in xl/in, old vs new translate-dir side by side). A shader-store database pair (`db/tr-<key>.sqlite`,
  table spirv) also gives every shader a translator change touches (jar: 521 pixel shaders).
- **Where:** greenfield/tools/isa-disasm (victory-shader's gfx10 decoder + SP3 text), greenfield/jar.
- **Cost:** seconds. **Limits:** the ISA is pre-export-patch (`ExportPatch` lines say what the driver patches in).

### F9 mark while playing (hotkey.rs, f9cap)
- **Answers:** "when exactly did I see that glitch, and what did the frame look like?" One key, in every play run,
  no aiming: a log line with the wall clock and the title present number, the frame as shown, and a RenderDoc
  capture when the layer is loaded. For long sessions (objects slowly turning black, the roadmap):
  mark, then reload the save and mark the same spot for a side-by-side.
- **Run:** press **F9 in the game window** (focus needed; the old KDE global F9 shortcut `victory-capture.desktop` grabs the
  key before the game sees it and must be gone: see the restore/remove commands in <scratch>/f9cap/kde-backup/README) in any run with a build that has greenfield/f9cap. `<scratch>/play/play.sh` sets
  `VKB_LIVE_SHOT=<run>/shot`. Scripted: `echo F9 >> <run>/keys.txt` (VICTORY_KEYS_FILE; key names F1-F12).
  Output: `vkback mark N: F9 at HH:MM:SS.mmm (renderer up S s), title present P, X ms into the frame; ...` in vk.log
  and log.txt, then `vkback mark N: screenshot of shown frame ... -> <run>/shot-markN.png` and `... written (renderer
  U us; T ms, vkback-shotio thread)`. List marks: `grep -a '^vkback mark' <run>/vk.log`. With `ENABLE_VULKAN_RENDERDOC_CAPTURE=1`
  (`<scratch>/play/capture-play.sh`) the mark also starts a capture of that frame (`shot-markN-rdc*_capture.rdc`).
  Script hooks: probe-play.sh / valdump-play.sh / probe-boat.sh / capture-play.sh watch vk.log for new mark lines
  (`marks()` in those scripts) instead of the old `~/.local/share/victory/capture.req`.
- **Where:** victory-hle gameinput `hotkeys_down` (its 8 ms poll thread sends F1-F12 down-edges) ->
  `victory_gpu::hotkey` -> `OP_LIVE_HOTKEY` (codes.rs) -> vkback `hotkey.rs` (`BINDINGS`: the one key -> action
  table; add new hotkey actions there) -> live.rs `mark` at the next present -> present.rs `take_shot` -> the one screenshot path,
  present/shot.rs (see "Screenshots" below).
- **Cost:** none until pressed: one atomic swap per present; one 2520x1412 host-cached buffer (14 MB) made with the
  swapchain while `VKB_LIVE_SHOT` is set. Per mark (f9cap run f1, 3 marks, one pair 0.4 s apart): F9 line ~35-50 ms
  after the key, `present()` 1.58 / 1.70 / 2.57 ms on the marked presents against a 1.46 ms median, present
  intervals within the run's noise (median 56.7 ms, p95 118 ms); the PNG (~3.5 MB) written in 33-39 ms on vkback-mark.
- **Limits:** a mark that finds both readback buffers lent gets its line, no screenshot (said in the line); several presses before one present make one mark; the shot is the next frame the
  window shows (a frame skipped by the presenter moves it one present later; the shot line names both numbers); no
  frame capture without the RenderDoc layer (a RenderDoc capture freezes the game ~5 min and writes ~9 GB, so it is
  not on by default); keys reach the game only with focus.

### Target-less draws over 3 frames (VKB_TLCAP, tlcap.rs, flickercap)
- **Answers:** what draws with no colour or depth target do over consecutive frames, which RenderDoc cannot capture
  here: per draw its list, pipeline, rasterizer state, viewport/scissor/area and the UAV/SRV images and UAV buffers its
  slots show; the first later read of each written image with the title barriers and list starts in between; slots read
  while null for a cause that passes (show_new_later, slot retries with their cause, refused_slots; for every op, so
  also "newly made images show empty"); copies of the written images before and after each run of such draws.
- **Run:** `VKB_TLCAP=1` (`log` = no copies; the copies add a barrier and end the render pass, which could hide a race)
  plus `VKB_LIVE_SHOT`, then F9 marks (each records the next 3 frames; a mark while one records is refused).
  User: `env PLAY_BUILD=<bin> VKB_TLCAP=1 <scratch>/play/play.sh boat`. Scripted: `<scratch>/flickercap/smoke.sh <name>`
  (boat start without skip, `MARKS="10 12 14 16"` world seconds, `EXTRA="VICTORY_VKBACK_DEDUPE=check"` for complete
  per-op slot sets, `TL=log`). Output `<run>/tlcap-markN.txt` + `tlcap-markN-f<F>-<seq>-<before|after>-<id>.bin`.
- **Read:** `python3 greenfield/tools/tlcap.py <run> [--mark N] [--spirv]`: texels each run changed, texels differing
  between frames with a coarse grid; `--spirv` = image writes / image atomics / atomics by kind / interlock / kills per
  shader from the shader store; A-B-A texels (f0 == f2 != f1, flicker rather than motion) with their places.
- **Where:** vkback `tlcap.rs`; hooks in sync.rs `pre_op_precise`, lib.rs `barrier`/`barrier_groups`/`sync`/`end_list`,
  slotwrite.rs, arena.rs `hold_new`, notes.rs `note`, live.rs `mark`, live/present.rs.
- **Cost:** off: one env check per hook. On: one 384 MiB host-cached buffer at the first mark (18-102 ms there), the copies
  ride in the lists' command buffers; files on the `vkback-tlcap` thread (bounded queue, drop + count). A boat mark
  ~10 MB of copies.
- **Look-back (for a glitch F9 can only follow):** any `VKB_TLCAP` value keeps the last 60 shown frames at 960x540
  (present/lookback.rs, 118 MiB host-cached, blit + copy in each present's own submission); `VKB_TLCAP=1` also the last
  60 presents' target-less images (tlcap.rs stage ring, 11 MiB, images over 192 KiB a frame left out and counted).
  F9 dumps both, the frames BEFORE the press: `<run>/tlring-markN.{bin,txt}`, `tlstage-markN.{bin,txt}` (dump threads,
  300 ms after the press). Read: `tlcap.py <run> --ring [--png] [--thr 6]`: frames whose 32x32 screen blocks differ
  from both neighbours while those agree, with the stage images' one-frame texels per present; `--png` writes
  prev/cur/next strips. In camera motion it also flags cuts and pans, so look at the strips. The stage copies add a
  barrier at each target-less run's end every frame; `VKB_TLCAP=log` gives the frame ring with no change to rendering.
- **Also:** each draw line names its arguments (direct counts or the indirect buffer). Every op that reads a
  target-less draw's image gets its UAV images copied after it (`consumer` copies, once per frame and image), and
  tlcap.py compares them frame to frame.
- **Limits:** slot reads of an Execute's index slots or an earlier call do not count for the op. A draw with no UAV
  image among its slots then gets the UAV images of the first 16 slots of each descriptor table its programs read
  (from what each slot was last written with). Indirect draw counts are not read back. Copies are mip 0 only. Readers through copy/resolve sources are not tracked. One mark at a time.

### Screenshots: `<VKB_LIVE_SHOT>.req` / `.src` (present/shot.rs, fastshot 2026-11-29)
- **Answers:** what the window showed on N consecutive frames (picture gate bursts, run2.sh SHOTS/LOAD_SHOT/
  MANUAL_SHOTS), and on request the title's raw present source before the window scale.
- **Run:** `echo N > <run>/shot.req` (empty: 1) -> `<run>/shot-K.ppm` for the next N frames shown (K counts over the
  run); the file is removed once the last one is written, so wait for it to go, then read the files. `touch
  <run>/shot.src` -> `<run>/shot-K.src.bin` + `.src.txt` of the next title frame (reader: <scratch>/pscale/offline.py).
  Lines: `grep -a '^vkback shot' <run>/vk.log` (`renderer U us; convert C ms vkback-shot, write W ms vkback-shotio`).
- **How:** the same path as F9 marks. A ring of 2 host-cached readback buffers made with the swapchain; the copy of the
  shown swapchain image rides in the frame's own present submission, then a TRANSFER->HOST barrier; the next present that
  finds the blit's fence done hands it to `vkback-shot` (RGB in memory, buffer freed), `vkback-shotio` writes PPM/PNG.
  `vkback-shotreq` polls the request files every 50 ms; the renderer reads atomics only.
- **Cost (prison gate run fastshot/g1-prison):** renderer 12-37 us per shot; convert 5-10 ms, write 2-4 ms off-thread;
  burst = 8 consecutive shown frames (1556-1563), their intervals 18-91 ms against the run's median 59 / p95 104 ms.
  Before (loudfail/n2-boat): presents 1.2-1.4 s apart per shot, 2.5 s for the one with the source dump. Two 14.7 MB
  (2560x1440) host-cached buffers while `VKB_LIVE_SHOT` is set. A `.src` dump allocates its buffer on the renderer
  (timed in its line).
- **Limits:** a burst frame that finds no free buffer is not shot (ERROR line, counted; the burst is then not in a row
  there); a presenter-skipped frame (previous blit not done) is not a "shown frame" either, as for the maintainer. The file
  thread drops (and counts) beyond 10 images behind. Shots are of the window (letterboxed), not the title target.

### RenderDoc frame capture (F9 while playing)
- **Answers:** full frame state, for a later replay.
- **Run:** `<scratch>/play/capture-play.sh` (F9 in the game window = mark + capture, see "F9 mark" above; `env RT=0` turns structure builds off,
  default on like play.sh). Captures land in `<scratch>/play/runs/cap-<date>/`.
- **Cost:** ~5 min write per capture, game frozen; ~9 GB per world capture plus ~20 GB temporary files.
- **Limits:** a full replay of a world capture does NOT fit in 31 GB RAM (13.6 GB in 15 s, guard stopped it;
  capture-tools r10/r11), even with the patched librenderdoc (`<scratch>/capture-tools/replay.sh`, RDOC_MEM_DIRECT).
  Reading only the structured data (`capture-tools/py/sd.py`) also loads most of the file.

### Picture gates
- **Answers:** whether a build still matches main's reference shots (prison cell, boat deck).
- **Run:** `<scratch>/picture-gate/gate.py check <run>` with `GATE_REFS=<scratch>/cleanup/refs-before`;
  per-agent wrappers `<scratch>/vram3/gates.sh <bindir>`, `<scratch>/shorejar/gates.sh`. *(to complete)*
- **Limits:** a PASS means "same as main", not "same as the console" (docs/TASKS.md).

### Clamp report (rule 32)
- **Answers:** every indirect argument record vkback's clamp changed (raw words, pipeline, frame); first 16 per
  kind/reason in vk.log, all counted as issues. Since loud-fail each entry is a rule-32 error (`umem::loud::fail`), so
  `VKB_STRICT=1` aborts on the first one.
- **Where:** vkback `clampreport.rs` + `shaders/clamp.comp` (c20b90789).

### Loud-error report at run end (loud-summary.py)
`greenfield/tools/loud/loud-summary.py <run dir>` writes `<run>/loud.txt`: each loud kind with its hits, first-seen
time and owner (a docs/TASKS.md heading that quotes the kind's text; open issues too with `GH_TOKEN` and
`--issues`). A kind printed as UNKNOWN has no owner: open an issue with its text (AGENTS.md "Read the loud errors
after every game run"). `tools/play.sh` runs it when the game exits (`LOUD_ISSUES=1` adds the issue lookup);
`--strict` exits 3 when a kind has no owner. Matching rules are in the script's docstring.

### Thread stacks at set times (VICTORY_STACKS)
`VICTORY_STACKS=<s>,<s>,...` (victory-loader `stacks.rs`; `VICTORY_STACKS_REGS=1` adds registers) prints every
thread's stack as module+rva at those seconds: the way to find what the title waits on. **Limit:** it suspends each
thread with `SuspendThread`, which Wine delivers as SIGUSR1; a run with it once ended in a nested exception inside
Wine's `usr1_handler` that the same run without it did not show (issue #62). So in a crash hunt, a fault right after
a sample is suspect: repeat without `VICTORY_STACKS` before reading it as the title's.

### Rule-32 errors and strict mode (VKB_STRICT)
- **Answers:** which title data or calls broke what our code expects in a run (unknown resources, uncommitted memory,
  address 0 handed to the GPU, unsupported views/copies, short title structs, unmapped formats/topologies, clamp.comp
  reports, our own invariants), with raw words, call site, thread, pipeline and present. With `VKB_STRICT=1` the first
  such error ends the run with the line and a stack: the top of the bug list for that scene.
- **Run:** any run; `grep -a 'ERROR rule32\|ERROR invariant' <run>/vk.log` (first 16 per kind in full), counts per
  window in vk.log `rule-32 errors this window:`. Strict: add `VKB_STRICT=1` to the run env (`EXTRA_ENV`, or as extra
  env of `<scratch>/loudfail/gates.sh <bin> <tag> VKB_STRICT=1`); the abort is `VKB_STRICT abort:` + `stack:` in
  log.txt (the run then ends without EXIT; run2-rt.sh writes `EXIT 99`, the gate says no evidence). PE side (victory-hle)
  lines go through tracing into log.txt. Summarise a run: `python3 <scratch>/loudfail/errs.py <run>`.
- **Where:** `greenfield/umem/src/loud.rs` (`fail`, `invariant`, `summary`, `strict`), vkback `VulkanBackend::fail`
  (notes.rs; adds pipeline + present and notes the kind in the issue lines), `frame::rd::FAIL` (frame decoders, set by
  live.rs), `crates/victory-hle/src/loud.rs` (PE twin; `invariant` panics in diagnostics builds). greenfield/loud-fail.
- **Adding a site:** `self.fail("<fixed kind text>", || format!("<raw words, hash, queue>"))` in vkback,
  `umem::loud::fail` elsewhere on the unix side, `victory_hle::loud::fail` on the PE side. Keep today's behaviour unless
  the console's behaviour for that input is quoted at the site. The audit: `<scratch>/loudfail/inventory.md`.
- **Cost:** nothing measurable without errors; each logged hit formats one line (16 per kind). Strict: one run per
  finding (the first error ends it), so read the non-strict run's error list for all kinds at once.
- **Limits:** a strict abort kills the process (SIGKILL after 300 ms for the log thread), so later evidence of that run
  is gone; PE-side strict uses `abort()`. Kinds whose behaviour is right but unproven fire too (that is the point).

## Memory and streaming

### Texture life stats line + A/B helpers
- **Answers:** stale/partial/uninitialized texture-seconds, spills, refusals, copies freed for gone sources.
- **Run:** `<scratch>/vram3/ab.sh a1 b1` (BINDIR=...), `python3 <scratch>/vram3/life.py runs/a1 runs/b1`.
  Line "texture life:" in vk.log. *(to complete)*

### Merge-build runner without switch overrides (merge-1129)
- **Answers:** gates and stream-in runs of a build at its code defaults: no `UMEM_PLACE` / `VICTORY_UMEM_POOL_KIND`
  forced by the launcher (struct-writer/inner-rt.sh still sets them; they are no-ops since merge-1129) and no bind log.
- **Run:** `<scratch>/merge1129/chain.sh` (prison + boat gates against cleanup/refs-before, then a boat stream-in run
  as vram3's b runs); single runs `BIN=<bin> START=boat SKIP_HOLD=0 SKIP_REPEAT=0 MEASURE=1 WORLD_SECS=142
  <scratch>/merge1129/run.sh <name>`. Check the umem line in log.txt (`umem: on (...)`, `umem: vram N blocks`).
- **Cost:** one game run each under the GPU lock (~4-6 min).

### Memory timeline: what a hole is (UMEM_TIMELINE, memoutside)
- **Answers:** for every hole a reader meets (texture fill, buffer view, vertex/index buffer: `locate` None),
  whether the page was never mapped yet (and mapped how much later), unmapped how long ago (and mapped again when),
  raced a replacement, was left by a failed PE remap, or is the null page / above 2^40. Separately, always on: title
  memory outside umem (base-given XMemVirtualAlloc, CPU-attribute commits, XMemAllocDefault host heap and its first
  blocks, physical pages outside the pool, failed remaps).
- **Run:** `UMEM_TIMELINE=1` as extra env of any run (`<scratch>/memtimeline/run.sh <name> UMEM_TIMELINE=1`), then
  `python3 <scratch>/memtimeline/tl.py <run> [--samples N]`. Lines: "umem timeline:" samples (8 per kind and
  class) and "memory timeline (UMEM_TIMELINE ...)" in vk.log; "title memory outside umem (cumulative)" in log.txt.
- **Where:** umem `timeline.rs` (hooks in `insert_mapping`/`carve`, `OP_UNVIEW` a2 bit 0 for failed remaps),
  vkback callers in fill.rs, exact.rs, bufview.rs, descjob.rs, lib.rs (vertex/index); victory-hle `memoutside.rs`.
- **Cost:** off: one load per call. On: a hash entry per 64 KiB page ever mapped (~30 MB for 50 GiB), one lock per
  map/unmap and per hole; no file access on hot threads (lines via umem's warn sink / summary thread). No extra run.
- **Limits:** page history is per 64 KiB page (4 KiB sub-page mask for the current state only); a class says when,
  not who; the delay to "mapped later" is only known for pages mapped within the run (the rest: "pages still
  unmapped").

### Placement census and CPU-touch probe (VICTORY_UMEM_CPU_PROBE)
- **Answers:** which pool pages the title shows through which view spaces (umem summary "pool pages by view space",
  always on), and with `VICTORY_UMEM_CPU_PROBE=1` which of the cached-CPU-view pages the title's CPU really reads or
  writes (100 ms windows over random pages).
- **Where:** victory-hle `viewspace.rs`, `cpuprobe.rs` (placement 3bcb14b0a, a7dd87cc8).
- **Limits:** the probe is not a picture or performance run; it crashed on protection races twice (fixed once, one open
  in placement/HANDOFF.md).

### Stream-in frame attribution (stream-spikes, image-create, title-waits)
- **Answers:** where a long stream-in frame's time goes: renderer busy / waiting for the title / GPU, per-mechanism
  labels per 5 s, image passes, title waits by lock.
- **Run:** scene `START=boat SKIP_HOLD=0 SKIP_REPEAT=0` (stream-in = world 95..140 s); `<scratch>/spikes/ft.py <run>
  [from to]` (frame times, `Q=1` display side), `frames.py <run> [from to]` (`WIN=1` per-5-s table),
  `subdelay.py` (Execute end -> submitted), `<scratch>/imgcreate/imgb.py` / `sb.py` / `cmp.py` (image passes, slow
  batches), `<scratch>/twait/lw.py` (event-buffer and sending waits), `<scratch>/cmdpool2/cbp.py` (command buffers).
  Title thread waits: `VICTORY_TIMELINE=<s>,<frames>,Z:\...\tl.json` + `twait/tthread.py`, `tsample.py`.
- **Limits:** the scene's same-binary spread is 12-17 fps: compare per-mechanism numbers, not frames, from single pairs.

### DirectStorage stage log (VICTORY_DSTORAGE_LOG)
- **Answers:** per request the queue wait, read, decode, copy, notice time; scheduler state per second.
- **Run:** `VICTORY_DSTORAGE_LOG=<run>/ds.txt` (dstor/run.sh `DSLOG=1`), `<scratch>/dstor/ds2.py <run> [from to]`.
- **Where:** victory-hle `dstorage/stream_log.rs` (own writer thread, rule 31).

### m2 device-loss checks (desccheck.rs, VKB_DBUF0_SENTINEL, VKB_POOL_TRIM_MS)
- **Answers:** stale descriptor-buffer base, draws without a descriptor bind, slot writes out of range (always on,
  counted); `VKB_DBUF0_SENTINEL=1` keeps the old dbuf0 at the window base with a canary; `VKB_POOL_TRIM_MS=0` trims
  at every retire (stress). Bind log ledger lines `cbs` / `cbfree` / `pool trim` decode a fault page's owner.
- **Where:** vkback `desccheck.rs`, `cbpool.rs`, `residency.rs` (cmdpool-fault, cmdpool-2). Learnings cmdpool-fault.md.

## Translator and fork review

### Whole-store DXIL diff between two translator builds (uprev/xl/ab.sh) — standard pre-run check for translator changes
- **When:** before the first game run of ANY translator change (port or own fix): diff against main's build, read the
  GLSL diff of a sample of changed shaders (wanted ones first) and check that each change is the intended one. It
  caught 889b87182 (a fork fix that broke v_readfirstlane's EXEC handling here) with no run.
- **Answers:** which of the 19,112 store containers a translator change alters, and which of them the game asked
  for; whether every container still translates.
- **Run:** `<scratch>/uprev/xl/ab.sh <worktree> <name> [base out dir]` (builds translate-dir of the worktree under the
  build lock, translates known-wrong/xl/all with 6 threads, `changed-<name>.txt` lists "<STAGE>/<hash> wanted|other").
  Generalises `known-wrong/xl/ab.sh` (worktree as an argument).
- **Semantic diff of one shader:** `<scratch>/uprev/xl/glsldiff.sh <outA> <outB> <STAGE/hash>` (dxil-spirv from
  gf-shaders-data/dxil-spirv/build, spirv-cross --vulkan-semantics, SSA ids normalised to `_N`, then diff).
- **Cost:** build lock, about 2 min per translation plus the build; no GPU, no run.
- **Limits:** a commit that touches every shader (e.g. the neg modifier) masks the others: diff a build without it.

### Indirect-argument read-early check (VKB_CLAMP_VERIFY=1)
- **Answers:** whether an ExecuteIndirect dispatch's arguments changed between its epoch's clamp prologue and the op
  (gpu-hints #5). Each at-risk indirect dispatch gets a verify-mode clamp.comp right before it; a difference is a
  clamp-report entry with why 64 ('arguments changed after the epoch prologue's clamp read them'). The sync line
  counts the checks ('checked in line'). Without the switch only the upper-bound note is counted.
- **Run:** any run with `VKB_CLAMP_VERIFY=1` in the extra env (merge1129/run.sh <name> VKB_CLAMP_VERIFY=1);
  `grep 'arguments changed' vk.log`. **Where:** vkback sync.rs `verify_clamp`, shaders/clamp.comp, clampreport.rs.
- **Cost:** one extra command buffer, barrier and dispatch per at-risk op (~5,000 a present): slower, diagnostic only.

### XMemAllocDefault memory types (always on)
- **Answers:** which XALLOC memory types, page sizes and alignments the title asks of the default allocator, with
  calls and bytes. **Run:** `grep 'XMemAllocDefault: memory type seen' log.txt`. **Where:** victory-hle xmem.rs
  `count_default_alloc`. **Cost:** a mutex per call (rare calls).

### victory-shader's Windows-only tests (upports2/tests-shwin.sh)
- **Answers:** wave64_tests, valu_tests, waterfall_tests, size/probe tests (cfg(all(test, windows))): built with xwin,
  run under Proton's wine; the card parts skip without a D3D12 device. `cargo test -p victory-shader` on Linux
  does NOT run them. **Run:** `<scratch>/upports2/tests-shwin.sh <worktree> [filter]`.

### Deserialize census: 0x1c8/0x218 against normal pipeline creations (VICTORY_DESERIALIZE_CENSUS=<dir>)
- **Answers:** whether every pipeline the title asks for through DeserializeGraphicsPipelineStateX (0x1c8) or
  DeserializeComputePipelineStateX (0x218), both refused, is made the normal way in the same run from containers of
  the same shaders, and in one pipeline together. Shaders are matched by the hash the console compiler writes into
  the first six instruction words (the deserialized code is another compilation; no byte match).
- **Run:** a diagnostics build of greenfield/loosepipe (victory-gpu deserialize.rs), any run with
  `VICTORY_DESERIALIZE_CENSUS=<abs dir>` in the extra env; `grep 'deserialize census \[' log.txt` (line every 1,024
  creations: per slot [descriptions, every stage made, in one pipeline, same code, some stage not made]).
  `<dir>/descriptions.bin` (all at the first report) and `missing.bin` (those not made, rewritten when the count
  changes) feed `<scratch>/upports3/lp/a.py`-style offline comparisons against the shader store
  (source.sqlite container_code).
- **Cost:** one diag run; a mutex and one container parse per new container at creation. **Limits:** "made" means
  a container with that shader was created in this run, not that the title drew with it.

### List slot 0x470 values (OMSetSampleMaskX?, diagnostics builds)
- **Answers:** how often the title calls newer list slot 142 and with which u64 masks. **Run:** any diag run of
  greenfield/loosepipe; `grep 'list slot 0x470' log.txt` (each new value, totals at powers of two from 1,024).
  **Where:** victory-gpu list.rs `slot_470`. **Cost:** a mutex per call (~75 a frame). Goes with queue row smask.

### Fork commit table and presence filter (uprev/build_table.py, presence.py)
- **Answers:** which fork commits are not on greenfield (deduped by patch-id and subject, with forks and duplicates),
  and what share of a commit's added code lines greenfield already has verbatim.
- **Run:** see `<scratch>/uprev/` (all.tsv from `git log greenfield/main..<fork>`, then `python3 build_table.py`);
  `./presence.py <hash>...`.
- **Limits:** presence is a first filter; hand-ports and short diffs need a code check.

### LDS sizes of compute/mesh containers (uprev/lds/ldscheck.py)
- **Answers:** for containers in the shader store, the LDS size COMPUTE_PGM_RSRC2 gives vs the record's
  lds_byte_size (+0x4c); `ldscheck.py <hash prefix>..` for given programs.
- **Cost:** seconds, read-only on source.sqlite. **Limits:** the mesh GS-register column is unverified.

## Title services (HLE)

### Save call log (always on)
- **Answers:** whether the title asks to save, which XGameSave call and container, blob sizes, the HRESULT, how long
  it took, which queue the async block uses, and whether the title takes the result. Calls to save slots we do not
  answer log `ERROR save call api=UNIMPLEMENTED slot=...`.
- **Run:** any run; `grep 'save call' <run>/log.txt`. A submit without its completion delivered = a
  `SubmitUpdateAsync` line with no `SubmitUpdateResult` after it. First composite queues and monitors:
  `grep 'task queue:' log.txt`.
- **Where:** victory-hle `modules/savelog.rs` (own "save log" writer thread, rule 31), called from `xgamesave.rs`
  (greenfield/save).
- **Cost:** nothing measurable (a few lines per save). **Limits:** drops lines if stderr stalls (counted).

### victory-hle unit tests under wine
- **Answers:** whether victory-hle's lib tests pass (they only build for Windows with `--features diagnostics`).
- **Run:** `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER=$PWD/tools/proton-run.sh cargo xwin test -p victory-hle
  --lib --features diagnostics --target x86_64-pc-windows-msvc -j 6` (a test-name filter goes after `--`).
  When the worktree is on a path this wine cannot see (a `/run/host/...` mount), build with `--no-run`, copy
  the exes from `target/x86_64-pc-windows-msvc/debug/deps/` into a `$HOME` directory and run
  `tools/proton-run.sh <dir>/victory_hle-*.exe` (and the `tests/*-*.exe` binaries) from there.
- **Cost:** ~2-5 min build, ~10 s run, no GPU lock. **Limits:** the NTFS link-limit test always fails under
  wine (it needs a real NTFS temp folder); 2026-12-01: 169 passed, that 1 failed, 2 ignored, the three
  integration tests pass.

## Standalone Vulkan tools (greenfield/tools)
- `vk-scopetest`: on-card memory-scope probe (known-wrong). `vk-store` *(to complete: question + command)*.

### One-mutable-binding descriptor heap probe (vk-mutprobe, 2026-12-01)
- **Answers:** whether set 0's seven typed bindings can become one `VK_DESCRIPTOR_TYPE_MUTABLE_EXT` binding
  (docs/TASKS.md "Descriptor heap as one array", issue #57): extension/feature/`VK_EXT_descriptor_heap`
  presence, per-type descriptor sizes, the one-binding layout's size against `layout::make`'s, whether the
  real 3,342,336-slot buffer allocates device local and BAR-mapped, and - by dispatching a test shader - how
  one mutable slot serves every access kind, what `vkGetDescriptorEXT` for `MUTABLE_EXT` returns, where
  concrete-type descriptors must sit in the slot, the null forms, and the ACO assembly that shows the
  driver's own descriptor loads. Answers so far on the reference card: in the tool's output header (learnings
  descriptor-heap-array.md). No game run.
- **Run:** `cargo run -p vkback --bin vk-mutprobe` (needs `spirv-as` on PATH; `--asm <file>` writes the test
  shader's ACO assembly). Under the validation layer for the VVL view: the rule-35 environment variables
  around it. Cross-family reads (an image descriptor's bytes through a buffer op) fault the GPU; the tool
  only dispatches same-family reads and one valid descriptor per slot.
- **Where:** vkback `src/bin/vk-mutprobe.rs` (self-contained device, the test SPIR-V in the file).
- **Cost:** seconds; the sizes section allocates the full 102 MiB layout briefly.
- **Limits:** RADV/GFX12 only in what it proves (the payload layout is the driver's); the mutable-typed
  `vkGetDescriptorEXT` route is dumped, not dispatched (a half-written slot's buffer address is garbage and
  faults).

## Vulkan API misuse

### Vulkan validation run (AGENTS.md rule 35)
- **Answers:** which Vulkan calls break the spec (the driver may accept them today), and whether a change adds a new
  error. Every change to vkback, umem's Vulkan side or the translator makes one before it is merged.
- **Run:** `<scratch>/vvl/build.sh <worktree> <bin dir>` (PE, unix library, translate tools, through the build
  lock), then `BIN=<bin dir> <scratch>/vvl/run.sh <name>`: house scene, 60 world s, through the GPU lock. The log
  is `<scratch>/merge1129/runs/<name>/vvl.txt`. Distinct errors:
  `grep -aoE "Validation Error: \[ [^]]+ \]" vvl.txt | awk '{print $4}' | sort -u`, compared against TASKS.md
  "Vulkan validation errors". Without these scripts, set in the game's environment:
  `VK_INSTANCE_LAYERS=VK_LAYER_KHRONOS_validation VK_KHRONOS_VALIDATION_LOG_FILENAME=<file>
  VK_KHRONOS_VALIDATION_REPORT_FLAGS=error VK_KHRONOS_VALIDATION_DUPLICATE_MESSAGE_LIMIT=3`.
- **Where:** the Khronos layer (`vulkan-validation-layers`, 1.4.363 here); the scripts in `<scratch>/vvl/`.
- **Cost:** one game run; the layer is active from the first Vulkan call, so the intro is slow (mostly shader
  checks), ~7-8 fps in the world; ~15 min in all.
- **Limits:** each error is logged at most 3 times, so counts mean nothing, only the distinct list; thread-safety
  errors depend on timing and may appear in one run and not the next. GPU-assisted checks (descriptor indices
  inside shaders) are off: `<scratch>/cmdpool2/vvl.sh` has them, for debugging only.

## Performance

### Measure a scene

- Run `tools/measure.sh <save> [bin dir] [world seconds]` to record one named save with both
  locks held. The default report window is the first 140 seconds after the world marker.
  `RUN_SECS` bounds the whole launch, including loading, and defaults to 360 seconds.
- The run folder contains `lat.txt` and `report.txt`. A missing world marker or a trace
  that ends before the requested window is an error. For an A/B comparison, use the same
  save and window for all runs and check the report for any fresh shader translation.

### Save points
- `tools/save.sh backup|restore|add|list`: named copies of the title's save folder in the prefix
  (`VKTORY_PREFIX`), kept under `VKTORY_DATA/saves-backup/`. `add <name> <zip-or-dir>` stores a save without
  touching the current one. A failed import keeps any previous copy with that name.
  `play.sh` with `VKTORY_SAVE=<name>` restores that copy for one run and puts the
  saves from before back when the run ends (a killed run leaves them as `before-run-<run>-<pid>`), so a scene starts
  from the same point every time.
- With `VKTORY_LOCK=1`, the GPU lock covers the backup and both restores, so a second
  run cannot replace the shared prefix's saves while the first run is using them.
- Each launch creates its own timestamped run directory with a unique suffix, including when two
  launches start in the same second. The directory name also identifies its pre-run save backup.

### Frame flight recorder: every frame of a run, the slow ones explained (frec + frames.py, boat30, boat30-2)
- **Answers:** which frames of a run are over 33.3 ms (over ALL frames of the world window, not a steady state),
  and for each slow frame what took its time: renderer busy and CPU, renderer profile labels by group (pipeline,
  texture/stream, slots/descriptors, submit/present, other) from each label's OWN time (without the labels inside it,
  so the groups add up), waiting for the title (with the PE side's note of that title present: title thread wall time
  between Presents, heap-sync time, DirectStorage requests/KiB, and the presenting thread's on-CPU time from
  schedstat by its Linux id), GPU busy and the GPU time of each of the frame's Executes against the neighbouring
  frames, pipelines made / translation jobs on other threads, per-thread on-CPU and run-queue wait (schedstat), and
  the top perf leaf functions per thread group in that frame with perf's user time against schedstat's on-CPU (the
  difference is kernel time: perf samples user space only). Ranks the N slowest with a cause class (gpu,
  render:<group>, title:<heap-sync|io|title-cpu|title-blocked>). Frames with fresh shader work (PE cache misses `pexl`,
  vkback translations `xl`, pipelines made `pipe`) are exempt from the goal (maintainer rule 2026-11-29) and counted apart;
  goal runs need both caches warm (pexl = xl = 0 after the first frames), else warm first and drop that run. Also:
  renderer labels ranked by own time over all frames over the line (`-l N`), per-frame means, class split of the
  frames >= 100 / >= 50 ms.
- **Run:** any run with `VKB_LAT` (run2.sh sets it) records the `frec` lines. The outside samplers:
  `<scratch>/boat30-2/run.sh <name> [env..]` (merge1129/run.sh plus `greenfield/tools/frec/schedsamp.py` at
  `SCHED_MS=20` and `perfrun.sh` at `PERF_HZ=500`, whole run, CLOCK_MONOTONIC; copies the build's victory.pdb into the
  run). Standard scene: `START=boat SKIP_HOLD=0 SKIP_REPEAT=0 MEASURE=1`. Read: `python3 -I
  greenfield/tools/frec/frames.py <run> [from_s to_s] [-m 33.3] [-n 20] [--no-perf]` (the first call writes
  `<run>/perf.leaf.txt` from perf.data, ~30 s for a 150 s run). victory.exe addresses are named from the PDB in the run
  dir (`FREC_PDB_DIR=<bin>` for older runs), the title's code as `[title +offset]`. Older runs without frec/sched/perf
  still get the lat-trace part; runs before boat30-2 have no own times (groups then count nested labels twice).
- **Drill in (armed gpuprof):** `VKB_FREC_ARM=<from_s>,<to_s>[,<min_ms>]` in the run env: gpuprof (see below) on every
  frame whose present step falls between from_s and to_s seconds after the FIRST present (the frec line's clock, not
  world seconds: take it from run 1's frames.py output), reports logged only for frames >= min_ms (`gpuprof: frame of
  present N follows` then gpuprof's lines in vk.log); frec lines of profiled frames carry `prof=1`.
- **Where:** vkback `frec.rs` (record, PE-note ring, arming; hooked in live/present.rs), own time `lat::own_time`
  (called from `pf_span`, lib.rs), counters in pipejob.rs `make`, xlate.rs `run`, vkback-unix `live_events`/
  `live_frame` (`OP_LIVE_FRAME`, codes.rs); PE side victory-gpu vklive.rs `frame_note` (queue.rs present),
  `FRAME_SYNC_US` (descriptor/sync.rs), `FRAME_IO` (victory-hle dstorage `enqueue_request`);
  `greenfield/tools/frec/{frames.py,schedsamp.py,perfrun.sh}`. Grown from <scratch>/spikes/frames.py (stream-spikes).
- **Cost (measured, boat30-2):** the frec line itself: 6 perf samples of `Rec::at_present` over a whole 150 s run
  (~12 ms in all); own time per label 2.8 ns (3.5M in 9.9 ms; ~0.1 ms a frame at ~35k labels); perf at 500 Hz with
  frame-pointer chains moved a synthetic 8-thread load by <1 % (36.9M against 36.5-36.8M iterations in 8 s,
  interleaved, inside the spread; no lost samples in boat30-r1, 554k samples, 41 MB perf.data); schedsamp.py 3.4 % of
  one core in its own process at 150 threads (8 MB sched.txt a run). No GPU lock beyond the run's. Not measured as an
  in-game A/B: boat30-r1's 24.0 fps against bt-f's 25.7 is inside the run spread seen elsewhere (prison30: one build
  42.7-51.5 ms).
- **Limits:** a frame is renderer present to present (title pacing); the display side (qpresent) is printed as a
  distribution only. The frec record of present n covers present n-1's step to n's (shifted by one present step from
  the lat-trace frame). Renderer busy counts whole batches (a batch that holds the Present counts toward the next
  frame). Classes are a heuristic (largest share wins); read the evidence lines. Labels added with a duration from
  elsewhere (aside:, gpu:, sums) have no own time. BVH builds/refits are title compute (no Vulkan AS): they show only
  in gpuprof. perf is user space only (perf_event_paranoid 2): kernel time (memory allocation, ioctls) shows only as
  the gap to schedstat. A gpuprof'd frame runs serialised (upper bounds) and shifts the cutscene timeline.

### GPU time per op, attributed by the title's shader names (gpuprof + attr.py)
- **Answers:** where one frame's GPU time goes, by what it renders: per class (character geometry / shadow / prepass,
  skinning, hair and cloth sim, BVH refit and build, RT/GI, rest), per title shader family (entry name without
  hash) and per pass; how many ops a class makes. Found the BVH refit pass and the strand hair cost (prison-perf.md).
- **Run:** in a run with `VKB_LIVE_SHOT=<run>/shot`, `touch <run>/shot.gpuprof` (one profiled frame per request;
  `<scratch>/prison-perf/run.sh <name> [bindir]` does it at `PROF_AT` world seconds, plus perf and threads.sh;
  `START=boat SKIP_REPEAT=6 WORLD_SECS=135 PROF_AT="115 125"` for the boat deck). Offline:
  `python3 greenfield/tools/gpuprof/names.py names.tsv` (once, reads the shader store), then
  `python3 greenfield/tools/gpuprof/attr.py <run> [k] --names names.tsv [--top N] [--class REGEX]`.
  For all profiled frames at once, or an A/B of two runs, use
  `python3 greenfield/tools/gpuprof/compare.py <runA> [runB] --names names.tsv [--top N]`: it reports
  mean ms/frame and, with two runs, B-A deltas by class, shader family, pass and title list (numbered
  in frame order like passes; the `gpuprof list` lines name each one's title id). It also adds the
  `sync` class (barriers + descriptor copies), which sits outside `attr.py`'s op spans. The shader
  classification lives in `classes.py`, shared by both tools.
- **Where:** vkback `gpuprof.rs` (`gpuprof op/pipe/passdesc` lines in vk.log, greenfield/prison-perf 5998548cc),
  `greenfield/tools/gpuprof/`.
- **Cost:** no extra run; the profiled frame waits for the GPU (one hitch); ~15k log lines per profiled frame.
- **Limits:** the marks serialise the frame: sums are upper bounds (prison 48.7 ms marked vs 45.5 ms unmarked busy),
  good for ranking; the clamp prologue is still outside the op spans (its command buffer is long-lived, so start/end marks produced bogus multi-second spans); texture-refresh copies are marked; classes are name regexes
  (attr.py `label`).

### Translation cost ranking (vk-xlcost + rank.py)
- **Answers:** which compute shaders our translation makes far costlier than the console's own code, weighted by
  measured GPU time: per shader the console's instruction count (isa-disasm), RADV's count for our translation
  (VK_KHR_pipeline_executable_properties: instructions, SGPRs/VGPRs, spills), waterfall loops (non-uniform descriptor
  accesses, `s_and_not1_wrexec`), `s_wait_loadcnt 0` waits, and the gpuprof GPU ms. Found the structure builder's
  per-access directory waterfalls; offline A/B of a translator change (learnings xlcost.md: the anchor's static gain did
  not show in GPU time, so a static win still needs a gpuprof A/B). No game run.
- **Run:** `greenfield/tools/xlcost/run.sh <worktree> <scratch>/xlcost/<name>` (builds translate-dir and
  vk-xlcost, translates all 19,112 store containers, compiles every compute shader: `<name>/host.tsv`; `ISA=1` keeps
  each shader's assembly in `<name>/isa/`; translator switches pass through the environment, for an A/B arm), then `python3 greenfield/tools/xlcost/rank.py <scratch>/xlcost/<name> [--runs <run>,<run>]
  [--isa-disasm <bin>] > rank.md` (default runs: prison-perf p1, b1; console counts cached in
  `<scratch>/xlcost/console.tsv`). Single shaders: `vk-xlcost <tr dir> out.tsv --only <hash file> --isa <dir>`.
- **Where:** vkback `src/bin/vk-xlcost.rs` (pipeline exactly as a run: `layout.rs` incl. the static-sampler set 2,
  `pipejob::make_with`),
  `greenfield/tools/xlcost/{run.sh,rank.py}`, gpuprof `frames.py` (greenfield/xlcost).
- **Cost:** translation ~3 min and RADV compiles ~4 min (both under the build lock, 6 jobs, ~1-2 GB RAM); rank.py ~10 s
  (console disassembly of every container). No GPU lock (driver compiles only, no dispatch).
- **Limits:** compute shaders only (vertex, mesh and pixel need graphics pipelines: not done); static counts (a
  waterfall in a branch most waves skip counts like one on the hot path); console and
  host ISAs differ (gfx10 vs RDNA4), ratios of 1.0-1.5 are the usual translation overhead; the score assumes time
  follows instruction count.

### Unmarked GPU busy, renderer units, idle split (cpu-perf-1 tools)
- **Answers:** GPU busy and idle ms a present from the lat trace (`gpuidle.py <run>`), the renderer's units and fps
  (`units.py <run>`), the renderer's idle split into "waiting for the title's batch" / list stage (`idle.py <run>`).
- **Where:** `<scratch>/cpu-perf-1/tools/`; details in learnings cpu-perf-1.md "Method and tools".
- **Limits:** last 240 presents (a profiled frame inside the window counts too).

### Per-thread CPU and process-wide perf (<scratch>/cpu, cpu-perf-1)
- **Answers:** per-thread CPU % over a window (`<scratch>/cpu/threads.sh <run> <after-world-s> <secs>`, threads.txt),
  sysfs GPU busy every 0.5 s (`gpubusy.sh`), present counts (`presents.sh`, `fps.sh`), memory (`memsample.sh`);
  perf of every title thread (`cpu-perf-1/tools/perfall.sh <run> <after-world-s> <secs>`, fp stacks), read with
  `perf script -F comm,tid,ip,sym,dso` + `cpu-perf-1/tools/threads.py` / `incl.py` / `callers.py`.
- **Limits:** the title's own code has no symbols (perf map `[unknown]`); vkback stacks need a frame-pointer .so
  (`RUSTFLAGS="-C force-frame-pointers=yes"`, own target dir).
- *(still to complete: twait title-wait split, RGP notes in learnings/gpu-time.md)*

### Flat-range probes (flatva)
- **Answers:** (a) the RADV static cost of title memory by address in the flat shape (one uniform view, byte =
  address) against the per-lane lookup; (b) sparse buffer sizes, back-to-back replay addresses, a BDA read across a
  window seam, unbound-page reads; (c) vkQueueBindSparse cost per range / call / byte, in empty and 40k-range
  buffers; (d) PRT reservation cost by buffer size; (e) from bind logs: the merge ceiling and the title VA footprint.
- **Run:** (a) on greenfield/flatva-probe: `VKB_MEMANCHOR=flat translate-dir <containers> <out>` then
  `vk-xlcost <out> host.tsv`, then `python3 <scratch>/flatva/tools/xlcmp.py <base host.tsv> <hot host.tsv>
  <flat host.tsv> <xlcost rank.md>`. (b-d) `GPU_RUN_MSG=... tools/lock.sh gpu <label> timeout 60
  greenfield/target/release/deps/flatva_probe-* --ignored --nocapture --test-threads 1 [flat_sizes|flat_bind|flat_prt]`.
  (e) `python3 -I <scratch>/flatva/tools/{mergeceil,vaspan}.py <binds.txt>`.
- **Where:** victory-shader `memory_flat_probe` (lower.rs), translate-dir `VKB_MEMANCHOR=flat`;
  greenfield/umem/tests/flatva_probe.rs; <scratch>/flatva/tools/.
- **Cost:** (a) 116 containers, ~1 min translate + ~1 min compile under the build lock; (b-d) seconds, GPU lock,
  < 300 MB; (e) a minute per large bind log.
- **Limits:** (a) wrong results, never in a run (translate-dir refuses it with --fingerprint); static counts only.
  (b-d) NEVER above 1 TiB per sparse buffer (16-128 TiB took tens of seconds or failed and coincided with display
  corruption). (e) bind logs have no memory offsets, so the ceiling is title-address-only.

### Frames on the display and the VRR state (present-pacing)
- **Answers:** when each presented frame reached the display (latency from vkQueuePresent, interval spread), whether
  vkQueuePresent itself waits, and whether KWin drives the 165 Hz screen with VRR during a run.
- **Run:** any run with `VKB_LAT` (run2.sh sets it): vkback writes `onscreen <present id> <us since vkQueuePresent>`
  (thread `vkback-shown`, present.rs `shown`) and `qpcall <id> <us>`; `frames.py <run>` prints "on the display
  (onscreen)", "intervals in refreshes" (REFRESH_HZ, default 164.96) and "vkQueuePresent call". VRR:
  `<scratch>/present-pacing/vrrwatch.sh <run-dir> [secs]` (start it before the run; it waits for the game) logs the
  2560x1440 CRTC's VRR_ENABLED via `modetest -M amdgpu -p` (read-only, no root, ~10 ms a call) and the X active
  window (`xprop -root _NET_ACTIVE_WINDOW`, 0x0 = a Wayland window has focus) into `<run>/vrr.txt`.
- **Where:** vkback present.rs (`shown`, `Queued::run`), umem lib.rs enables VK_KHR_present_id/present_wait
  (`has_present_wait`), greenfield/tools/frec/frames.py.
- **Cost:** one waiting thread and a trace line per present; none without VKB_LAT.
- **Limits:** on Xwayland the present-complete times carry ms of jitter (not refresh-locked even at fixed 165 Hz), so
  they cannot show VRR cadence; vrrwatch.sh does. Runs from before 2026-11-30 (bin1) named the event `shown`, which
  clashes with live.rs's `shown`: <scratch>/present-pacing/fixshown.py renames them.
