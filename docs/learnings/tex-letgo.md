# Texture let-go and refusals: the face that went black, then violet (2026-11-29)

## Current state (2026-11-29 00:40, tex-letgo agent, redirected to row 5 vram-2)

- **Symptom.** In the maintainer's manual prison runs on the interim line, wave-scan bin2 = b40d8b89, a character's
  face/neck/hands and the paper on the table turned violet with bright speckles (a screenshot). In my
  run l1-default, while the maintainer walked around, they went fully **black** first (a screenshot),
  then violet about a second before the end. The maintainer walked around the cell in l1, l2 and e1, so their shots are
  manual, not scripted evidence. Their vk.log counts are real.
- **Black is explained (solid, from the code plus counts):** a texture refused for want of room got a null
  slot (slotwrite.rs, write_slot's refusal exits), which reads 0. In l1's last minute "texture refused (VRAM
  budget)" climbed 76.6k -> 83.7k (+4k per 5 s window). A second path to black: a re-made image whose first fill is
  refused ("texture title memory partly outside umem", 180k in l1) is cleared to 0 (make_image, `!tex_filled`).
- **Violet is NOT explained.** Not proven: the flat-normal-map colour (0.5, 0.5, 1) is violet, so a material
  slot showing the wrong texture would fit; so would garbage. No capture: a RenderDoc world capture does not
  replay on this PC (running-the-game.md point 7).
- **l2 (VKB_TEXTURE_SWEEP=0) is not a "cache off" arm.** At the lowered line with the sweep off, refusals climb
  0 -> 81k and the room goes dark (maintainer saw it). A clean arm needs the old line plus sweep off, or no refusals.
- **e1 (bin1 = old line, VKB_TEXTURE_ROOM=1):** the face did not turn violet. Weak evidence, because the maintainer
  walked only hesitantly.

## Code gaps found (fixed on greenfield/vram-2 b23df60e)

1. **Let-go dropped images that cannot be made again bit-identical.** `let_go_idle` checked only "filled from
   title memory, no slot names it". It let go images that owe a refill (dirty, or a refused refill pending:
   "refills refused" was 57k before the sweep began in the maintainer's run). Their image is then not what the memory
   holds now, and the re-make shows the memory's other contents, or nothing when its fill is refused.
   Fix: `reproducible()` (residency.rs): watched, owes no refill (TexWatch::owes), and a GPU-filled one has all
   of its memory in umem now.
2. **hold_lower skipped lazy textures.** A let-go texture without `held_from` whose views now start at a higher
   level was made again from level 0. Its larger levels' memory is uncommitted or the next texture's by then
   (12574d74d), so the fill was refused and it read black. Fix: lazy textures take the first level too.
3. **Refusal is a stand-in to remove** (maintainer, 2026-11-28 23:55: the console never refuses a texture). The
   refusal exits are gone; `make_room` sweeps, waits briefly for retired images, gives back empty arena blocks,
   and otherwise makes the texture past the line (counted).

## Where VRAM goes (a1-split, prison cutscene, 150 world s, b40d8b89 residency)

| | MB |
|---|---|
| VRAM heap use (end) | 11,988 of 15,008 |
| reported allocations | 9,299: arena 7,680 (30 blocks), twins 611, BAR buffers 408, exact 256, fill 256 |
| in the arena: copies of title memory | ~1,770 (17k images; 1.5 GB distinct title memory) |
| in the arena: targets/depth/UAV | ~4,060 (1,190 images) |
| in the arena: other images | ~360 |
| named by no allocation of ours | 2,688, growing with the let-go churn: 0.34 -> 0.45 GB before it, 2.1 -> 2.7 GB while 19k -> 45k went |
| GTT | 12.2 GB: umem title memory 11.8, vkback host buffers 0.37 |

So copies are the smaller part. Letting all of them go cannot bring VRAM under the 74 % line, and so the
refusals never stopped. The 2.7 GB no allocation names is driver-internal. That it tracks texture churn is a
correlation, not proven.

## Tools

- The memory line's `split:` part (memsplit.rs, needs UMEM_MEMREPORT=1 for the unnamed figure).
- `<scratch>/vram2/vguard.sh <run> [MB]`: ends a run when the card's VRAM passes the limit (13.8 GB default; the
  desktop froze at 14.0).
- `<shot>.texcheck` (texcheck.rs) compares shown GPU-filled textures with a fresh detile of their title memory.
  It cannot see re-made textures that look wrong because they match their memory.

## Separate finding (not let-go): glowing speckles in glass

