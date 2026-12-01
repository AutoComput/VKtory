# Philosophy

Why VKtory's rules ([docs/AGENTS.md](docs/AGENTS.md)) are what they are. When a rule doesn't cover a case, these
principles decide it.

## The console is the reference

The goal is to run the title the way the console runs it: same results, same timing model, same picture. When we
have to choose, the question is never "what looks good?" or "what makes the symptom go away?", but "what does the
console do?". A change names the console behaviour it reproduces.

"The console" means both consoles the title ships for: the Series X version has to run as on a Series X, and the
Series S version as on a Series S. A fix that makes one right and leaves the other wrong is half a fix.

## Correct beats good-looking

A technically correct fix stays, even if it makes something look or play worse for now. Correct code that shows a
flicker is better than wrong code that happens to look right: the flicker points at the next real bug, while the
accidental fix hides it and breaks somewhere else later. Workarounds, hacks and special cases that only hide a
symptom are not merged.

That includes the comfortable shortcuts: no lower render resolution to gain speed, no replacement shaders for the
title's own (only as a last resort, with a numerically identical result), no skipping work the console does.

*Examples:*

- **The dark prison cell.** An older path lit interiors with an ambient stand-in when the traced indirect light
  was missing: the cell looked fine. That stand-in is not console behaviour, so it was not carried over, and the
  cell went dark. It looked worse, but it was what the frame really computed while the ray-traced lighting was
  broken, and it stayed dark until the actual cause was fixed. A bright cell would have hidden that bug.
- **Correct code that flickers.** A shader-translator fix made scalar values written inside per-lane branches
  behave as on the console (scalar instructions ignore the lane mask). The question for merging it was only "is
  this what the hardware does?", not "does it look better?": correct code that produces a flicker is preferred
  over code that looks right by accident.
- **Paying for correctness.** The fix for broken distant shadows made one ray-tracing resolve shader slower (about
  2.1 to 2.6 ms), because its branches now run across the whole wave as on the console. It was kept.

## Fail loudly: a crash beats a good-looking wrong run

> **If something happens that could not happen on the console, we would rather the game crash than keep running
> and look good.**

A run that continues past an impossible state is not "working": it is wrong in a way nobody can see, and every
result built on it (pictures, timings, fixes) is suspect. A crash at the point where reality left the console's
rules tells you exactly where to look.


A silent fallback is a hidden bug. Every clamp, default, zero, skip or "treat it as done" applied to title data is
either documented console behaviour or a counted, logged error. A crash or a loud error that tells you where to
look beats a quietly wrong picture.

*Example:* a GPU wait on a value the renderer could not read used to count as "done". That silently skipped
real synchronisation; it is now read correctly, and an unreadable value is a counted error.

## Measure, don't guess

No cause is named without a measurement, and no performance claim without numbers: frame times, per-thread CPU
time, GPU time, interleaved runs of both builds. Single runs vary a lot. A theory is labelled a guess until it is
measured. A change that measures no gain is kept or dropped on purpose, not by default.

## Fix the cause, and the whole class

A bug is fixed where it starts, not where it shows. And it is fixed as a class: define the class from its source of
truth (for hardware behaviour, the ISA), find every member, cover or exclude each with a test. Don't add a guard or
a check layer around a problem that can be made impossible instead; a crutch for a crutch is worse than either.

*Examples:*

- The distant-shadow bug was one member of a class: instructions that ignore the lane mask. An earlier fix had
  covered scalar instructions but missed lane reads and writes (`v_readlane`/`v_writelane`). The fix lists every
  such instruction from the ISA, and each one is covered by a test or explicitly excluded.
- Instead of a check that build outputs were copied consistently, there is one build entry point, so the
  inconsistency can't happen.

## Cleaner over more

The cleaner design wins, even when old code has to go: legacy modes, fallback paths, duplicate implementations,
paths for systems we don't target, toggles whose question has been answered. One way to do a thing. Fixes from other
forks or upstream are hints: we understand them and re-implement them in our own structure instead of keeping code
shaped for cheap ports.

## One platform, one reference system, optimised to the end

VKtory supports Linux with AMD RDNA2 or newer on RADV, and should work on all of it; an RX 9070 XT (RDNA4) is the
reference system every measurement is made on, not the only system that counts (maintainer 2026-12-01). That focus
is what lets us use everything this hardware and driver offer. Work for other GPUs or operating systems is welcome
only when it doesn't limit optimising for AMD on Linux and doesn't make the code worse.

Smaller cards are served by optimising, not by compromising: making the title fit in 8 GB of video memory is welcome
when it is a real saving (less memory, slack given back, better residency) that helps every card; a design change
made only to fit, such as a separate low-memory path, is not (maintainer 2026-12-01).

*Example (where parity and practicality meet):* the console presents with vsync, and so does VKtory, but not with
the double-buffered behaviour that drops a frame that's slightly late from 30 to 20 or 15 fps. A late frame shows at
the next refresh, and with variable refresh rate in full screen, frames show the moment they are ready.

## Performance is correctness

The console runs the title at 30 fps; a frame that takes 200 ms is a bug like a wrong pixel. Performance work
follows the same rules as correctness work: measured, aimed at the slowest frame first, never paid for with
parity. Our own instrumentation stays off the game's critical threads, so measuring never changes what is measured.

## Write it down

Every finding, including the ruled-out ones, goes into the learnings, so nobody has to find it twice. Every bug that
slipped through becomes a rule or a test.
