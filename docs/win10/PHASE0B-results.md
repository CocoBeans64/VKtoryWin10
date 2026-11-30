# Windows 10 port, phase 0b: results

Plan: PHASE0B.md. Raw output: `phase0b-run-2026-11-30.txt` (`PROBE_SCALE_GB=8 win-probe all`, 18 passed, 2 failed;
the two failures are findings, see test 5). Same machine as phase 0 (RX 6800 XT, AMD 26.11.2, Windows 10 19045).
Single runs unless noted; numbers moved by 10-30 % between runs, so read them as orders of magnitude.

## 4. Shader read speed through the window

| backing | stream GB/s | chase us/step |
|---|---|---|
| VRAM, plain buffer (baseline) | 804.5 | 8.30 |
| VRAM in the sparse window | 804.5 | 8.30 |
| ReBAR VRAM in the window | 804.4 | 8.29 |
| imported section, uncached (type 1) | 28.8 | 469 |
| imported section, cached (type 3) | 28.8 | 471 |

- The sparse window costs nothing (same as the plain buffer). The VRAM stream figure is above the card's 512 GB/s
  because part of the 256 MiB region sits in the 128 MB Infinity Cache; compare backings, not absolutes.
- Imported system RAM: **28x less bandwidth and 57x the latency of VRAM** (PCIe 4.0 x16), cached or not. Close
  to RADV's GTT figures (26.3 GB/s / 634 us), so the CPU-side pages cost the same as GTT on Linux.
- Consequence: on Linux umem keeps the ~3 GB write-combined heaps in VRAM (-6 ms GPU a present). On Windows that
  is impossible at the title's addresses, so those heaps need a **VRAM replica** the GPU reads, kept in sync with
  the RAM pages the CPU writes (the ROADMAP's planned "GTT master plus VRAM replica", mandatory here).

## 5. Ordering binds against GPU work

2,000 remaps of one window address, each followed by a copy that reads the page:

| variant | right | per remap |
|---|---|---|
| bind on a 2nd queue, timeline semaphore bind -> copy -> next bind | **9/2000** | 143 us |
| bind on the main queue, same semaphores | 2000/2000 | 154 us |
| main queue, no semaphore (queue order only) | **6/2000** | 38 us |
| CPU fence wait after each bind and copy (umem today) | 2000/2000 | 155 us |

- **This driver applies a sparse bind when the CPU call runs, not in queue order.** Without a semaphore, each copy
  reads the page of the *next* remap. On the second queue the bind does not wait for its semaphore either (copies
  read pages of later remaps). Only the main queue with semaphores is right, and then `vkQueueBindSparse` blocks
  the CPU until the wait is met (293 of 307 ms are spent inside the calls): it is a CPU wait in disguise.
- So every correct remap costs ~150 us of a CPU thread when it has to follow GPU work. RADV pays ~40 us per bind,
  asynchronously.

## 6. At the game's size

- **Import:** 8 GiB as 2,048 chunks of 4 MiB: no failure, 1.8 ms per chunk (3.7 s in all, plus 1.3 s for the OS
  to back the pages); `maxMemoryAllocationCount` is unlimited. 64 MiB chunks work the same. A 64 KiB import costs
  160 us, so import per chunk, never per page. Freeing all of it: 3.3 s.
- **Binding all of it** as 4 MiB ranges: 0.3-0.6 s.
- **Churn** (64 KiB pages shown and hidden in batches of 256, each variant on a fresh window):

| variant | us per op |
|---|---|
| A: 4 GiB area, memory in order, binds only (like test 2) | 45 |
| B: + memory pages at random | 42 |
| C: + slots at random over 16 GiB, pages left bound | 153 |
| D: + each batch hidden again (null binds) | 56 |
| E: D + timeline semaphore on every call (the order the game needs) | **168** |
| F: D, hidden by a dummy page instead of null | 60 |
| G: F + semaphores | 150 |

- Cost grows with the number of scattered pages bound at the same time (C vs D) and triples with semaphores
  (E vs D). Allocation count and bytes imported do not matter (128 or 2,048 chunks, 1 or 8 GiB: same ~330 us in
  the first, non-isolated run).
- Projected for a boat run (~630k views + ~490k unviews): **~190 s of bind work the game's way**, against ~37 s of
  `vkQueueBindSparse` on RADV. Streaming frames are already the worst ones on Linux (present waits up to ~200 ms
  on remaps).

## Verdict

The sparse-window route is **correct but too slow for streaming on this driver**: ~5x RADV's bind work, and
synchronous on the CPU. Phase 0's memory model is not the problem; remaps through `vkQueueBindSparse` are.

## Proposal for phase 0c: remaps without the driver

Before phase 1, measure the alternative that takes the driver out of remaps: a **software page table** for title
addresses (close to the t254 directory VKtory had before its flat address model, docs/learnings/flatimpl.md).

- Each 4 MiB chunk is imported once into a plain (non-sparse) buffer with its own device address.
- A GPU-visible table maps each 64 KiB title page to the device address of the chunk page behind it.
- A remap is a CPU write of one table entry (nanoseconds, no driver call); ordering against GPU work comes from
  the submission that follows, as for any other data the title writes.
- Shaders pay one extra dependent load per by-address access (the table entry, mostly cached).

Tests: (a) the stream and chase shaders of test 4 through the table, against the flat window; (b) remap
correctness with table writes between submissions, no semaphore. Then a choice between the two routes.

## 7. Under the Khronos validation layer

Vulkan SDK 1.4.363.1, `VK_INSTANCE_LAYERS=VK_LAYER_KHRONOS_validation`, all six tests (`PROBE_SCALE_GB=1`); raw
output `phase0-validation-run-2026-11-30.txt`. Same results as without the layer (18 passed, the same 2 failures).

- **One rule broken, and only one:** `VUID-VkBufferCreateInfo-pNext-00920`, once per sparse window created: the
  window declares `HOST_ALLOCATION` in `VkExternalMemoryBufferCreateInfo`, which
  `vkGetPhysicalDeviceExternalBufferProperties` does not report for a sparse buffer. This is the caveat already
  noted in phase 0. Nothing fires on the imports, on sparse binds of imported memory, on the device-address
  shaders or on the mesh pipelines.
- Test 5 again with synchronization validation (`VK_KHRONOS_VALIDATION_VALIDATE_SYNC=1`, raw output
  `phase0-validation-sync-order.txt`): no report at all. Synchronization validation does not follow sparse binds, so
  it cannot judge the ordering variants. By the spec, sparse binds are not ordered by queue submission order alone,
  so the no-semaphore failure is our misuse, not the driver's. The second-queue variant (bind waits on a timeline
  value that the previous copy signals) is valid usage as far as we read the spec; the driver still binds early.
  That looks like a driver bug, worth a minimal repro for AMD, but the port must not rely on either path.
