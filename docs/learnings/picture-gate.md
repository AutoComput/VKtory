# Picture gate: run scripts judge the picture themselves (2026-11-28)

Files: <scratch>/picture-gate/ (scripts only; no repo branch, no vkback change). Agent-queue row 0f.
Why: on 2026-11-27/28 the black prison (exposure pair), the dark interiors (84ccf3e7 wave sizes) and the flicker were
each found by the maintainer watching a run, and bisect3 needed the maintainer to judge every step by eye.

## Current state

- **Built (scripts):** `gate.py` (the judge), `points.json` (shot points, crops, limits), `gate-shots.sh` (in-run
  driver), the opt-in hook `GATE=1` in <scratch>/verify/run2.sh, `bisect-step.sh` with `JUDGE=auto`, a labelled
  self-test (`selftest.sh`, 47 cases) and a dry-run harness for the auto bisect (`dry/`).
- **Separation on labelled shots (selftest.sh): 47 of 47 as labelled,** against both proposal sets (set1 = old main,
  regress/f1; main-3feb65cf = an undisturbed gate run of today's main).
  - PASS, prison: old mains int/n10-n19 (interior crops within +0.83 stops, hist <= 0.029, tile SSIM 0.85-0.94);
    bisect3's good commits run again with the gate (2d4f44a9, fa298c1c: crops within 0.11 stops, SSIM 0.88-0.92);
    main 3feb65cf three times (crops within 0.20 stops of old main, SSIM 0.85-0.91).
  - FAIL, dark interior: bisect3's first bad 84ccf3e7 run again twice (interior crops -3.0 to -6.6 stops, hist 0.24,
    SSIM 0.30), verify/flick/e1 (bisect3's bad end), int-merge/r2 and r2b, expfix/f1, bisect/b1, b10 (-5.2 to -6.8
    stops, hist 0.21-0.35, SSIM 0.07-0.34).
  - FAIL, black prison (bisect/b3, b4, b8, b11, b13, expfix/e1, e3, cold/p2, p3): present 0/N.
  - FAIL, other: blown window with dark interior (bisect/b2, b7), garbled textures (int/p1: wall-left -2.6 stops,
    31 % of tiles low), boat flicker (verify/f1, cold/a2 bursts: 3-4 of 8 presents without a scene, flicker 0.6 and
    4.2 stops), a missed point (plane cutscene or title card instead of the deck: SSIM 0.06-0.09).
  - PASS, boat: deck boat/b1, b2 (SSIM 0.54-0.57), close-up expfix/f2 and cold/a2 shot-20 against the dark set1
    close-up.
- **Run-to-run spread at the prison point** (main 3feb65cf, three undisturbed runs, runs/ref-prison-1..3, run 1 as
  the reference): crops within 0.05 stops, hist <= 0.006, tile SSIM 0.89-0.97, EV -5.50 in all. The limits (1.0 stop,
  0.08, 0.45) are far above that; this week's faults are 1.4-6.8 stops away. The crop limit could go to 0.5 stops
  to catch smaller changes (then int/n10-n13, older lighting with the shirt +0.5 to +0.8, would fail).
- **JUDGE=auto proven on bisect3's own binaries** (bisect3-auto/, 4 game runs): the good end 2d4f44a9 made the
  references, `test 84ccf3e7` answered **bad** (two FAIL runs), `test fa298c1c` answered **good**; both as the maintainer
  judged them. The **dry run over bisect3's whole range** (`dry/`: real git bisect, each commit shown the labelled
  picture its maintainer verdict stands for) took the maintainer's path and ended on **first bad 84ccf3e7**; the three stop
  paths (bad end passes, no evidence twice, FAIL then PASS) stop with their reason.
- **bisect3's s*-dirs, confirm-waves64, validate1 and validate2 hold no screenshots** (MANUAL runs judged by eye),
  so they could not be judged directly; the re-runs above stand in for them.
- **End-to-end in the game:** 9 GATE runs (prison 8, boat 1): each took its 8 consecutive presents per point and
  read the exposure pair. Boat (runs/ref-boat-1, main 3feb65cf): deck PASS against int-merge/r1's deck (SSIM 0.63,
  crops within 0.19 stops, EV -12.6); night-closeup FAIL: the same office close-up is washed out on main (frame
  mean 183-196 of 255, +3.65 stops against the dark 9d5f4a85 picture, EV -6.8). See finding 8.