Glass/refractive objects show saturated red/blue/violet speckles that bloom: the boat-start jar
(u4-Screenshot_20261129_000830.png), the café gumball globe and glass (u6-glass-glow-cafe.png, and l1's café shot
at 40 s). The maintainer says they have looked like this on every build. Not looked into. Leads: NaN/Inf or unwritten
inputs in the refraction/transparency path. trustno1 826ba150 filters the same colour in the ambient pass, which is
a picture patch (rule 30), not a fix.

## b1-norefuse (vram-2 b23df60e, same scene as a1): never refusing overruns the card (2026-11-29 00:30)

- 0 refused, as built. But 44k textures were "made past the line" in 64 world s. Copies grew 1.8 -> 3.6 GB (30k
  images), VRAM reached 13.9 GB, and vguard ended the run at 13.8 GB before the desktop could freeze. The sweep
  found too few idle copies: most textures stay named by some slot (the title's bindless heap names its whole
  streamed set), and named ones are not let go.
- **So make_room's third step ("made anyway") is not safe as it stands.** The set the title names needs more
  VRAM than the budget leaves. This is a design decision for the maintainer/user, not a tuning question. Options:
  (1) copies that do not fit go to GTT (sampled slower, correct; GTT is at 12.2 of 15.6 GB, mostly umem's title
  memory); (2) the frame waits for room, which never comes while slots name everything (deadlock); (3) let go named
  but idle copies too (not shown for N frames) and re-make them on the next slot read of their words. That needs a
  "last read" stamp per slot (Execute slot reads), not per write; (4) shrink what is not copies: targets/depth/UAV
  4.06 GB, twins 0.6 GB, and the 2.7 GB driver-internal growth (find its owner).
- b23df60e must NOT be merged as it is. The (a) split and the (c) reproducible() / hold_lower parts stand on
  their own. (b) needs one of the options above, or its third step put back as a refusal until then.

## Can a let-go image be sampled without being made again? (code read, 2026-11-29)

