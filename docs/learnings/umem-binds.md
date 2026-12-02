# umem sparse binds ordered on the GPU (greenfield/umem-binds, 2026-11-27)

## Current state

- A bind submission error can leave the CPU and GPU with different mappings even if the device
  is still usable. The renderer's device-loss path relies on timeline waits returning a device
  error, so an out-of-memory bind cannot safely go through that path. The bind failure is
  reported in the run's `log.txt` with the original Vulkan result and the last accepted batch.
- Branch greenfield/umem-binds (worktree VIctory-gf-binds), off int-next; commit 25e957df plus merges of
  int-next 2ed76efe, 5e97bb91 and a62748af (tip cf7598af). Not in int-next yet.
- What it fixes: umem bound and unbound title pages on its own sparse queue and waited on the CPU; nothing
  ordered that against vkback's lists and setup work in flight. A page unbound or rebound under a running
  read gives the GCVM TCP read permission fault + gfx ring timeout seen 2026-11-27 (<scratch>/devlost).
- Result: b1 (fix) ran clean, settled fps unchanged against a1 (int-next .so, same exe, same GTT budget),
  sparse flushes 1,622/s -> 16/s settled. The race is still not proven by a repro (now 0 of 6 bind-log runs lost the
  device); the ordering is what the spec requires either way.

## The reference (rule 9)