- **runs/g1-main-prison and g2-timeline are void as pictures:** the maintainer, at the PC for validate2, took the windows
  for their own, walked around with the pad and closed g2 (confirmed by the maintainer). Finding 1.
- **Approved references (2026-12-01, the maintainer looked at them):** `refs/prison/cell` and `refs/boat/deck`, from
  main b129dd461 (linear-inplace's main runs, prison world 32 s, boat world 130 s; proposed tag `li-main`). Gate runs
  answer PASS/FAIL against them. Older candidates stay under `refs/proposed/` (main-3feb65cf, main75/76, set1); the
  boat close-up still has no right candidate (the roadmap), `refs/proposed/not-for-approval/`.

## What the gate checks

One shot point = a world second of a start save (points.json, the one definition) where the run takes 8 consecutive
shown frames (`echo 8 > shot.req`; since fastshot 2026-11-29 without stalling the game: ~20-40 us renderer time per shot,
the burst spans ~0.5 s instead of ~9 s, prison gate PASS in fastshot/runs/g1-prison) and reads the exposure pair (`<shot>.dump` of `1x1 R32G32B32A32_SFLOAT`, dump.rs).
`gate.py check <run>` prints one PASS/FAIL line per point with the numbers, and one `gate: FAIL <check>: ...` line
per failed check. The picture area is the centred 16:9 part of the shot (present.rs letterboxes into the window; shots
exist as 2520x1412 and 1880x1172), scaled to 384x216, so runs from windows of other sizes compare.

| check | number | default limit | needs a reference |
|---|---|---|---|
| present | lit fraction (pixels with luma > 16/255) of each of the 8 presents | >= 0.02 | no |
| flicker | range of log2(linear mean luminance) over the 8 presents | <= 0.5 stops | no |
| crops | mean linear luminance of each fixed crop against the reference's | within 1.0 stop | yes |
| hist | 32-bin luma histogram, earth mover's distance | <= 0.08 | yes |
| tiles | SSIM per tile of an 8x6 grid: mean, and share of tiles under 0.2 | mean >= 0.45, share <= 25 % | yes, strict points only |
| ev | exposure pair: two copies with a value (x = 2^y), none all-zero, equal within 0.75, within 1.5 EV of the reference's | | EV limit: yes |

- Stops are computed with a floor of 0.002 linear (about sRGB code 6), so dither in black does not count as a difference.
- The burst's median present (by brightness) is the one compared with the reference; present and flicker use all 8.
- A point may hold several reference images (cutscene points: one per camera cut); the best one counts.
- `strict: false` (boat night close-up): a cutscene whose camera differs from run to run at the same wall-clock second.
  Its tile numbers are printed, not judged. This goes away with the lockstep clock (below).
- A reference's numbers are computed from its image at every check (rule 3: the image is the one source); only the EV,
  which no image holds, is stored in ref.json.
- Exit codes: 0 PASS, 1 FAIL, 2 NO EVIDENCE (no gate.txt, no shots, a point not reached, or no reference). 2 is a
  failed run, never a picture verdict (rule 23).

Shot points (points.json):

| start | point | at (world s) | crops | note |
|---|---|---|---|---|
| prison | cell | 32 | interior-wall-left, interior-right, shirt, window-sky, window-yard | the standing view at the cell window after the skip; interior and window are crops of one burst (the dark-interior fault shows in the interior crops) |
| boat | night-closeup | 60 | whole frame | cutscene, not strict; needs SKIP_REPEAT=6 (run2.sh sets it) |
| boat | deck | 130 | sky, water, boat | gameplay view behind the boat, stable from ~118 s |

The HUD hint box and the subtitle strip (prison) and the subtitle strip and minimap (boat) are masked out of hist and tiles.
A burst shorter than 8 presents (the run ended inside it) is no evidence.

## How to call it

- A run with the gate: `GATE=1 BIN=<bin dir> START=prison|boat VK_STORE=<bin>/vk-store GPU_RUN_MSG="..."
  <scratch>/verify/run2.sh <abs run dir>`. run2.sh raises WORLD_SECS to what the points need
  (prison 46, boat 144), starts gate-shots.sh inside the GPU lock, and after the run prints the gate's lines and exits
  with its code. `<run>/gate.txt` = which shots belong to which point, `<run>/gate/<point>/*.raw` = the 1x1 targets,
  `<run>/gate-result.txt` = the verdict lines, `<run>/gate.log` = the driver's timing. Not with MANUAL=1 (no fixed
  shot points when the maintainer plays).
