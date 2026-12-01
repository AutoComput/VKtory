# Reference scenes

Performance and picture work is measured in a few fixed scenes, so numbers from different builds and machines can
be compared. Saves are not part of the repository: they are your own game data (and can carry console account
identifiers). Make your own save at the spot described and keep a copy of it; before a measurement run, restore that copy into
the title's save folder inside the Proton prefix (`VKTORY_PREFIX` in `tools/vktory.example.conf`) and load it, so
every run starts from the same point. `tools/save.sh` keeps named copies, and `play.sh` with `VKTORY_SAVE=<name>` starts a run from one
(`docs/tools.md`, "Save points").

Every run: warm shader caches (run the scene once after any translator change and ignore that run), the same
window mode, nothing else heavy on the machine. Compare builds with interleaved runs (A, B, A, B), never with one run
each, and report frame times, not only fps.

| Scene | Where | What is measured | Why this scene |
| --- | --- | --- | --- |
| Boat | The start of the boat mission, including its cutscenes (no skipping). | Every frame from load to the end of the cutscenes. Frames that translated or compiled new shaders are exempt and reported apart. | Heavy streaming: remaps, texture refills, image creation; the slowest frames are spikes, not steady load. |
| Prison cell | The prison cell after its opening cutscenes, player standing. | Steady state over a fixed window after the cutscenes. | Ray-traced indirect light at full load: GPU and renderer CPU are both near the limit. |
| House | Free roam at the house and dock, the first free-roam spot after the boat mission. | Steady state while standing, then every frame of a short walk. | Open world: streaming while moving, long-session issues (black world). |

The goal for every scene is the same: every frame at or under 33.3 ms (the title's own 30 fps frame interval).

Tools: `tools/play.sh` (your own play session), `tools/frec/frames.py` (per-frame ranking from the flight recorder),
`docs/tools.md` (how to arm the recorder and read its output).