- vkd3d-proton `d3d12_command_queue_flush_sparse` (libs/vkd3d/command.c:26335-26385): the bind waits on the
  queue's submission timeline at the value of the work before it (`wait_semaphore_value =
  queue->submission_timeline_count++`), signals the next value, and `d3d12_command_queue_add_wait_semaphores`
  makes every later submission wait for it. Total order: work, bind, work.
- victory-gpu tiles.rs: `UpdateTileMappings` goes on the queue, "so the mapping is ahead of the copy on the
  queue".
- Why the reference applies here (not a D3D12 limitation): the Vulkan spec forbids changing a sparse binding
  while the device accesses that range, and leaves the order of binds of one range across batches to the
  application (semaphores). The console title only guarantees that *its* GPU work is done before it unmaps;
  vkback adds reads of its own (setup fills and refreshes, over-reads past a view) and runs title lists later
  than the title submitted them, so the order has to be made on our side.

## What umem/src/binds.rs does

- Each flush is one vkQueueBindSparse on umem's sparse queue (family 1, compute). It waits for (a) the
  previous flush on umem's bind timeline, (b) the reader's timeline (vkback's, `set_reader_timeline`) at the
  last value *submitted* (`reader_submitted`); it signals the bind timeline with its number.
- Every submission that touches title memory goes through `vkback::dev::submit_on` ->
  `umem::Memory::queue_submit`: it waits for the binds queued so far (ALL_COMMANDS, as vkd3d) and, after
  vkQueueSubmit returned, publishes the timeline value it signals. Lists, setup jobs (also those the
  submission thread sends since 2ed76efe), one-shots, vkback-unix `gpu_run`. Not present's blit (reads only
  vkback's image).
- No cycle: a flush waits only for reader values whose vkQueueSubmit has returned; a submission waits only
  for flushes queued before it.
- No CPU waits: binds are queued and flushed lazily: once per reader submission (`bind_wait`), when a range
  is changed twice in one batch (undefined, VUID-VkBindSparseInfo-pBufferBinds), at 1024 queued binds, and
  before memory is freed. A freed chunk's VkBuffer/VkDeviceMemory/fd are kept until the bind timeline passed
  the flush that unbound it (`bury`/`reap`).
- Deviation from vkd3d: two timelines (umem's binds run on their own queue) and the lazy batching (vkd3d
  flushes per UpdateTileMappings call). Non-sparse mode unchanged.

## Findings

- *Probe* (umem/tests/sparse_wait_probe.rs, RADV 26.3.1, RX 9070 XT): vkQueueBindSparse with a wait on an
  unsignalled timeline returns at once (0.0 ms) on all three sparse families (0 gfx, 1 compute, 4
  sparse-only); the bind runs when the wait is met (300 ms host signal). So ordering binds on the GPU costs
  the title thread nothing.
- *Test* (sparse_mode.rs `an_unbind_waits_for_reads_in_flight`): a gated copy in flight reads the pages a
  decommit + recommit at the same address replaced meanwhile; work submitted after reads the new pages.
  With the old CPU-waited binds the copy would read the new memory.
- *Teardown:* destroying a window buffer while lazily queued binds still name it gives RADV "Failed to
  replace a PRT VA region (-22)"; Drop drops the queue first, then frees chunks, then windows. The reader
  must unregister (`set_reader_timeline(null)`) before destroying its timeline, or a flush waits on a dead
  semaphore (test hang).
- *Kernel side (reasoning, not measured):* amdgpu replaces a sparse range in two page-table writes (clear
  the old mapping, then map the new one); a read between them sees an invalid PTE. That is why binds over
  a range being read can fault too, not only unbinds, and why the order covers both.
- *Residual (the second half fixed 2026-11-27, devlost-3: `reap` also waits for the reader's recorded work,
  `reader_reserve`):* work recorded before an unview but submitted after the unbind's flush runs after
  the unbind and reads PRT zeros there (no fault; a stale read in the title's terms). Chunks read through
  the directory's copies (`copies()`) are freed once the bind timeline passed the reader value submitted at
  `bury`; a list recorded with the old directory but submitted later could still name a freed chunk.

## Runs (<scratch>/binds, run.sh: same victory.exe = perf7 bin-base, only libvkback_unix.so differs; UMEM_BINDLOG, STABLE_STOP=1, build lock held)

| run | .so | device loss | vkback settled fps (last 4 lines) | wall fps last 30 s | GTT use/budget | flushes/s settled | binds+unbinds/s settled |
|---|---|---|---|---|---|---|---|
| a1 | int-next 5e97bb91 | no | 15.4-15.7 | 13.57 | 12413/15890 MB | 1,622 | 617 + 1,005 |
| b1 | umem-binds (5e97bb91 + 25e957df) | no | 15.5-15.7 | 13.55 | 12414/15906 MB | 16 | 225 + 374 |

- fps.sh's world-window figure (a1 16.67, b1 14.00) is not comparable: it starts 10 s after the world, across the
  cutscene skip, and the two runs settled at different world seconds (58 vs 52). The settled lines agree.
- b1's settled window had fewer binds/unbinds than a1's (different phase of the cell, or the title's umem calls
  returning sooner: not measured). Whole run: b1 230,740 unbinds, 9,127 flushes; a1 601,568 flushes.
- No CPU gain shows in fps: the ~1,600 CPU-waited flushes a second ran on title threads, not on the renderer's path.
- kernel.txt empty in both.

## Open / next

- *Superseded 2026-11-27 (devlost-3, device-loss.md):* the losses are not bind races. A fault address
  0x8xxx_xxxx_xxxx is RADV's normal VA range, not "title + 0x8000_0000_0000"; window pages sit at title +
  0xffff_e000_0000_0000. The losses were reads of images in fresh arena blocks (bt1).
- Residual (above): directory copies of a chunk freed while a list recorded with the old directory is still unsubmitted.
- If a later profile shows GPU bubbles: each submission after a flush waits for the work before the flush to finish
  (vkd3d does the same). A bind-only flush need not wait for the reader if vkback never reads unbound pages; not done,
  since over-reads past a view exist (locate_span) and amdgpu's two-step PTE update makes binds unsafe under reads too.

## Cost of the binds (streaming-3, 2026-11-27)

- RADV's vkQueueBindSparse costs ~40 us per SparseMemoryBind (a full 1,024-bind flush 40 ms; q1, streaming dip), and
  each flush ran under umem's state lock: 1.7 s per 5 s of it, 6.7 ms a call, ~227 of 258 flushes from bind_wait on
  vkback-submit. The title's unview + view of one address forced a flush per ~75 binds ("range changed twice").
- 54ec571d (`UMEM_BIND_COALESCE`, default on): a pending bind of exactly the same range is replaced, not flushed first;
  the GPU never sees the state between (the flush still precedes the next reader submission). Flushes -60 %, bind count
  unchanged, frames unchanged. UMEM_BINDLOG: `coalesced start len` = never reached the GPU.
- Next (streaming-4): merge adjacent binds (contiguous title range and memory offset) into one; then the bind call
  outside the state lock. Details in streaming.md, hand-off 3.

## Merging adjacent binds (streaming-4, 2026-11-27)

- **RADV's bind cost is per range and grows with the ranges already bound in the buffer.** Probe
  umem/tests/sparse_cost_probe.rs (ignored; RADV, RX 9070 XT, family 1, a 64 GiB sparse buffer like umem's windows),
  per vkQueueBindSparse call, 64 x 64 KiB pieces against 1 x 4 MiB of the same memory:

  | ranges bound in the buffer already | 64 binds | 64 unbinds | 1 bind | 1 unbind |
  | --- | --- | --- | --- | --- |
  | 0 | 0.10 ms | 0.17 ms | 0.10 ms | 0.15 ms |
  | 4,096 | 0.05 | 1.56 | 0.05 | 0.05 |
  | 32,768 | 0.03 | 8.53 | 0.03 | 0.03 |
  | 131,072 | 0.13 | **73.2** | 0.09 | 0.05 |

  The probe's binds land above every background range (cheap appends); its unbinds split one range 64 times, and each
  split costs O(ranges). *Guess, not read in mesa's source:* the amdgpu winsys keeps a sorted array of ranges per
  virtual BO and moves its tail on every insert or split. In the game the title's binds land between existing ranges,
  so binds pay it too; that fits the ~40 us per bind measured in q1 (hand-off 3).
- So fewer, larger binds pay off directly. vkd3d-proton does the same: `vkd3d_compact_sparse_bind_ranges`
  (libs/vkd3d/command.c:25969) merges consecutive tiles with the same memory and contiguous offsets, or both unbound.
- umem 0c704c54 (`UMEM_BIND_MERGE`, ab, default on): each flush sorts a window's binds by offset and merges
  neighbours by the same rule. A batch's ranges never overlap (queue_bind flushes first, as vkd3d's hazard tracker
  does), so the sort changes nothing the batch does. Batches keep their order and waits.
- Offline estimate over streaming-3's q1 bind log (`<scratch>/stream4/tools/mergeest.py`, which has no memory offsets,
  so binds are an upper bound): 581k queued binds -> at most 85k sent (unbinds exactly 37k), 6.8x fewer.
- In the game (stream4 m1-old, bin-m, cell, first streaming line): 25,903 binds queued -> 1,977 sent; the calls
  took 370 ms per 5 s (34 calls) against streaming-3's ~1.7 s. Not an ABBA yet (the m/n runs were queued and never
  ran; the maintainer then held the GPU).

## Locks the title's mapping threads wait for (streaming-4, 2026-11-27 evening)

- The title maps pages on up to 16 threads side by side (xmem `VICTORY_MAP_THREADS`, ac11bbbe). On umem they all
  serialise on the state lock, so their summed waits are a multiple of its hold: int/p4 (boat, play build, 10 min)
  0.3-5.4 s of waits per 60 presents at umem/src/mapping.rs sites against 0.1-0.8 s of measured holds
  (`<scratch>/stream4/lines.py <vk.log>`).
- **What held it:** in the cell's first streaming line (m1-old) `vk new_chunk` 1,177 of `held pool_view`'s 1,438 ms
  (1,614 chunks at ~0.7 ms: vkAllocateMemory + dma-buf export + buffer); later, and in open world once the pool is
  backed, the sparse calls (100-545 ms of vkQueueBindSparse per line in p4) and pool_view's bookkeeping.
- **cfdbb5cf:** pool_view makes missing pool chunks without the lock (`make_chunk`), enters them under it
  (`enter_chunk`); a chunk another caller backed meanwhile is freed unused. can_grow counts the call's own chunks;
  racing callers can pass `vram_limit` by the chunks in flight (pools are GTT here). Test gpu.rs
  threads_back_one_pool_chunk_once.
- **59bcc963: flushes outside the state lock.** `prepare` (under the lock) numbers a batch (`taken`) and queues it in
  `outbox`; `send` (no state lock, `sending` mutex = the queue's external sync) calls vkQueueBindSparse in number
  order and stores `queued`. `dirty` is cleared only under the state lock with nothing pending and
  `queued == taken`, so a reader without the lock never takes a number while a batch is unsent. Readers
  (`bind_wait`) prepare and send(wait); the mapping operations send what they prepared after their guard
  (`send_after`, try-lock). `bury` keeps `taken`. GPU order unchanged (n waits n-1 and the reader value read at
  prepare, which the in-lock flush read before its call too). vkd3d-proton does the same split: the batch is built at
  UpdateTileMappings (command.c:23704), the call is made on the submission worker (26512/26628 -> 26080). Test
  sparse_mode.rs bind_wait_covers_flushes_sent_by_other_threads.
- **Same class, not fixed:** commit_prot's `alloc_extents` still allocates chunks (`new_chunk` for pieces and
  dedicated chunks) under the lock ("held commit_prot" 287 ms for 12 calls in m1-old's first line, ~24 ms a call).
  Needs the free-list suballocation split from the chunk creation (make outside, retry the suballocation inside).
- Both unmeasured in the game (no GPU runs while the maintainer played): ABBA q/p (pool chunks) and p/r (send outside),
  `<scratch>/stream4/ab.sh`.

## The test harness idled the device under the bind sender (2026-12-02)

- `tests/common` ended each test with `vkDeviceWaitIdle` while the bind sender thread could be in
  `vkQueueBindSparse` on its own queue (rule 35: that call needs every queue of the device). On
  NVIDIA's driver (620.73, RTX 5080; the bind queue is in another family than the harness's)
  `bind_wait_covers_flushes_with_the_sender_thread`, run alone, then hung in `Drop for Memory` in
  6 of 200 runs, each with an Xid 32 for the process; with `vkQueueWaitIdle` on the harness's own
  queue in 0 of 200, and `bind_wait_covers_flushes_sent_by_other_threads` in 0 of 200.
- *Inconclusive:* the second test (no sender thread) had hung in 2 of 200 runs on an earlier day;
  with the old harness it did not in 300 runs now.
