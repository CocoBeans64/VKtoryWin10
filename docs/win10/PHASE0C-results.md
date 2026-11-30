# Windows 10 port, phase 0c: results

Plan: PHASE0C.md. Probe: `win-probe table` (3 passed, 0 failed). Raw output: `phase0c-run-2026-11-30.txt`; the
numbers below are from two runs that agree within a few percent. Same machine as phases 0 and 0b.

## 8. Inside the spec

`vkGetPhysicalDeviceExternalBufferProperties` for a **plain** buffer (no sparse flags) with `HOST_ALLOCATION`:
`IMPORTABLE`. Unlike the sparse window (test 7, `VUID-VkBufferCreateInfo-pNext-00920`), this route is supported as
the driver states it.

## 9. Shader cost of the lookup

Test 4's shaders through the table (one dependent 8-byte load per access), 256 MiB of title range:

| backing | stream GB/s | chase us/step |
|---|---|---|
| flat VRAM buffer, no table (reference, same run) | 805.3-805.8 | 8.29-8.30 |
| table, VRAM chunks, pages in order | 794.9-797.3 | 8.34-8.37 |
| table, VRAM chunks, pages at random | 782.6-784.5 | 8.46-8.56 |
| table, imported RAM chunks, in order | 28.8 | 466-472 |
| table, imported RAM chunks, at random | 28.8 | 462-464 |

- The lookup costs **1-3 %** on VRAM (stream and random chase alike) and nothing measurable on RAM. The table
  entry is one per 64 KiB page, so neighbouring accesses share it and it stays in cache.
- These are synthetic access patterns. Translated ray-tracing walkers that jump between pages at every step are the
  worst case. The random chase is close to that (every step lands on a random page) and still costs ~3 %.

## 10. Remaps as in-stream entry writes

One title page re-pointed 2,000 times by `vkCmdUpdateBuffer` of its entry (WAR and RAW barriers around it), each
followed by a shader that reads the page through the table; no semaphore, no CPU wait until the end:

| variant | right | per remap |
|---|---|---|
| one command buffer recorded and submitted per remap | 2000/2000 | 138-162 us (the submission dominates) |
| all 2,000 inside one command buffer | 2000/2000 | **2.5 us** (entry write + barrier + read) |

- Ordering comes from queue order and barriers, which the spec guarantees for commands; nothing depends on driver
  behaviour around sparse binds.
- 99,840 entry writes at random pages, 256 per submission: **0.16 us per write**, record + submit + GPU. Projected
  for a boat run (~1.12M view/unview ops): **~0.2 s**, against ~190 s with sparse binds on this driver and ~37 s of
  `vkQueueBindSparse` on RADV.
- A submission on this driver costs ~130-160 us: remaps must ride in the command buffers vkback already submits,
  never in their own.

## Verdict

**The software page table is the route for the Windows port.** It is inside the driver's stated support, it costs
shaders 1-3 % on VRAM, and remaps become almost free and correctly ordered. It also gives the VRAM replica of the
write-combined heaps (PHASE0B-results.md, test 4) a natural home: the table entry of a page the GPU reads often
points at a VRAM copy instead of the imported RAM page.

## What the port has to do with it (input for phase 1)

- **Translator** (`crates/victory-shader`, the lowering of title addresses, today `title address + bias` through the
  flat window): emit the table lookup instead. Accesses that may cross a 64 KiB page (unaligned wide loads,
  structured loads) need a split. Fork-only, behind its own build switch, so the RADV path stays as it is.
- **umem on Windows**: sections stay the title's pages; each 4 MiB chunk is imported once into a plain buffer;
  `pool_view` / `unview` become table entry writes queued into vkback's next command buffer; GPU-only pages are VRAM
  chunks; no sparse window, no bind queue.
- **Release**: a chunk is freed only after the last submission whose table pointed at it has finished (umem's open
  problem on Linux too).
- **Next measurements**, on the real thing rather than the probe: the shader lookup inside translated title
  shaders (instruction count and GPU time of the prison cell programs), and the copy cost of keeping VRAM replicas
  of the write-combined heaps in sync.
