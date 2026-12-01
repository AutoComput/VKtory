# The audio DSP's convolution (TVs, phone calls, reverb)

**Current state (2026-12-01):** mono 1024-frame convolutions are computed on
the CPU (`crates/victory-hle/src/modules/dsp.rs` + `dsp/convolve.rs`,
cherry-picked from trustno1 eca45ac). The world's speakers (TVs, phone calls)
and the reverb returns go through this DSP alone, so they were silent before.
A session runs ~9-10 such streams at once (`ir_seconds=30` connected; response
windows up to ~1400), so the work runs **off the title's audio thread**: a
stream's worker thread first builds the convolution (the response is copied
at activation — the title may free or reuse its buffer after activation
returns — and the parse and the ~4·parts·4 KB of allocations happen on the
worker), then computes the queued blocks; the title's audio thread only
copies the input block into the queue and moves on. The completion is
published after the output — the status block's contract is what the title
polls, "one block later", a late command being an overrun it counts. On the
title's audio thread the compute used to be ~40 % duty (mean 1.2-1.4 ms a
block, which broke the audio up); on the workers it is ~10 % aggregate (mean
110-220 µs, max 2.1 ms). The breakup is gone except a slight residual that
belongs to the game's slow frames, not this DSP work: the four F9 breakup
marks of the 2026-12-01 09:21 run all landed on 57-237 ms frame stalls (one
655 ms into a frame) while the convolution compute stayed at or under 2 ms
everywhere, and a 4096-sample (85 ms) PipeWire buffer changed nothing
(2026-12-01 09:33 run) — no buffer covers a multi-hundred-ms stall. The
activation and teardown work is off the audio thread since that same day
(the response copy, parse and allocations run on the worker's build task).
The MAC loop is AVX2+FMA (1.7x over the
auto-vectorised scalar loop; it is memory-bound, the two 2048-point FFTs are
~30 µs of a block's ~100-1400 µs). Still open: the output scaling (textbook
default with a doubt recorded) and the uncomputed kinds (stereo, 512-frame,
block transforms).

## What the title hands over

The title connects once (`XDspConnectWithMaximumStreamLimit`), activates streams
and submits one command per block: gains, an input buffer, an output buffer. The
impulse response it passes to `XDspActivate` is already in the coprocessor's own
layout, reverse-engineered from the responses the retail title passes (every
block cross-checked against its neighbours, trustno1 eca45ac; fxceless#1470):

- blocks of 2048 floats, each the **unscaled** 2048-point FFT of a 2048-sample
  window of the response. Window k covers samples (k−1)\*1024 .. (k+1)\*1024 —
  it starts one block (1024 samples) before the block's own 1024 samples, zeros
  before sample 0;
- bins interleaved re/im, 0..1023 in natural order; bin 0's imaginary slot is 0
  (the Nyquist bin is not kept);
- a last block whose first word is `0xFFFFACE1` holds the hardware's schedule
  and is not response data. Not read yet: it may also carry the hardware's
  output scaling — reading it is the planned way to settle the gain.

Trailing windows of all zeros are dropped, they add nothing.

## The algorithm (overlap-save)

One block at a time: forward-FFT the 1024 input samples zero-padded to 2048,
keep the lower half of the spectrum in a ring of `parts` slots, multiply and
accumulate against every response window `X[t−k]·H[k]`, mirror the upper half
(real signal), inverse-FFT, take the second half of the result, scale by
`gain/2048`. An output block is correct for the samples that ring covers, so the
streaming convolution matches a direct one across block boundaries (tested).
A silent ring (enough silent input blocks in a row) short-circuits to silence.

Cost per block: one 2048-point forward FFT, `parts × 1024` complex MACs, one
2048-point inverse FFT. The two FFTs are ~0.45 MFLOP; a ~400-part reverb IR is
~1.6 MFLOP of MACs. The MAC runs eight bins at a time under AVX2+FMA (1.7x
over the auto-vectorised scalar loop; the loop is memory-bound), with a
scalar fallback for builds without it — AVX2 is required on this platform by
the launcher. A late completion is an overrun to the title, so the per-block
compute time is summed on the workers and logged every ~470 blocks (about
10 s at 48 kHz) as `audio DSP convolve:` — mean and max against the 21.3 ms
block budget (rule 19). The response's parse and the ring buffers' allocation
run once per stream, on the worker's build task, not on the title's audio
thread (rule 11).

## The scaling doubt

The output = `IFFT(Σ X·H)/2048` (the textbook 1/2048) is mathematically exact
against a direct convolution, and the tests check it. How the hardware scales
its own output is not known. The forks set `GAIN = 2.0` **by ear** ("TVs and
phone calls sounded quiet" with 1/2048) — refused here per rule 15; the default
is the textbook 1.0 with `VICTORY_DSP_GAIN` as the A/B. Settling: read the
schedule block (`0xFFFFACE1`) for a hardware scaling word, or a console
reference; the by-ear value is never the answer.

## Loud, not silent (rule 9)

What the coprocessor computes and we do not is an error path, counted at
activation (`crate::loud`), once per stream, never per block: stereo and
512-frame convolutions, other block transforms, an impulse response not in the
coprocessor's layout. Non-finite words in a response or a block's input are
zeroed — the hardware's behaviour is unknown, and a NaN spread through the mix
would silence everything — and counted (rule 9's counted-repair case). With
`VICTORY_DSP_CONVOLVE=0` the convolutions are off on purpose, not an error.

## Verification state

- The crate's tests pass under the Proton wine (`docs/tools.md`, "victory-hle
  unit tests under wine"): 169 passed, 1 failed (the NTFS link-limit test,
  which always fails under wine), 2 ignored; the three integration tests
  pass too (2026-12-01, this tree). The lib tests cover the convolution
  against a direct one across blocks, the silent ring, non-finite counted,
  the AVX2 vs scalar MAC, and the async design — a computed stream's submit
  returns before the worker completes, and the completion arrives in order,
  polled on the status block as the title does.
- In the game (2026-11-30 23:39 run, worker threads on the audio-thread
  compute): TVs, a phone call and reverb audible; mean 110-220 µs a block on
  the workers, max 2.1 ms, ~10 % aggregate duty over ~9-10 streams, no
  worker failures (`audio DSP convolve:` lines). Breakup gone except a
  slight residual.
- Before the worker threads (runs of 2026-11-30 22:51 and 23:06): mean
  1.2-1.4 ms a block on the title's audio thread, max 2.2-4.6 ms, ~40 % duty
  — and the audio broke up. After the AVX2 MAC alone the breakup stayed;
  the workers are the structural answer.
- The remaining breakup is not this change's (rule 19 evidence): the four F9
  marks of the 2026-12-01 09:21 run landed on 10-18 fps bursts, 57-237 ms
  frames (mark 4: 655 ms into a frame), the convolution compute uncorrelated
  and at or under 2 ms everywhere; an 85 ms PipeWire buffer (4096/48000,
  09:33 run) changed nothing. It belongs to the slow-frame and streaming
  topics.
- **Pending:** the gain A/B (1.0 against 2.0, by ear — the capture tool is
  Windows-only); the schedule-block read for the hardware's scaling.
