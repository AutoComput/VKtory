# How to report a bug

Thanks for testing VKtory. A good report is one we can act on without asking you back. This page shows
what to collect and how to write it up. It takes about five minutes after you've played.

You don't need to be a developer. If you use an AI assistant to help (to watch the logs, to collect the
data, to write the issue text), that's fine. Read what it wrote before you post it, and make sure it follows
the rules below.

## Before you post

1. **Update first.** Pull the latest `main`, build (`tools/build.sh`) and check that the bug is still there.
   Many bugs get fixed within a day.
2. **Search the open issues and [TASKS.md](TASKS.md).** If the bug is already listed, add your data to that
   issue instead of opening a new one. The [README](../README.md)'s "Known issues" list has the big ones.

## While you play

- Start the game with `tools/play.sh`. Every start gets its own run folder under `VKTORY_RUNS` (set in your
  `vktory.conf`).
- **Press F9 the moment something looks wrong.** That writes a marked line into the run's `vk.log`, so we can
  find the moment, and saves a screenshot in the run folder. The screenshot is for you. Don't post it
  (see below).
- Note roughly what you were doing: "driving north after the boat start", "standing in the prison cell",
  "after 40 minutes of play".

## After the run

Run the loud-error report on the run folder:

```sh
greenfield/tools/loud/loud-summary.py <run folder>
```

It writes `loud.txt` there. Errors marked **UNKNOWN** have no owner yet, and those are especially useful.

## What to put in the issue

Copy this and fill it in:

```
**What is wrong:** (one sentence: what you expected, what you got)

**Seen on:** (the commit you built: `git rev-parse --short HEAD`)

**System:** GPU, driver (e.g. Mesa 26.3.1 / RADV), distro, Proton version, RAM

**Where and when:** the scene and what you were doing; how long into the run; does it happen every time?

**Log lines:** the vk.log lines around your F9 mark (10-20 lines before and after),
plus any ERROR or UNKNOWN lines from loud.txt

**Frame times** (only for performance reports): the fps line from vk.log, or frames.py output
```

**One bug per issue.** Two problems are two issues.

## What NOT to post

The repository and its issues hold **nothing from the game**. Posts that break this get edited or removed:

- **No screenshots, videos, captures, shader dumps or game files.** Describe what's wrong in words instead:
  "the road surface is black", "headlights light nothing", "the screen flickers black for one frame when
  the camera turns".
- **No story or plot, and no character names.** Say where you are and what you see in plain words: "the boat
  start", "the café cutscene", "open world, driving", "a character's face is black", "the pause menu's second
  tab". Describing a place or a person generically is fine; naming characters or retelling the story is not.
- Our own log lines, shader hashes and pass names are fine. They're ours, not the game's.

## Performance reports

"It feels slow" isn't something we can act on. Measure it the same way twice:

- the same scene, the same spot, standing still or the same route;
- give the numbers: at least vkback's fps lines from `vk.log` (one every 5 s); better, the frame-time spread:
  start with `VKB_LAT=<folder>/lat.txt` and read it with `greenfield/tools/frec/frames.py <folder>` (mean, p50, p90,
  p99 frame time);
- run before and after a change alternately (A B B A) if you compare two builds;
- say which machine you measured on.

The house scene is not good for comparing frame rates (its view changes on its own). Use the boat start.

## What happens next

We read every issue, but this is a one-person project and answers can take days. When an issue leads to
work, we add it to [TASKS.md](TASKS.md) and reply with a link. If you want to fix it yourself, see
[CONTRIBUTING](../README.md#contributing).
