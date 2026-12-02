# Game saves (XGameSave, XAsync)

## Current state (2026-11-29, greenfield/save)

- The title saves through the **async** XGameSave calls (provider slots 0x20/0x40/0x58/0xa8/0xe0 and their
  `*Result` twins). None of the maintainer's play logs (1127-174359, 1129-022537, 1129-123923) shows a call to a
  blocking or unanswered slot. Those slots now log an ERROR line on every call (rule 32), so a later change would
  show up.
- Containers seen: `Player` (written often, every few minutes and on agent runs too), `SettingsProfileSettings`,
  and `SARC0015`, the real save game. Its 296-byte "Save Game Header" blob holds a UTF-16 title,
  **"(Autosave) Prologue"**. `saves/prison` has SARC0015 v2, `saves/boat` (= the maintainer's save) v3, written 11-27
  17:57 by a vkback-standalone play run. So the save path works on greenfield.
- "Progress not saved" (maintainer, 2026-11-29) was **not a bug**: after the boat save the maintainer did not finish a mission
  or see an autosave. Mid-mission checkpoints are not written to disk; SARC0015 changes only at an autosave.
  No rescued copy holds a newer SARC0015 (`<scratch>/saves/rescued/*`, hashed), so nothing was written and lost.
- Every save call now logs one line (`save call api=... hr=... ms=...`) in log.txt. A save that is asked for and
  fails shows its HRESULT. A submit whose completion never reaches the title shows a `SubmitUpdateAsync` line
  without a following `SubmitUpdateResult`.
- **The save log reads the block before completing it (2026-12-01).** `quota_async` logged `queue_of(block)`
  after `finished_with`, and that crashed a house-save run ~60 world s in: the title took the
  `GetRemainingQuotaResult` on another thread, reused the block, and `queue_of` took a reference on the stale queue
  handle it found there (`0x1400`; `Arc::increment_strong_count` wrote `0x13f0`, access violation in
  `xgamesave::quota_async`, exit 5). The same holds after `finished` and `pending_with`, so all six save calls now
  read the queue first. A completed block is the title's again, as xasync's own providers already assume ("Copied
  out: completing may clean up"). The forks (VIctory-xmem, SlaktarnVI) never had it: they complete
  last and have no save log. Test: `the_save_log_reads_the_queue_before_completing` (an immediate completion port
  whose routine overwrites the block's queue inside the call).

## What the title does (g-prison, 2026-11-29)
- At start: InitializeProviderAsync (config `<title id>`) on a queue of its own, a
  **composite of ThreadPool ports with no monitors** (4 composites made at start). It reads Player and
  SettingsProfileSettings with ReadBlobDataAsync, then enumerates containers and reads each one's "Save Game Header"
  with the blocking ReadBlobData. Player is rewritten about 40 s in (CreateUpdate, 2 SubmitBlobWrite of 296 + 2012
  bytes, SubmitUpdateAsync S_OK in 72 ms on the calling thread, SubmitUpdateResult S_OK from a pool thread).
- Our SubmitUpdateAsync does the write + fsync inside the call, on the title's thread. The GDK runs it on the
  block's work port. Open: move it to XAsyncSchedule.

## Save layout on the host
- `<prefix>/pfx/drive_c/users/steamuser/AppData/Local/victory/data/<title id>/saves/0009000000000001/<scid>/
  <name>~<fnv64>/v<N>/{0,1,manifest}`. Blob `i` is file `i`. The manifest holds the container, display and blob
  names (xgamesave.rs module docs). Each submit writes a new `v<N>`. The title writes an update synchronously
  inside `SubmitUpdateAsync` (on the title's thread, fsync included), then completes the block.
- Run scripts restore a fixed save into the prefix (`<scratch>/int/save-restore.sh`, which rescues changed
  saves first). Only play.sh copies the prefix back into `saves/user`.

## XAsync / XTaskQueue fixes taken (texbirds/next chain, cherry-picked with -x)
- 63c930da5: every queue using a port hears of a task submitted to it (composite queues). Monitors are told
  before an immediate port runs the task. libHttpClient TaskQueue.cpp `NotifyItemQueued` does the same.
- 30a5202f0 (origin #114): a failed call's provider cleanup runs without the `done` lock (deadlock otherwise).
- c91e48906: with the process queue set to null, calls given no queue fail with E_NO_TASK_QUEUE (documented).
- e4e02494c: a call keeps the queue it began on (a later process-queue change does not move it).
- c0b4ea145: XAsyncGetStatus(wait) returns only after the completion routine has returned. Before, a title that
  waited and freed a stack block left the queued routine reading freed memory.
- Own (ed7ca17c2): a failed call **without** a routine was not findable by a wait during its unlocked cleanup, so
  the wait read E_PENDING at once. That is the race trustno1 e010bafc2 fixed with a larger restructuring. Fixed
  inside c0b4ea145's stages instead. Test `a_wait_during_a_failed_calls_cleanup_gets_its_status` fails without it.
- Not taken: 4af086de0 / 62b5f7d4e (trustno1: blocking XGameSave calls, XGameSaveFiles). The title does not call
  them. The ERROR line makes the need visible if that changes.
- Not taken, still open from the upstream review: 4902d4568 / f0393ddd9 (`pending_with` holds an Arc and
  completes its own call, not by block address), XTaskQueueTerminate ignoring `wait`, a thread per delayed
  callback.

## Testing victory-hle
- Lib tests build only for Windows with diagnostics:
  `tools/lock.sh build save-xtest cargo xwin test --no-run -p victory-hle --features diagnostics --target
  x86_64-pc-windows-msvc -j 6`. The worktree needs the untracked `crates/victory-loader/src/pool_sites.rs`
  (excluded by .git/info/exclude; copy it from VIctory-gf-mainmerge).
- Run them with `<scratch>/save-fix/xtest.sh [filter]` (Proton wine, own prefix). Known failures:
  `a_kept_blob_past_the_link_limit_is_copied` (needs NTFS), and
  `xmem::a_title_thread_goes_on_using_the_rest_of_a_view` is flaky (failed 1 of 3 runs, xmem untouched).