- Other references: `GATE_REFS=<dir>` (a proposal set, or a bisect's own).
- Old runs: `gate.py judge <start>/<point> <shot.ppm>... [--ev a,b]`.
- After any change to gate.py, points.json or a limit: `picture-gate/selftest.sh` (labelled.txt, CPU only, 5 s).

## References

- `picture-gate/refs/<start>/<point>/*.png + ref.json` are the approved ones. Only the maintainer fills or refreshes
  them, after the maintainer has looked at the pictures; ref.json `state` becomes `approved` then. Until then every verdict
  line ends with `[reference proposed]`, and with an empty refs/ the gate answers NO EVIDENCE (present and flicker
  still FAIL on their own).
- Candidates: `gate.py propose <run> <tag>` copies each burst's median present and the run's EV to
  `refs/proposed/<tag>/`; `gate.py propose-shot <start>/<point> <ppm> <tag> [ev]` takes one old shot.
- To approve a set: `cp -r refs/proposed/<tag>/<start> refs/` and set `"state": "approved"` in each ref.json.

## JUDGE=auto for bisects

`picture-gate/bisect-step.sh <conf> [test <rev> | reset]`, the generic form of bisect3/bisect-step.sh. The conf file
names the ends, the scratch dir, the PE, the store tool, START and the run env (example: bisect3-auto.conf).
`JUDGE=tty` (default) asks the maintainer as before; `JUDGE=auto` needs no terminal:

1. The good end runs first with GATE=1; its own bursts become the bisect's references (`<S>/gate-refs`). So the judge
   answers "does this commit look like the good end with this setup", and needs no approved reference.
2. The bad end must FAIL against them. If it passes, the gate cannot see this fault at the shot points: the script
   stops and says so (then a person judges, or a shot point is added).
3. Each step: PASS = good. FAIL = one more run: FAIL again = bad, PASS = "unstable", stop. No evidence = one more run,
   then stop. A stop keeps the bisect state (exit 3, reason printed, also in `<S>/auto.log`); it is never turned into
   good, bad or skip. A commit that does not build is skipped as before.
4. For a Haiku driver: `JUDGE=auto bash picture-gate/bisect-step.sh <conf>` once; it runs to "DONE. first bad commit"
   (exit 0) or "STOPPED: <reason>" (exit 3). On a stop the driver reports the reason and does not edit the script,
   the thresholds or the references.

## Deterministic shots: design (not built)

Today a shot point is a wall-clock second after autorun.sh saw "in the world" (polled every 2 s), and the cutscene
skips are wall-clock key holds. At a standing view that is good enough (prison window: tile SSIM 0.85-0.94 between
runs of different builds, 0.89-0.97 between runs of one build); at a cutscene it is not (boat close-up: 0.26-0.47,
another camera cut each run).

### A. Lockstep title clock

Facts read in the code (VIctory-gf-waves64, 906f0a60 = greenfield/main + 2):

- The PE side implements no time function. Imports resolve HLE registry first, then pass through to Wine by an
  allow-list (crates/victory-hle/src/lib.rs:58-75, host.rs:17-56: kernel32, kernelbase, ntdll, ucrtbase, api-ms-*,
  msvcp140*, ...). QueryPerformanceCounter, GetTickCount(64), GetSystemTime*AsFileTime, timeGetTime, the interrupt
  time calls, Sleep and every Wait* are Wine's.
- There is already one place where passed-through imports are replaced by name: `HostPolicy::resolve`
  (host.rs:76-97) calls `titlewrite::import`, `port_descriptors::import` and, in the diagnostics build,
  `timeline::import` (crates/victory-gpu/src/timeline/hooks.rs:256: wraps Sleep(Ex), WaitFor*, WaitOnAddress,
  SleepConditionVariable*, locks). A title `GetProcAddress` goes past it (modules/kernel.rs:153-200 `host_override`
  asks only the registry).
- Title RDTSC runs natively, nothing traps it. The console-only RDPRU is answered with the host's QPC
  (crates/victory-loader/src/console_insn.rs:523-529) and, on the crash path, `_rdtsc()` (crash.rs:159-165).
- Frame pacing is ours: device vtable slots 78-80 = `frame::set_interval / schedule / wait`
  (crates/victory-gpu/src/device.rs:465-467, frame.rs:28-187). `wait` sleeps on an `Instant` tick grid and hands
  out the frame-origin token (`FRAME`, frame.rs:167-174). The title sets the interval (30 fps).
- The PE-side present counter is `FRAMES` (queue.rs:946, not behind the diagnostics feature); in the diagnostics
  build `record::at_present(frame)` sends the frame event over the bridge.
- Clocks we make up ourselves, each from its own host clock: GPU and system timestamps in vkback
  (live.rs:1307-1320, `gpu_clock` :1338 CLOCK_MONOTONIC, `system_clock` :1344 CLOCK_MONOTONIC_RAW "the title's
  QPC"), again by the PE watcher at completion (crates/victory-gpu/src/vklive.rs:100-110), the D3D12 path's
  (queue.rs:833-887), and GameInput timestamps (modules/gameinput.rs:379-383).
- The key script is wall clock: `VICTORY_KEYS_FILE` lines `<key> [<seconds>]`, re-read every 100 ms, holds timed by
  `Instant` (gameinput.rs:1301-1360).
- The recorder already knows a world-frame anchor: `VICTORY_RECORD_FRAMES` defaults to `w+20..w+22`
  (crates/victory-gpu/src/record.rs:263-279).

Design:

1. **One clock module** on the PE side (`victory_gpu::vclock`, beside frame.rs, because victory-hle already calls
   into victory-gpu from host.rs). State: title time in 100 ns units (Wine's QPC unit), a mode (off | lockstep), the
   step (333,333 units = 1/30 s). `VICTORY_CLOCK=lockstep` turns it on; off = today's pass-through, the import
   wrappers are not installed at all (as `timeline::import` does it), so the default path costs nothing.
2. **Hook: `vclock::import(name, address)` in `HostPolicy::resolve`** (host.rs:84-90, beside `titlewrite::import`),
   and the same call in `host_override` for GetProcAddress. Wrapped by name: QueryPerformanceCounter (frequency
   stays 10 MHz), GetTickCount, GetTickCount64, timeGetTime, GetSystemTimeAsFileTime,
   GetSystemTimePreciseAsFileTime, QueryUnbiasedInterruptTime, QueryInterruptTime(Precise), NtQuerySystemTime,
   RtlQueryPerformanceCounter, NtQueryPerformanceCounter, and the runtime's own entry points when the title imports
   them (ucrtbase `clock`, `_time64`, `_ftime64`; msvcp140 `_Query_perf_counter`, `_Xtime_get_ticks`: std::chrono
   inside msvcp140 calls Wine's QPC directly, not through a title import). RDPRU answers from the same module.
3. **Tick: in `frame::wait`, where the frame-origin token is made** (frame.rs:167-174): each new title frame
   advances the clock by one step. That is the point the title's frame starts from; `queue::present`
   (`FRAMES`, queue.rs:946) is the alternative if the census (step 0) shows the title samples its frame time after
   the flip. Between two ticks every read returns tick base + a small count of reads (1 unit each, capped below one
   step), so spin loops waiting for time to pass still end, and the main thread's "dt since last frame" is exactly
   one step.
4. **Pacing:** in lockstep `frame::wait` does not sleep to the wall-clock grid when the frame is already late
   (the renderer runs at 15-18 fps: title time then runs at about half speed in real time; that is the point).
5. **Clocks that must follow:** the system timestamp vkback writes (live.rs:1344) must be the virtual QPC, or the
   title sees GPU stamps from another time base: send the offset (virtual minus host) with each frame event and add
   it in `system_clock()`; the PE watcher (vklive.rs:100-110) uses vclock directly. GameInput timestamps
   (gameinput.rs:379-383) come from vclock. Open: whether the GPU clock (100 MHz, `gpu_clock`) must become
   synthetic too; it would if the title steers dynamic resolution or quality from GPU frame times (not checked).
6. **Keys and shots by title frame, anchored on the world frame:** keys-file holds count frames in lockstep
   (`Enter 300f`), and shots are asked for by frame: `VKB_SHOT_AT="w+900:8 w+1200:8"` (the recorder's `w+N` anchor),
   named `shot-f<frame>-<i>.ppm`. That removes autorun's 2 s polling and gate-shots.sh's wall-clock waits; the
   loading screen's length (real I/O and compiles) stays outside the count because the anchor is the first world
   frame. During a compile hold vkback repeats the last frame: shots count title frames (the frame event), not
   swapchain presents.

What it costs:

- **Step 0, before anything is built (one 60 s diagnostics run):** a census of the time sources the title really
  uses: wrap the names above with counters (calls per second per function, per thread), and one run with
  `prctl(PR_SET_TSC, PR_TSC_SIGSEGV)` on the title's threads to count RDTSC executions (they then fault into the
  handler that already emulates console-only instructions). If the title's game time comes from RDTSC, lockstep
  needs that trap for good (about 1-2 us per read; only acceptable if reads are rare) or a patch of the read sites.
  Direct reads of the shared user data page (0x7FFE0000) cannot be seen this way; none is known.
- Build: the module, about 15 wrappers, the tick in frame.rs, the stamp offset over the bridge, keys and shots by
  frame: roughly one agent day with the census and the two validating runs. Runtime: with the switch off nothing;
  on, a time read is an atomic add (cheaper than Wine's QPC).
- **Done-when:** two runs of the same build reach tile SSIM >= 0.9 at the boat close-up (today 0.26-0.47), and the
  prison points stay >= 0.9. Then `strict` goes on for the cutscene point and the tile limits can tighten.

What it does not give (so the gate keeps tolerances, never pixel equality):

- Timed waits stay real: Sleep(ms), Wait* time-outs, the DirectStorage worker pool
  (modules/dstorage.rs:622-631, completion polled with Sleep(1)), XTaskQueue threads (xasync.rs), the 50 ms
  long-poll watcher that lands fences and readbacks (vklive.rs:85-140). Streaming and pop-in therefore still depend
  on real speed. With title time slower than real time they finish earlier in title time, which helps.
- Audio: XAudio2/WASAPI pass through in real time and the XMA decoder runs on its own thread (audio.rs:670-683).
  **Open question 1:** if cutscenes follow the audio position rather than the frame clock, lockstep alone does not
  pin them; the census run answers it (does the cutscene advance at half speed when the clock does?).
- Thread interleaving, title RDRAND (not trapped), bcrypt pass-through.

### A2. The same clock for play: hold title time while the renderer stalls a frame (maintainer, 2026-11-28 01:35)

Symptom: while a frame freezes on shader translation ("wait: shaders translating" in vk.log) or a pipeline wait,
the world's timer keeps running, and the scene jumps ahead when the frame comes. Same root as the shot problem: the
title reads wall time. The console never stalls there (its shaders are compiled before it ships), so holding the
clock is the console's behaviour, not a trick (rule 9: follow the console).

One module, three modes (`VICTORY_CLOCK=off | hold | lockstep`): the import wrappers of A.2 are the same; only what
`vclock::now()` returns differs.

- **lockstep (tests):** frame count times 1/30 s (A).
- **hold (play):** host time minus the time the renderer has spent stalled: `now = host_qpc - stalled_total -
  (stalling ? host_now - stall_begin : 0)`. While a stall lasts the value stands still at the stall's begin; when it
  ends, time goes on from there without a step. Real-time speed otherwise (a slow but working renderer does not hold
  the clock; that would be lockstep).

**Where the hold signal comes from.** vkback knows when it waits, on the renderer thread (unix side):
`wait_translation("wait: shaders translating")` (greenfield/vkback/src/lib.rs:2693), a draw's or dispatch's wait
for its pipeline and the on-screen line (pipewait.rs, "No drops": the frame waits however long it takes), and the
compile hold at a present (live.rs:1084 "present: pipelines (compile hold, collect, warm-up, sweep)"). These are
the waits `<scratch>/whyworse/stalls.py` already totals from vk.log. Each such wait brackets itself with
`stall_begin()` / `stall_end()` on two atomics (`STALL_BEGIN_NS`, `STALLED_TOTAL_NS`, CLOCK_MONOTONIC_RAW like
`system_clock()`, live.rs:1344).

**How it reaches the PE side.** The title is not blocked by the renderer directly: the bridge queues event batches
(greenfield/wine/vkback-unix/src/lib.rs:478-503 `live_events`, up to 1 GiB) and the title blocks later, on a fence
that the stalled frame has not signalled. So the signal cannot ride on a call's return. Two ways:
1. *Shared atomics (preferred):* the unix library lives in the title's process, so one new unix call at start
   returns the address of the two atomics and `vclock::now()` reads them directly: exact to the read, no latency,
   two atomic loads per time call. The bridge already passes raw pointers across (the watcher hands the unix side a
   PE buffer to fill, vklive.rs:91-96), so both sides share the address space.
2. *Over the watcher:* the 50 ms long-poll that lands fences and stamps (crates/victory-gpu/src/vklive.rs:85-140)
   also returns `stalled_total`; up to 50 ms late, so a stall's first 50 ms leak into title time. Fallback only.
The title runs one or two frames ahead of the renderer (queued lists), so the hold begins while the title already
simulates a later frame; that offset is constant and does not matter for the jump.

**Where the time APIs honour it.** In the wrappers of A.2: the monotonic sources (QueryPerformanceCounter,
GetTickCount(64), timeGetTime, the interrupt-time calls, RDPRU, runtime `clock`/chrono entry points) return
`vclock::now()`. The clocks we make up must follow by the same amount or the title sees two time bases: vkback's
`system_clock()` and `gpu_clock()` (live.rs:1338-1348) subtract `STALLED_TOTAL_NS` on the unix side (they are in the
same library as the atomics), the PE watcher's stamps (vklive.rs:100-110) and GameInput timestamps
(gameinput.rs:379-383) use vclock. `frame::wait` keeps its real tick grid: after a hold it sees that ticks passed and
returns at once (frame.rs:136-147 already handles a frame longer than a tick).

**What could break (hold mode):**

- **Audio sync.** XAudio2 and WASAPI pass through in real time and the XMA decoder thread keeps feeding
  (audio.rs:670-683): during a hold the sound goes on while the picture stands, and afterwards sound is ahead of the
  world by the held time (lip sync in cutscenes; music cues). If the title slaves cutscenes to the audio position,
  it will jump after the hold as today (no gain there, no new harm). A later step can stop feeding the voices while
  held (the decoder is ours), giving a gap of silence instead of a lead. Measure first: total held time per session
  on a warm store is small (why-worse.md: the freezes are cold-cache compiles), so warm play may never notice.
- **Wall clock and time of day.** Keep the calendar sources real in hold mode (GetSystemTimeAsFileTime, GetSystemTime,
  GetLocalTime, NtQuerySystemTime, `_time64`): save-file stamps, certificates and anything online expect real dates
  (the title is offline here, net.rs:1-15). The in-game time of day is game state advanced by the frame's dt, so it
  follows the held monotonic clock by itself. In lockstep the calendar sources are virtual too only if the census
  shows game logic reading them.
- **Timeouts and waits.** Sleep and Wait* time-outs stay real: a thread that sleeps 33 ms during a hold sees less
  than 33 ms of title time pass. Code of the form "deadline = now + X; poll until now >= deadline" just takes
  longer; code that measures a sleep and expects at least its length would see a short sleep (none known; the
  census counts who reads time around sleeps). The title's watchdog is already off in our runs
  (VICTORY_NO_WATCHDOG=1 in inner.sh); a held clock makes it calmer, not jumpier.
- **Frame-time statistics.** If the title steers dynamic resolution or streaming budgets from GPU timestamps, the
  held GPU clock hides the stall from it (wanted: the console never had it), but both stamps must be held by the
  same amount, or the title computes negative or huge GPU latencies.
- **Never backwards.** `stalled_total` only grows and the begin stamp is cleared after the total is raised; the
  reader takes the total, then the begin stamp, then the total again and retries if it changed (rule 10: a
  generation check before trusting two samples).
- **Streaming keeps real time** during a hold (DirectStorage workers, modules/dstorage.rs:622-631): assets catch
  up while the world stands. Wanted.
- **Long holds.** A 2-minute cold-cache compile hold freezes animation on the held frame with the "Compiling
  shaders" line, as now; the world then continues where it stood instead of 2 minutes later.

Cost on top of A: the two atomics and brackets in vkback (three wait sites), the unix call for their address, the
subtraction in the two unix-side clocks: about a quarter of a day once A exists, plus one boat run on a cold Mesa
cache to see the scene continue without a jump (compare the world timer before and after a hold in two shots).
Order: the census (step 0), then hold mode first if the maintainer wants the play fix before the test fix: it needs the
same wrappers but no frame-number plumbing for keys and shots.

### B. Replaying captured frames through each vkback build

Facts: the VICREC02 recorder (crates/victory-gpu/src/record.rs:1-62, `VICTORY_RECORD`, default window `w+20..w+22`)
writes the event stream; on greenfield/main it does not save the memory snapshot (record.rs:591-593). rec5 holds
3 presents (205,916 calls): events.bin 3.7 GB, memory.bin 14.7 GB, host.bin 2.5 GB. `vk-replay`
(greenfield/vkback/src/bin/vk-replay.rs) drives the same `VulkanBackend` through `frame::replay::Replayer`
(frame/src/replay.rs), not through live.rs, and can write a resource as PNG (`--dump`). Known limits
(replay-and-capture.md): state the GPU built before the capture window is missing (the G-buffer pass drew nothing),
and the 14 GB capture must not be restored while the game runs.

Reading: a rec5 replay is not a renderer diff for the world today.

- It does not draw the world correctly on any build (missing pre-window state), so there is no good picture to
  compare with.
- It runs the Replayer path. Of this week's three picture bugs, two lived in shared backend code a replay would
  run (pipestate.rs vertex bind cache, pipejob.rs wave size) and one in live-only slot code (arena.rs `hold_new`).
- A checkpoint that would make it complete in live mode is the whole GPU-visible title memory plus vkback's own
  images (render-target history, exposure pair, shadow maps): 12-14 GB + ~12 GB per shot point, the same RAM wall
  as replaying a RenderDoc world capture.

Proposal, in order of cost:

1. **Command diff instead of picture replay (about half a day, after lockstep):** with lockstep the two builds get
   the same title frame N as input. `<shot>.trace` already writes every list call of one frame (live.rs:219); add
   the output side for the same frame (per draw: pipeline key, dynamic state, vertex/index binds with strides,
   descriptor set contents by resource identity, wave size of the compute stage) and diff build A against build B:
   the first differing draw names the regression without a picture. Both bugs of 2026-11-27 (stride 0 after a
   pipeline without dynamic strides; subgroup size 32 instead of 64) would have shown as one differing line. Needs
   resource identity that is stable across runs (creation order index, not the title handle).
2. **Small-scene replay as a smoke test (existing tool, no new code):** rec5-v2 through `vk-replay --dump` per
   build covers "the backend still runs the recorded calls and writes the same loading-screen targets"; CPU-cheap,
   but it must not run while the game holds the GPU memory, and it says nothing about the world.
3. **World checkpoint replay:** only if 1 turns out too weak. Needs the live event tape recorded at
   `live_events` (greenfield/wine/vkback-unix/src/lib.rs:478-503, the batches `Live::batch` consumes, live.rs:344)
   plus a memory and image checkpoint; blocked by RAM as above. Not recommended now.

## Findings on the way (rule 16)

1. **A real pad steers unattended runs.** gameinput.rs reads XInput pads with no focus check
   (crates/victory-hle/src/modules/gameinput.rs:1181-1208); only the keyboard is gated by `focused()` (:1217,
   :1363-1370). With the maintainer at the PC, an agent's run gets the maintainer's stick and buttons, and its window can be
   closed like any other ("window closed: suspending the title" in log.txt, EXIT 137, autorun "run ended by
   itself"). g1/g2 lost their pictures this way. **Proposal (PE change, not built):** a switch for scripted runs that
   ignores host pads and the keyboard (keys file only), set by every autorun-driven script; and the window title of
   agent runs should say so (GPU_RUN_MSG is not on screen).
2. **A shot stalls the game about 1 s** (0.7 s at 1880x1172, 1.07 s at 2520x1412: file times of consecutive shots in
   int-merge/r2 and g1; present.rs:637-668 waits for the frame, converts per pixel and writes 10 MB on the renderer
   thread). 8 consecutive presents are 6-9 s of standstill; the three reference runs show 10.7-12.5 fps over a
   window that holds a burst, against 13-16 fps without (int-merge/r2, r2b, bisect3 s1). Perf numbers of a run with shots are not comparable with
   one without. Cheap fix if it matters: hand the copy to a writer thread. The gate keeps one burst per point for
   this reason (prison: one point, not two).
3. **The same wall-clock second is another moment of a cutscene** from run to run: int-merge/r2 showed the PROLOGUE
   title at +20 s, r2b (same build, next run) the cutscene before it. The prison point sits at +32 s, inside the
   standing view, for that reason; the boat cutscene has no safe second (design A).
4. **MANUAL runs leave no picture.** bisect3, confirm-waves64, validate1 and validate2 rest on the maintainer's notes
   alone. Proposal: MANUAL=1 takes one shot every 15 s (about 1 s of standstill each; or on a key), so a verdict
   can be checked and labelled later.
5. **Run-script loops that sleep past the run's end hold the GPU lock** (same class in every copy, rule 21):
   run2.sh's SHOTS and PAIR_AT subshells `sleep` to their next second without looking at the log; a run that dies
   at +5 s with SHOTS="... 120" keeps the lock two minutes through the final `wait`. gate-shots.sh sleeps in 1 s
   steps and leaves on EXIT; the SHOTS/PAIR_AT loops are unchanged (the maintainer was running the script).
6. **The exposure pair read -5.5 in every prison reading since the exposure fix** (expfix/f1 late, int-merge/r2b for
   30 s in the dark build, and all 8 prison gate runs: lit main, lit 2d4f44a9 and dark 84ccf3e7 alike). It looks
   like the title's limit for this scene, so the EV check catches an unwritten, zero or split pair here, not a wrong
   brightness; the crops do that.
7. **Today's main matches old main at the prison view** (3feb65cf against regress/f1: crops within 0.20 stops, SSIM
   0.85-0.91). *Superseded the same night:* a first reading "about 1 stop apart" came from g2's +20 s frame, taken
   while the camera was still settling and before the maintainer took the run over; void.
8. **The boat's office close-up is washed out on main 3feb65cf** (runs/ref-boat-1 shots 1-8, +60 s: frame mean
   183-196 of 255, faces near white; refs/proposed/not-for-approval/). On 9d5f4a85 the same scene was too dark
   (int-merge/r1). The maintainer wrote the same about the merge-night build ("the scene that was too dark is now too
   bright"); this run shows it is on main itself, not from merge-night's changes. With 64-lane waves the scene's
   exposure pair reads -6.8. Wrong picture, the roadmap; not looked into here.
9. **One dark patch on the wall left of the window** in runs/ref-prison-2 (all 8 presents; one tile at SSIM 0.16,
   2-7 % of tiles low, so the gate passes it). Not in runs 1 and 3. Not looked into; could be a shadow that streams
   in late.

## Hand-off

Done: see Current state. Files: <scratch>/picture-gate/ (README.md lists them);
verify/run2.sh has the GATE hook (previous version: run2.sh.bak-pregate; replaced by rename, so a running instance
keeps its old file). No repo branch, no vkback or PE change. Merge check:
<scratch>/coord/merge-checks/picture-gate.md.

Ruled out / decided:
- Two prison points (interior, window) as two bursts: one burst, one point `cell` with interior and window crops
  (a burst costs 6-9 s of standstill; the FAIL lines name the crop).
- Pixel equality or tight SSIM: not with wall-clock shot points (finding 3); tile SSIM is judged only at standing
  views.
- References from g1/g2 (void) and from merge-night builds (maintainer: corrupt boat textures, pale face).

Open, in order:
1. **Approve the first references** (maintainer, after the maintainer has looked at
   refs/proposed/main-3feb65cf/prison/cell/*.png and boat/deck/*.png): `cp -r refs/proposed/main-3feb65cf/prison
   refs/proposed/main-3feb65cf/boat refs/` and set `"state": "approved"` in the two ref.json. Then GATE=1 gives
   PASS/FAIL without GATE_REFS.
2. **The boat close-up point has no right reference** (finding 8). Until row 9 is fixed it can only guard
   "scene present, no flicker, exposure pair written" (those need no reference); with an empty
   refs/boat/night-closeup the gate answers NO EVIDENCE for the whole boat run. Either approve a known-wrong picture
   as a guard against getting worse, or take the point out of points.json until the scene is right: maintainer's
   call.
3. **Boat spread:** one boat gate run so far (deck SSIM 0.63 against another build's deck); two more runs of one
   build give the deck's run-to-run spread: `GATE=1 GATE_REFS=$PWD/refs/proposed/main-3feb65cf BIN=<bin>
   START=boat VK_STORE=<bin>/vk-store GPU_RUN_MSG="..." ../verify/run2.sh $PWD/runs/ref-boat-2` (144 world s).
4. **The pad switch** (finding 1) before unattended gate or bisect runs while the maintainer may be at the PC.
5. **GATE in the other run scripts** (int/run-next.sh, play.sh's verify step, perf A/B scripts): the hook is the
   four additions in run2.sh (header, plan lines, the gate-shots.sh line inside the lock, the check after fps.sh).
   Perf A/Bs should run the gate as a separate short run, not inside the measured one (finding 2).
6. **Design A step 0** (the time-source census), then hold mode or lockstep as the maintainer orders them.

Not checked: the tty mode of the generic bisect-step.sh (same code as bisect3's, needs a terminal); a full
JUDGE=auto bisect with builds on the GPU (the proof ran `test` on two commits with existing binaries, and the whole
loop only in the dry run).
