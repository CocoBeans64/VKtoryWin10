# Windows 10 port, phase 0c: a software page table instead of sparse remaps

Phase 0b (PHASE0B-results.md): on the AMD Windows driver a sparse bind takes effect when the CPU call runs, so a
correct remap needs a semaphore that blocks the CPU (~150 us each, ~190 s per boat run against ~37 s on RADV).
Phase 0c measures the route that keeps the driver out of remaps.

## The route

- Title pages stay Windows sections; each 4 MiB chunk is imported once into its own **plain buffer** (not sparse),
  with a device address. GPU-only pages are plain VRAM chunks the same way. A VRAM replica of a write-combined page
  is just another chunk.
- A **page table** in VRAM (ReBAR, so the CPU can also write it) holds, for each 64 KiB title page, the device
  address of the chunk page behind it (0 = unmapped). Title window 2^37 / 64 KiB = 2M entries x 8 B = 16 MiB.
- A shader reading title address `a` loads `table[a >> 16]` and reads at `entry + (a & 0xffff)`: one extra
  dependent load per access, the same entry for 4,096 neighbouring 16-byte loads.
- A **remap is a write of one table entry inside the command stream** (`vkCmdUpdateBuffer` plus a barrier), so it
  is ordered with GPU work by queue order, as the spec guarantees for commands; no bind call, no semaphore, no CPU
  wait.

## Tests (probe subcommand `table`)

| # | Question | Test | Decides |
|---|---|---|---|
| 8 | Does the driver officially support importing host memory into a *plain* buffer? | `vkGetPhysicalDeviceExternalBufferProperties` without sparse flags | Whether this route is inside the spec (the sparse one is not, test 7). |
| 9 | What does the lookup cost in shaders? | Test 4's stream and chase through the table, 256 MiB title range mapped to chunk pages contiguously and at random, for VRAM and imported RAM chunks; the same shaders without a table on a plain VRAM buffer as reference, same run. | The per-access price of the route against the flat window. |
| 10 | Are in-stream remaps right, and what do they cost? | 2,000 remaps of one title page, each a `vkCmdUpdateBuffer` of its entry, a barrier and a shader that reads the page through the table; all submitted without semaphores or waits. Then 100,000 entry writes in batches of 256. | 2000/2000 right; cost per remap against ~150 us (sparse, phase 0b) and ~40 us (RADV). |
