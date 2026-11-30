# Windows 10 port, phase 0: can umem's model work on a Windows Vulkan driver?

Fork-only (the target system stays Linux + RADV; see the README). Probe: `win/probe` (`cargo build --release`,
then `target\release\win-probe.exe [all|alias|bind|mesh]`). Raw output: `phase0-run-2026-11-30.txt`.

Machine: Windows 10 Pro 19045, Ryzen 7 7800X3D, 31 GB RAM, AMD RX 6800 XT (RDNA2, 16 GB, SAM/ReBAR on),
AMD proprietary driver 26.11.2 (Vulkan 1.4.315). One run of each test on 2026-11-30.

## What blocks a plain port

VKtory has three Linux-only parts: umem (title memory = amdgpu BOs mapped `MAP_FIXED` at the title's addresses
through dma-buf, plus sparse windows at `title address + bias`), vkback running as a Wine unixlib, and the xcb
present. The driver here has **no `VK_EXT_map_memory_placed`**, so VRAM cannot be mapped at a chosen CPU
address. Phase 0 asks whether the model still works the other way round: the title's pages stay Windows memory
(sections, as the HLE maps them with placeholders), and Vulkan imports them (`VK_EXT_external_memory_host`) and
binds them into the sparse window.

## Results

### 1. Title memory as imported sections in a sparse window: works (10/10)

- A pagefile-backed section mapped at two addresses (`VirtualAlloc2` placeholder + `MapViewOfFile3`, views A
  and B) is accepted as a `HOST_ALLOCATION` host pointer (memory types 1/3/5/7…, all system RAM, heap 0).
  `HOST_MAPPED_FOREIGN_MEMORY` is accepted too (uncached types only).
- A **128 GiB** sparse buffer (the title window, 2^37) is made; alignment 64 KiB; it accepts device-local,
  host-visible and ReBAR types. Its device address was `0x3_0020_0000` (the bias is whatever the driver gives;
  capture/replay is not needed).
- View A imported as device memory and bound at two window offsets: a GPU fill is seen through both CPU views; a
  CPU write through view B is read by the GPU through the other binding; **a compute shader reading and writing by
  device address** (as translated shaders read title memory) works across the two bindings.
- Plain VRAM (device-local, no CPU mapping) binds into the same window: the route for the title's GPU-only pages
  (attribute 0x801).
- View B imported a second time (the same pages, two imports) also works.
- **Caveat:** `vkGetPhysicalDeviceExternalBufferProperties` reports *no* import support for a sparse buffer with
  host-pointer handle types. It works, but it is outside what the driver promises; a driver update could break it.
  Not checked under the validation layer (no SDK installed).
- Host-visible VRAM maps at `0x164_0c37_0000` (above 2^37 and 2^40): handing the title driver-chosen VRAM
  addresses is not an option; CPU-visible title pages live in system RAM on Windows.

### 2. `vkQueueBindSparse` cost: usable, but never wait on the CPU

| per call (1000 calls) | VRAM | imported RAM |
|---|---|---|
| 1 × 64 KiB page, fence waited (umem's synchronous way) | mean 0.56 ms, p50 0.81 | 0.14 ms |
| 1 × 64 KiB page unbound, waited | 0.11 ms | 0.23 ms |
| 1 × 64 KiB page, not waited (the call alone) | mean 23 us, p50 13 | 34 us |
| 64 / 1024 scattered pages in one call, per page | 21-41 us / 38-83 us | 45-51 us / 41 us |
| one contiguous 64 MiB range | 0.97 ms | 2.1 ms |

- Granularity is **64 KiB** (RADV takes 4 KiB). Not a blocker: every title page remap is a 64 KiB pool page
  (`docs/learnings/title-waits.md`, "Binds in the stream-in").
- Cost goes with the number of separate ranges, not bytes (a contiguous 64 MiB range costs about as much as 25-50
  scattered pages). The ~40 us per range is in the range RADV pays in game (`docs/learnings/streaming.md`: ~40 us
  per bind), so merging adjacent binds (streaming item (c)) matters equally here.
- The expensive part is the CPU fence wait (~0.1-0.8 ms each). On Windows, bind ordering must go through
  semaphores on the queue, not `bind_wait`-style CPU waits.

### 3. Wave sizes: no blocker (3/3)

- This driver allows a required subgroup size on compute only. Measured on the card (each lane writes
  `SubgroupSize` and a subgroup sum of 1): compute with a required 32 or 64 really runs 32 or 64 lanes together.
  `VK_KHR_pipeline_executable_properties` misreports it (says 64 for a required 32): do not trust that field.
- Mesh shaders (32, 64, 128-lane groups) run as **wave64** without a required size, which is what vkback forces
  on RADV. On Windows, `pipejob.rs` `stage_size` must simply not pass a required size for mesh/task stages.

## Verdict

Phase 0 passes: umem's model (title memory reachable by the GPU at `title address + constant`, the same pages at
several addresses, GPU-only pages in VRAM) can be rebuilt on Windows with sections + host-pointer import + sparse
binds. Main costs compared with Linux: CPU-visible title pages (incl. the ~3 GB write-combined heaps that umem puts
in VRAM) are in system RAM over PCIe, and the sparse import path is outside the driver's stated support.

## Still to measure before phase 1

1. Shader read speed through imported system RAM vs VRAM in the window (umem's `sparse_speed` table on this card),
   to size what the write-combined heaps in RAM cost.
2. Behaviour at scale: ~10 GB of imported title memory, ~600k pool views per run (pinned-memory limits, import
   time per 64 KiB vs per 4 MiB chunk).
3. Sparse binds ordered against submissions with semaphores (no CPU wait), on a second queue.
4. One run under the Khronos validation layer (needs the Vulkan SDK) to list what is formally invalid.
