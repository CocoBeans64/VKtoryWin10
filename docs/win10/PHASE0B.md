# Windows 10 port, phase 0b: test plan

Phase 0 (PHASE0.md) showed that umem's model can be rebuilt on the Windows AMD driver: title pages stay Windows
sections, Vulkan imports them and sparse-binds them into the title window. Phase 0b measures what that costs at
the game's scale before any port code is written. Same probe (`win/probe`), same machine, new subcommands.

| # | Question | Test | Pass / what decides |
|---|---|---|---|
| 4 | What does it cost the GPU to read title memory from system RAM instead of VRAM? | `speed`: compute shaders read 256 MiB through the window, by device address: coalesced stream (GB/s) and 65,536 random pointer chains over 64-byte lines (time per step). Backings: VRAM, ReBAR VRAM, imported section in each importable RAM type (cached / uncached), plus a plain non-sparse VRAM buffer as baseline. Timestamps on the GPU, best of 5. | Informational. Compared with umem's RADV table (VRAM 313 GB/s / 13.9 us, GTT cached 26 GB/s / 634 us). Decides where the ~3 GB write-combined heaps must go on Windows (RAM as is, or a VRAM copy kept in sync). |
| 5 | Can binds be ordered against GPU work without CPU waits? | `order`: 2,000 remaps of one window address, each a bind on a second queue that signals a timeline semaphore, then a copy on the main queue that waits on it and reads the page; no CPU wait until the end. Each page holds a distinct value. Same loop with a CPU wait per bind for comparison. | Every copy reads the page bound just before it (2,000/2,000). Cost per remap with semaphores well below the CPU-waited one; target < 50 us (RADV's in-game cost per bind is ~40 us). |
| 6 | Does it hold at the game's size? | `scale`: import `PROBE_SCALE_GB` (default 8, capped at free RAM minus 6 GB) as 4 MiB chunks of 64 MiB sections (umem's pool chunk); bind all of it; then 100,000 64 KiB view/unview operations in batches of 256, ordered by a timeline semaphore. Also the cost of a 64 KiB import. | No import or bind failure up to the target size. Reports import time per chunk, bind time for the whole set, and the churn rate projected to a boat run (~630k views + ~490k unviews, docs/learnings/title-waits.md). |
| 7 | What is formally invalid in this route? | One run of `all` under the Khronos validation layer. | Needs the Vulkan SDK (not installed; a download, on the user's OK). Lists each VUID hit; decides how far outside the spec the port sits. |

Results go to `PHASE0B-results.md` with the raw output next to it.