An image is let go only when `naming` (slot_set's per-index count) is 0 and the GPU has passed it
(retire_image at serial+1). Paths checked:
- Slot writes (write_slot) and Execute slot reads: a slot that names a lazy id calls ensure_image_or before the
  view is written, in the same recording. Covered.
- Live's slot cache (slotcache.rs, per slot address): a hit skips write_slot, but a hit means the slot still
  shows those words, so naming > 0 and the image is not let go. Covered *if* index and address are 1:1. Not
  proven: one shader-visible view heap at a time (audit A6, placed.rs hold_lower comment). With two heaps used in
  turn, a write in heap B unnames heap A's image at the same index, and a later cache hit in heap A skips the
  rewrite. Since the index's descriptor was overwritten by B, the risk is a wrong texture, not a freed one.
- victory-gpu's descriptor::sent (slots sent only when the title writes them): the same as the cache. Covered by
  naming.
- Copies (copy_resource, copy_texture_region): ensure_image(force) before recording. Covered.
- Aliases / placed views over GPU-written textures (alias_at): they show targets/UAV images (flags & 7), which
  are never evictable. Covered.
- Depth twins: they belong to depth images (flags & 2), which are not evictable. Covered.
- kept_shown: retire_image keeps an image any slot still shows (`shown`, by raw image), so a let-go image some
  descriptor shows would be kept, not freed. Never hit in l1 ("image let go idle while descriptors show it" 0).
- Root descriptors: D3D12 root descriptors are buffers only, never textures. n/a.
- texback jobs: they look the image up by id at record time and skip a missing one. Covered.

## Each line its own memory: VRAM textures no longer wait for GTT (2026-12-01)

- **Cause (code read).** `room_for_textures` (the VRAM decision of `texture_place`, as its doc says) asked
  `v < 0 && g < 0`: a full GTT refused VRAM textures with the card under its line. GTT is mostly title memory
  (a player's session: GTT 13.3 of 15.4 GB with 0.5 GB of it textures), so the refusals came while the image
  arena held 4.8 GB free in its blocks. `let_go_idle` took `ov.max(og)` and let go VRAM textures for GTT's line,
  which gives no GTT back; the session let go 381,786 and refused 1,175,026 refills. Now the VRAM decision reads
  the card's line only, and the sweep runs per line over the textures in that line's memory (`let_go_from`,
  `Life::gtt` tells them apart).
- **Measured (solid for the refusals, one pair; RX 9070 XT 16 GB, Ryzen 5 9600X, 30 GB, Mesa 26.3.1, the player's
  own save loaded and left standing, 180 s after a 120 s load, `VKB_GTT_BUDGET_GB=10` to put GTT over its line):
  refused (VRAM budget) 22,000,460 -> 289,311; VRAM in use 9.7 -> 11.9 GB; fps 28.8 -> 28.6 (noise).
- **Without GTT pressure (two pairs, same scene):** fps 27.1/28.2 -> 27.2/29.1 (noise). Textures spilled to GTT
  stayed there (spilled 45k/39k -> 148k/139k, GTT 9.5 -> 11 GB): before, letting go a GTT texture for the
  card's line made it again in VRAM at its next use, by accident. So `back_to_vram` does it on purpose: with the
  card more than 7 % of its budget under its line, idle GTT textures are let go (64 MB every 30th present) and
  made again in VRAM at their next use.
- **With both (two interleaved pairs, another standing spot of the same save, no GTT pressure):** fps
  24.6/24.5 -> 25.0/24.9, VRAM 12.0/11.7 -> 11.7/11.8 GB, no refusals and no spills on either side.

## The GTT line counted the free bytes of GTT arena blocks as used: refusals for the rest of a session (2026-12-01)

- **Cause (code read, solid).** `over_line` took the free bytes inside the image arena's blocks off the card's use,
  not off GTT's. Arena blocks are not freed while the game runs, so a new GTT block (made while textures spilled)
  that pushes GTT use past its line keeps it there: letting textures go adds their bytes to the blocks' free space
  and leaves the heap's usage as it was, so the sweep cannot bring the line back under. With the card over its line
  too, `texture_place` answers `Place::None` from then on and every refused texture's slot reads null (black).
  Now both lines go through `past_line`, as the D3D12 path's `evict_unused` does for the card.
- **Measured (one player run, RX 9070 XT 16 GB, Ryzen 7 9800X3D, 32 GB, Mesa 26.3, Series X, build e9759ee, bar
  mission after ~20 min of free roam):** GTT 13,277 -> 13,525 MB with one new block, past its 86 % line of 13,388 MB
  (budget 15,568 MB); GTT then stayed at exactly 13,525 MB for the rest of the run, while "refused past both lines"
  went 0 -> 4,514 in the next stats window and 1,447,589 at the end; faces and parts of the world black. Four later
  runs with the change (same PC, 11-29 min each): 0 refused past both lines, GTT up to 13.8 GB.
- **How to spot it:** in the memory line, GTT use flat while "refused past both lines" climbs; the line now also
  says how many MB of the arena's free space sit in GTT blocks (one player run on 69ea30b: 1,573 of 2,712 MB, with
  GTT 13,517 of 15,662 MB, 48 MB past its line before that free space comes off).
- **Not shown:** whether this is the whole "Black world after long sessions" (TASKS.md); it is one way to it.

## The sweep's own cost: scanning every unnamed texture to let go two (2026-12-01)

- **Measured (one player run, RX 9070 XT 16 GB, Ryzen 7 9800X3D, 32 GB, Mesa 26.3.1, Series X, build c94bfd0 =
  31c20c7 + local diagnostics and CAS sharpening, ~6 min of free roam):** `tex: let go idle (sweep)` 17,189 ms over 7,289 sweeps (2.36 ms
  each; 10-22 ms per 60 presents early, ~217 ms per 60 presents late), for ~17k textures let go in the whole run. In
  the same run the renderer waited 4.3 s in all for remaps at presents, so the sweep cost the renderer more than the
  remap waits. Memory line at the end: VRAM 11,291 of 14,507 MB (over its line, so the VRAM sweep ran at most
  presents), 34-37k textures in GTT (~3 GB).
- **Cause (code read, solid; reproduced outside the game).** `let_go` collected every unnamed texture (a clock read
  each), sorted the idle ones, then skipped the ones in the other memory; the VRAM sweep thus sorted and skipped the
  ~35k textures spilled to GTT at every present. The same walk in a standalone program over 35k GTT and 15k VRAM
  entries: 3.7 ms a sweep (release build, same machine). The cost grows with what sits in GTT, not with what is let
  go.
- **How to spot it:** `tex: let go idle (sweep)` in the profile line well above a millisecond per sweep while the
  memory line shows "let go idle" barely moving.
- **After the change (idle.rs, an age queue per memory):** the same walk outside the game takes ~2 us, an
  enter-and-remove pair ~75 ns against ~50 ns before. In the game, two player runs on the same PC and save, free roam,
  not interleaved: before (c94bfd0, 237 stats windows) 30,466 ms over 13,260 sweeps, ~128 ms per 60 presents; after
  (5b32ce3, the same sweep code, 206 windows) the label is never among the profile line's 24 costliest (the 24th:
  median 4 ms per 60 presents), while textures were still let go (29,502 in the run). fps of the two runs is not
  compared: different routes.
