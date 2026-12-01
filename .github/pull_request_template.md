## What

<!-- One topic. What the change does, and the console behaviour it reproduces (rule 9 / PHILOSOPHY.md). -->

## The reference

<!-- The vkd3d-proton / D3D12-path counterpart you read (function, file:line) and the guards you carry over or
leave out, or "no counterpart" (rule 12). -->

## Evidence

<!-- What proves it and why that is enough (rule 27): tests, validation run with its distinct errors (rule 30),
measurements (A B B A, frames.py), screenshots for visible changes. The machine you ran it on. -->

## Checklist (docs/AGENTS.md)

- [ ] One topic (rule 31); `docs/TASKS.md` not edited, the fixed item named above (rule 29)
- [ ] "Allow edits by maintainers" on; after review, no force-push and no close-and-reopen (it drops the maintainers' commits)
- [ ] No fallback or second path for a case that can't happen, in title data or in our own setup (rule 33); unexpected input fails loudly (rule 9)
- [ ] Constants come from the console, the hardware or the title's data, not tuned by eye or ear (rule 9b)
- [ ] Every switch is listed, read in one place, and a bad value stops the start (rule 2)
- [ ] Queues and other externally synchronized Vulkan objects are used under their lock (rule 35)
- [ ] Every `unsafe` block has a `// SAFETY:` comment; no raw pointer around the borrow checker (rule 36)
- [ ] Clippy clean; tests call the production code; `TRANSLATOR_VERSION` bumped if the translator's output changes (rule 27)
- [ ] Comments say what is true now and name functions, not line numbers (rule 3)
- [ ] Nothing from the title, and no pointers to where non-free data can be found (hard constraints)
