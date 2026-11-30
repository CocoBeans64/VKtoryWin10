# Windows 10 port, phase 1: plan

Fork-only (CocoBeans64/VKtoryWin10). Inputs: PHASE0.md, PHASE0B-results.md, PHASE0C-results.md. Machine: Windows 10
19045, Ryzen 7 7800X3D, 31 GB, RX 6800 XT, AMD 26.11.2. Every game run happens on the user's go.

## Goal and milestones

| Milestone | Means | Gate |
|---|---|---|
| **M1: it runs** | victory.exe on Windows with vkback in process, umem on Windows memory, presenting to the title's window | Menus, then the boat and prison cell scenes (docs/SCENES.md) render; 10 minutes without device loss or crash; picture judged by the user against the Linux reference description |
| **M2: remaps off the driver** | Software page table for by-address shader accesses; remaps written into the stream | Remap cost per boat run < 5 s of CPU (phase 0c projects ~0.2 s); the same scenes render the same as M1 |
| **M3: the frame budget** | VRAM replicas of the write-combined heaps, then the same perf work as the ROADMAP | fps against the Linux reference (22-23 fps on an RX 9070 XT) and against VIctory's D3D12 path on this PC (Belobug fork: 16-19 fps) |

## What phase 0 decided, and what it left open

Decided:
- Title pages are **Windows sections** (pagefile-backed), mapped at title addresses through placeholders
  (`MapViewOfFile3`), as the HLE already does without umem. Each 4 MiB chunk is imported once
  (`VK_EXT_external_memory_host`, `HOST_ALLOCATION`); never per page (160 us per 64 KiB import).
- **No CPU-visible VRAM at title addresses** (no `VK_EXT_map_memory_placed`; driver mappings land above 2^40).
  CPU-visible title memory is RAM (28.8 GB/s, 470 us latency for the GPU). GPU-only pages (attribute 0x801) are VRAM.
- **Sparse binds only on the main queue, ordered by timeline semaphores, batched.** Without a semaphore, or on a
  second queue, the driver binds too early (test 5). A correct bind call blocks the CPU (~150 us + ~50 us per page).
- **By-address shader accesses can go through a software page table**: in spec, 1-3 % on VRAM, remaps ~free and
  ordered by the stream (phase 0c).
- Compute keeps its required wave sizes; mesh/task stages must not ask for one on this driver (they run wave64 anyway).

Open (decision D1, taken on M1's measurements):
- **Buffer views over title memory.** The title's own descriptors (buffer views, root views), vertex/index ranges,
  indirect arguments, copies and texture fills all need a *contiguous* GPU range: vkback turns them into ranges of
  the sparse title window (`descjob.rs` `locate_span`, `fill.rs`, `texback.rs`, `lib.rs` copies and indirect counts,
  `landing.rs`). The page table alone does not serve them. Three ways, picked by how many remaps touch pages that
  such ranges reference:
  1. keep the window for them, with its binds applied lazily in batches (cheap if few remapped pages are reached
     this way);
  2. translate view accesses through the table too (typed buffer loads then need format decoding in the shader:
     large translator work);
  3. copy the remapped part of a range into a contiguous scratch buffer at use (the old copies path; bounded cost
     if rare).

## Work packages

Sizes: S < 2 days, M < 1 week, L > 1 week of focused work.

### WP1. Build on Windows (M)
- `greenfield` (vkback, umem, frame, vicrec) builds for `x86_64-pc-windows-msvc` natively (no cargo-xwin needed
  on Windows). Linux-only code goes behind `cfg(unix)` / `cfg(windows)` at module level, not inside hot paths:
  - `umem/src/lib.rs`, `mapping.rs` (dma-buf, `mmap`): replaced by WP3's backend.
  - `vkback/src/present.rs`, `present/xcb.rs`: replaced by WP4.
  - `vkback/src/live.rs` (`dlopen`, `clock_gettime`), `frec.rs`, `umem/src/timeline.rs`: clocks via
    `QueryPerformanceCounter` / `QueryThreadCycleTime`; the `dlopen` replaced by what it loads on Windows.
  - `vkback/src/lat.rs` (`/proc/pressure`, `/proc/vmstat`, `RUSAGE_THREAD`), `selfread.rs`: Windows counters where
    one exists (`GetProcessMemoryInfo`, `GetThreadTimes`), otherwise the field logged as "n/a" (rule 5, no silent
    zero).
  - `vkback/src/hotkey.rs` (`localtime_r`): `GetLocalTime`.
- New crate `greenfield/win/vkback-win` (cdylib `vkback_win.dll`): the same entry table as
  `greenfield/wine/vkback-unix` (codes.rs `OP_*`, one `Call` block), exported as `vkback_funcs`.
- dxil-spirv / dxil-probe built with CMake + MSVC; `translate-dir`, `rect-gs`, `vk-store` as Windows binaries.
- `tools/win/build.ps1` (+ `vktory-win.conf`) builds everything into one folder.
- **Done when:** it builds; `cargo test` of vkback lib, umem (non-GPU), frame, victory-shader, victory-formats pass.

**Status (2026-11-30): done.** dxil-probe too: `tools/win/build-dxil-probe.ps1` clones dxil-spirv at the pinned
commit (b540c8a), builds it with Visual Studio's CMake and MSVC, and installs `dxil-probe.exe` +
`dxil-spirv-c-shared.dll` in `$VKTORY_DATA\vkback`. Smoke test: a cs_6_6 shader with heap-indexed UAV, texture and
sampler and a wave op (Vulkan SDK dxc) converts with `"status":"ok"` and `spirv-val` passes.
- Built natively on Windows (no cargo-xwin): `victory.exe` (profile diag, `diagnostics`), `vkback_unix.dll`,
  `vk-store.exe`, `translate-dir.exe`, `rect-gs.exe`, all by `tools/win/build.ps1` into `VKTORY_BIN`
  (config `vktory-win.ps1`, template `tools/win/vktory-win.example.ps1`).
- **Changed from the plan:** no new `vkback-win` crate. `greenfield/wine/vkback-unix` builds as a Windows DLL too
  (one source for the entry table); its only Linux-only entries (`OP_CREATE_BO`, `OP_MAP_FD`, `OP_CLOSE_FD`, raw
  amdgpu test calls) return ENOSYS there, and `__wine_unix_call_funcs` is exported (checked in the DLL's export
  table).
- OS layers: `umem/src/os.rs` (mappings, reservations, protection, read views, clock, strict-mode kill; on
  Windows `Memory::new` refuses to start until WP3), `vkback/src/sys.rs` (clocks, thread CPU time and counters,
  local time, fault-safe self reads, RenderDoc, pid liveness, data/cache/temp folders), `vicrec/src/fileat.rs`
  (positional reads). `vkback/src/present/window.rs` puts X11 (Linux) and the title's HWND (Windows) behind one
  type, which is most of WP4's code; it has not run yet.
- Fixed on the way: two places decided a process was gone when `/proc/<pid>` was missing, which on Windows would
  have deleted the files of running processes (`pipejob.rs` cache temps, `shader/tools.rs` scratch folders).
- Linux-only by nature and gated: capture restore (`vicrec` `AnonMmap`, `restore`, `vicrec-restore`), the
  PSI / vmstat stall line (says "n/a on Windows"), per-thread fault counters (-1 on Windows), the shader tool
  tests that fake tools with `/bin/sh` scripts.
- Tests on Windows: umem 15, frame 10, vkback 132 (2 ignored), victory-core 13, victory-formats 49, xtask 6 pass;
  victory-shader 296 pass, 43 fail, all of them on-card D3D12 tests that need SM 6.6 (the test executables do not
  load the Agility SDK; known on this PC, not a regression). Asset policy: ok.
- `probe.cpp` builds with MSVC (`_exit` from `<process.h>`).

### WP2. The bridge in process (S)
- `crates/victory-hle/src/modules/umem.rs` `load()` and `crates/victory-gpu/src/vklive.rs` `load()` get a Windows
  branch (`VICTORY_VKBACK_DLL`): `LoadLibraryW`, `GetProcAddress("vkback_funcs")`, and a local dispatcher with
  ntdll's dispatcher signature (`fn(funcs, op, args) -> status`) that indexes the table. `unixgate::dispatch` and
  every caller stay as they are.
- The Wine-only detail: the unixgate comment's forced-unwind problem does not exist natively, but `close()` stays
  (threads must still be out of the DLL at exit).
- **Done when:** a small test exe (as `umem-pe/umem-test.exe`) calls `OP_HELLO`, `OP_INIT`, `OP_COMMIT`,
  `OP_LOCATE` through the DLL.

**Status (2026-11-30): done.**
- `crates/victory-gpu/src/unixgate.rs` `load()` is the one loader for both callers (`umem.rs`, `vklive.rs`, whose
  copies of the Wine loading code are gone). Under Wine (ntdll exports `wine_get_version`) nothing changes: the
  .so through `MemoryWineLoadUnixLibByName` and ntdll's dispatcher. Natively, `VICTORY_UMEM_SO` names the DLL
  (default `vkback_unix.dll` next to `victory.exe`), `LoadLibraryW` loads it, and `unixgate::in_process` is the
  dispatcher: it bounds the code by the DLL's exported `vkback_entry_count` (a code past it returns
  `STATUS_INVALID_PARAMETER`, as Wine does) and calls the table entry.
- `vklive.rs` `send_window`: natively the HWND goes where the X window goes under Wine (`OP_LIVE_WINDOW` a0), for
  `present/window.rs`.
- Test `unixgate::tests::the_dll_answers_in_process` (ignored by default; `VICTORY_UMEM_SO=<dll> cargo test -p
  victory-gpu --features diagnostics the_dll_answers_in_process -- --ignored`), passes: `OP_HELLO` answers with
  this process's and this thread's ids (the call ran in process), a code past the table is refused, `OP_INIT`
  fails and `OP_LAST_ERROR` names WP3 (umem has no Windows backend yet), a second load gives the same table.
  `OP_COMMIT` / `OP_LOCATE` wait for WP3.

### WP3. umem on Windows (L)
Same `umem::Memory` API, a Windows backend:
- **Pools** (`create_pool` / `pool_view` / `unview` / `pool_release`): one pagefile-backed section per pool
  (`SEC_RESERVE`, committed per chunk), a private master view per chunk for the import, chunk imported once into
  device memory on first use. `pool_view(at)` = `MapViewOfFile3(..., MEM_REPLACE_PLACEHOLDER)` at the title address
  for the CPU + a sparse bind for the GPU (until M2 replaces it). `unview` = unmap preserving the placeholder +
  null bind.
- **Commits** (`commit` / `commit_attr`): a section of their own, same scheme. Kinds asking for CPU-visible VRAM
  (write-combined heaps, ~3 GB) get RAM, counted and logged once as "VRAM asked, RAM given" until WP8.
- **GPU-only views** (`POOL_VIEW_GPU_ONLY`, 0x801): VRAM chunks, GPU bind only.
- **Binds**: main queue, batched per vkback flush (`binds.rs` already batches), one timeline semaphore per flush
  ordering it before the next submission; no second queue.
- **HLE side** (`crates/victory-hle/src/modules/xmem.rs`): on Linux the placeholder is replaced by a private
  `PAGE_NOACCESS` commit that umem's `mmap` covers; on Windows umem maps the section into the placeholder itself, so
  that step is skipped (Windows branch at the one call site).
- `cpu_read_ok` (`OP_CPU_READ_SLOW`): always fast on Windows (no CPU-visible VRAM).
- **Done when:** umem's `tests/gpu.rs` round trips (per kind, views, re-point, unview, decommit, pools, spill)
  pass on Windows; the probe's numbers are reproduced through the umem API.

**WP3 design, from reading umem and a placeholder experiment on this PC (2026-11-30):**
- What differs from Linux: `mmap(MAP_FIXED)` replaces any sub-range of an existing mapping atomically, and umem
  relies on it (a view re-points part of an older one; `map_none` punches a hole). A Windows view is all or
  nothing (`UnmapViewOfFile2` takes the whole view) and goes only into a placeholder of exactly its size.
- Measured here: placeholders and views work at **4 KiB** granularity and 4 KiB section offsets (no 64 KiB rule
  for views into placeholders); `VirtualQuery` reports every placeholder and every view as its own region (base =
  allocation base); coalescing needs exactly whole placeholders and works across two reservations;
  `VirtualProtect` works on part of a view.
- So `os.rs` on Windows keeps a registry of the views it made. Mapping `[at, at+len)` unmaps every view that
  overlaps it (keeping placeholders), coalesces the placeholders of the span, splits out exact placeholders for the
  left rest, the new piece and the right rest, and maps them (the rests as they were). `map_none` does the same
  without the new piece. One lock serialises these (Wine's `virtual_mutex` did the same under Linux). The rests are
  unmapped for a moment: a title thread touching them then faults; the HLE's fault handler must wait for the
  remap (`os::remapping(addr)`), as it does for its own section views.
- A chunk's backing (`os::Backing`, an fd on Linux) is a pagefile-backed section plus a master view; the master
  view is imported into Vulkan (`HOST_ALLOCATION`) and gives `read_backing` and the stray-write check their bytes
  without a temporary mapping.
- Every kind is imported RAM for now (no CPU-visible VRAM at title addresses); a VRAM request is counted and logged
  once. GPU-only VRAM chunks and VRAM replicas are WP7.
- Binds: on the same `VkQueue` as vkback (test 5: a bind on another queue ignores its wait). The queue's lock moves
  into umem (`umem::queue_lock`), taken by vkback's submissions and by umem's bind sender on Windows.

**Status (2026-11-30): umem's backend done; the HLE side (WP3b) is left.**
- `greenfield/umem/src/os_windows.rs` (view registry, placeholders, sections), Windows `make_chunk` (import of the
  master view), one device setup for both systems, binds on the renderer's queue under `umem::queue_lock`.
- Found on the way: AMD's driver crashes (null read in `amdvlk64.dll`) when a sparse buffer asks for an opaque
  capture address, so on Windows every window has its own address (nothing needed one bias: a GPU range stops at
  its window's end, `committed_from`). A view's protection can never go above the one it was mapped with, so views
  are mapped read-write and then protected.
- Tests on Windows: umem lib 17, `tests/gpu.rs` 12/12, `tests/sparse_mode.rs` 14/14 (1 ignored by design: the
  ordering tests run on the shared queue with semaphores); the in-process DLL test runs `OP_INIT`, `OP_COMMIT`,
  `OP_LOCATE` (WP2's done-when).
**WP3b status (2026-11-30): done.**
- `umem::enabled()` (victory-hle) is on natively when `vkback_unix.dll` is there (`unixgate::native_library_present`:
  `VICTORY_UMEM_SO` or next to `victory.exe`); no new switch.
- `XMemVirtualAlloc`: natively a range umem is to back is reserved as a placeholder; `native_umem_range` lets umem
  map it (`commit_range`), or makes it the plain private commit the title asked for when umem does not take it
  (CPU-only attributes, too small, over its limits). `commit_whole` is on natively too, so a later commit of the
  title's inside such a range only sets its protection (no OS commit over a view), and a decommit zeroes as under
  Wine. `title_virtual_free`: before releasing a range umem backed, its placeholders (one per view umem had) are
  joined, so the release frees the whole reservation.
- `show_pool` / `hide`: natively no private commit, no `VirtualProtect`; umem maps into and unmaps back to the
  placeholder.
- The pool window is reserved as a placeholder natively.
- The fault handler needed nothing new: xmem's re-points run inside `title_memory_remapping`, and a fault in the gap
  (natively, the moment umem's emulation has a view's rest unmapped) waits for the change and runs again
  (`watch.rs` `came_back`), as under Wine.
- Tests, natively: `umem_backs_gpu_allocations` (now runs natively with `UMEM_TEST_SO=<dll>`): three GPU
  allocations backed by umem, the CPU-only one a private commit, writes read back, releases leave free address space.
  `a_title_thread_goes_on_using_the_rest_of_a_view` with `VICTORY_UMEM_SO=<dll>`: 200 rounds of re-pointing pages
  of a view while a thread keeps using its first page, through umem's pool (asserted), no fault, no stale value.
  The whole victory-hle suite: 167 pass without umem; with umem on for every test, 164 pass and 3 fail, all three
  assuming umem off (two check Windows write watching, which umem's memory has not and nothing reads: ROADMAP "Slim
  victory-gpu"; one checks the page order of section-backed pages), the same under Wine with umem.

- **WP3b, the HLE side (`crates/victory-hle/src/modules/xmem.rs`, `umem.rs`) — what was planned:**
  - `show_pool` / `hide`: under Wine the placeholder becomes a private `PAGE_NOACCESS` commit that umem's mmap
    covers, then `VirtualProtect`; natively umem maps its view into the placeholder itself, so both steps go
    (and `hide` must not split an exact placeholder and call it a failure).
  - `XMemVirtualAlloc` + `umem::commit_range`: under Wine, Wine commits the range and umem maps over the commit.
    A private commit cannot take a view natively: the range umem will back must stay a placeholder.
  - The fault handler: an access in the gap of a re-point (`umem::os::remapping`) waits and runs again.
  - Title addresses umem binds must stay below 2^40 (`window()`); natively the HLE's pool window must be
    reserved there too.

### WP4. Present (M)
- `VK_KHR_win32_surface` on the title's HWND (`OP_LIVE_WINDOW` a1 already carries it) instead of the xcb child
  window; swapchain, overlay, downscale and screenshots unchanged.
- FIFO present; no `VK_KHR_present_wait` on this driver (ROADMAP "Pacing on displays without VRR" needs another
  route here).
- **Done when:** the menu shows in the game window.

### WP5. Driver differences (S)
- `vkback/src/pipejob.rs` `stage_size`: no required subgroup size for mesh/task on this driver (measured wave64,
  phase 0 test 3); keep it for compute.
- The shader store and pipeline cache keyed by driver too (AMD proprietary vs RADV).
- Do not trust `VkPipelineExecutablePropertiesKHR::subgroupSize` on this driver (misreports a required 32).
- **Done when:** every pipeline of the shader store compiles on this driver (a `vk-store` pass over the store),
  failures listed.

**WP5 status (2026-11-30): done for wave sizes.** `pipejob.rs` asks for a required subgroup size only on the
stages the device lists in `requiredSubgroupSizeStages` (`SIZED_STAGES`, set in `Dev::from_umem`); elsewhere the
size is left to the driver, counted and warned once (`UNSIZED_STAGES`). RADV: unchanged. AMD Windows: compute keeps
its sizes, mesh/task run wave64 on their own (phase 0, test 3). Not done: a `vk-store` pass compiling the whole store
on this driver (the store is empty until a first run records shaders). Also fixed: `rect-gs` is looked up as
`rect-gs.exe` on Windows (`shader/tools.rs`).

**Run scripts (2026-11-30):** `tools/win/play.ps1` (run folder, the switches `play.sh` sets, BCPack tables check,
autopress until the world, `-RunSecs`, `-Extra`) and `tools/win/store-warm.ps1`. Checked without the game:
both parse, `store-warm.ps1` runs (`vk-store warm` on the empty store, its translator key's database made),
`victory.exe config` resolves. `VICTORY_BCPACK_TABLES` is a new line of the config (a file the user has; not in the
repository).

### M1 runs
Scripts `tools/win/play.ps1` (store warm-up, then the title, run folder with `log.txt` and `vk.log`, as `play.sh`).
On the user's go: menus, boat scene, prison cell, 10 minutes each. Measure with the flight recorder and `VKB_LAT`
(port `greenfield/tools/frec/frames.py` runs as is under Windows Python).

**Run 1 (2026-11-30 20:26, `play.ps1 -RunSecs 120`, run folder `G:\vktory-data\runs\20261130-202625`):**
- Natively, end to end for the first time: umem's device and page pool up (imported RAM; 7.2 GB pool, 2.3 GB
  "VRAM" and 2.3 GB GTT blocks taken, spills 0, errors 0), vkback's renderer up on the RX 6800 XT in process,
  the title's HWND handed over, **title frames presented into the game window** (3840x2160 shrunk to the 2498x1417
  window), 24 draws a frame at the loading stage, shaders translated during the run (empty store), DirectStorage
  files opened.
- ~23 s after start (game state "Game Init", right after `XUserAddAsync` for the offline local user) the title
  read a null pointer (`victory-image-b99f876b…+0xb5a5f8`, read at 0x68); its crash reporter wrote
  `T:\victory-…crash.log` and its upload was blocked (no network). vkback was healthy (its last refusal is the
  gate closing for the ending process).
- Not known yet: whether the crash repeats at the same place, and whether it is native-specific. The title build
  (`b99f876b…`) is unknown to VKtory's table; the Belobug fork reached the world on this PC with the same build
  under D3D12, with the system language French as here.

**Runs 2 and 3 (2026-11-30 20:29, 20:30):** the same crash, same address, every time: deterministic. Run 3 with a
fresh title data dir (`play.ps1` now sets `VICTORY_DATA_DIR` under `VKTORY_DATA`): same crash, so other forks'
profile and saves are not the cause. The faulting function (`0x140B5A5D0`, reached from two different callers) takes
a struct whose first pointer is null and reads `[ptr+0x68]` (a lookup helper: it loads a hash seed
`0x651E95C4D06FBFB1` next). Ruled out so far: the system language (Belobug ran French too), deserialized pipelines
(both forks refuse them alike), umem's pool window (not used yet at that point: `window pages 0`; no umem errors).
Belobug opens the same files in the same order up to `XUserAddAsync` and then translates compute pipelines; VKtory
crashes there. Next: follow the callers (`+0x5bb7cce`, `+0x1dc5cb4`) back to where that pointer is set and which
HLE answer feeds it.

**Crash analysis (dumpbin, 2026-11-30):** both callers reach the fault through `0x140B5A490` (a jump to
`0x140B5A5D0`) with a struct whose first word is `table[i]`: `table = [G+0xC78]`, `i` from `[G+0xC68]` and the byte at
`0x148981EF8`, where `G = [0x148981EF0]`. `G` is written once, lazily, at `0x141DC5A97` as the result of
`0x141ADCC20("lod_lights")`, a lookup by name; the byte is the result of `0x144F28CD0(G+0xC80, count, 0x2A84B4A0)`, a
lookup by hash in it. So the title finds the object `lod_lights` but the sub-entry `0x2A84B4A0` of it has no
pointer. Belobug at the same point (after `core_licenses_data.rpf`) creates dozens of compute pipelines from their
containers; both forks refuse `Deserialize*PipelineStateX` alike (29 calls a run in Belobug). VKtory translates
pipelines lazily, so its log not showing compute translations there proves nothing yet. Next: find who writes
`[obj+0xC78][i]` (the object `0x141ADCC20` returns) and which HLE call precedes it.

**Run 4 (2026-11-30 20:42, `-Extra 'VICTORY_UMEM_POOL=0'`, a diagnostic switch added for it):** the title's physical
pages on sections (no umem pool), the same crash at the same address: umem's pool emulation on Windows is not the
cause. Left native-specific: umem's commits of title GPU memory (`commit_range`), and everything else in the HLE.

**Runs 5 and 6 (2026-11-30 20:47, 20:49):** run 5 without the renderer library at all stops after one present (the
title waits for its GPU), never reaching the crash point: no answer. Run 6 with the renderer but no umem commits and
no umem pool (`VICTORY_UMEM_COMMITS=0`, `VICTORY_UMEM_POOL=0`: all title memory is plain private memory and
sections): **the same crash, same address**. umem's Windows backend is ruled out entirely. What is left: what
VKtory's HLE and renderer answer the title (identical code under Wine), or this title build with VKtory; nothing
points at the native port so far.

**Belobug comparison (2026-11-30):** the HLE modules that log are the same in both forks up to the crash point,
the title prints nothing of its own there, and both forks get as many `Deserialize*PipelineStateX` calls (Belobug
up to 16,384 on 0x1c8 over a run). The table at `[obj+0xC78]` is filled in one loop (`0x14247C5AC`..`0x14247C848`,
records of 0x18 bytes, count at `+0xCFA`): `entry[i] = 0x141D65750(...)`, given shaders taken from the per-stage
tables at `+0xC38`..`+0xC58` and `+0xC88` by bytes of the record. `0x141D65750` builds a program object: a cache
lookup by the shaders' hash (`0x1475D5998` / `0x1475D59A0`), else a new object (`0x141F765A0`) filled with the
shaders. So `lod_lights`'s entry `0x2A84B4A0` is a program the builder returned null for, or that was never
built; likely one of its shaders is missing. Next, cheapest first: (1) run this title build under VKtory on Linux
(dual boot) to see whether the crash is native-specific at all; (2) a debugger with a breakpoint on that store
(`0x14247C833`) to see which record yields null and which shader table entry is empty; (3) report upstream with
these technical identifiers.

**Debugger (cdb, 2026-11-30, `tools/win/debug-lod-lights.ps1`):** a breakpoint on the table filler's call
(`+0x247C823`) logged every build; the null one (idx 0 of the object at `0xd048d6360`, heap addresses repeat run
to run) was traced (`wt`): its root signature's serialization, `D3D12SerializeVersionedRootSignature`
(`victory-gpu` root.rs forwards to the host's `d3d12.dll`), returned **E_INVALIDARG**. Windows 10's in-box D3D12
runtime does not know the directly indexed heap flags (Belobug #168). **Fix:** the Agility SDK, as in Belobug:
`victory.exe` exports `D3D12SDKVersion = 614` and `D3D12SDKPath = .\D3D12\` (apps/victory build.rs, main.rs),
and `play.ps1` puts `D3D12Core.dll` 1.614.1 there (`VKTORY_D3D12CORE`, checked by hash). Only root signatures
go through D3D12 in VKtory.

**Run 7 (20:11):** Game Init passed, then a freeze at frame 16. A non-invasive cdb attach (`cdb -pv`, `~*kn`):
the title spins (`monitorx`/`mwaitx`) on a GPU fence; `vkback-live` waits for its timeline in `wait_fresh`
(`vkWaitSemaphores`, 5 s at a time); `vkback-submit` holds the queue lock and waits for umem's `sending` lock in
`queue_submit` -> `bind_wait` -> `send`; `umem-binds` holds `sending` and waits for the queue lock. **ABBA
deadlock** from WP3's shared queue. **Fix:** `binds.rs` `send` takes the queue lock before `sending` (or tries
it, for `send(false)`), as a submission does.

**Run 8 (20:19):** 256 frames, then a write fault in a DirectStorage worker's copy into a pool page
(`dstorage.rs` `into_destination`), the page read-write again by the time of the report: the gap of one of
umem's own remaps (os_windows.rs `replace` unmaps a view and maps its rest again), which the fault handler did not
know of (umem lives in the DLL; `os::remapping` had no caller). **Fix:** the DLL exports
`vkback_umem_remapping(addr)`, `unixgate::umem_remapping` reads it, and watch.rs `came_back` waits for the gap
to end and looks again (`after_umem_gap`).

**Run 9 (20:23, 180 s):** no crash, no freeze of the process: 2048+ frames, up to ~40,000 draws a window,
thousands of shaders translated, 183 title accesses that waited for a remap. Presents stop at ~95 s while
the world loads: vkback reports page-mapping copies (`CopyPageMappings`) taking **13-19 s** each. The remap
path on Windows (a whole view unmapped and mapped again per page, under one lock) is the next problem: the
case for WP6 (the page table) or for fewer, larger views. Also 7 umem commits refused ("the range is not a
placeholder"): the allocation stays ordinary memory.

Measurements M1 must produce for D1:
- remaps per second, and per remap whether its pages were reached in the last N frames by: a shader by address,
  a buffer view / root view, a texture fill, a copy or indirect read (counters at `descjob.rs`, `fill.rs`,
  `texback.rs`, `lib.rs` copy/indirect, keyed by 64 KiB page);
- time in bind flushes per frame and their CPU blocking.

### WP6. The page table (M2) (L)
- vkback keeps a 16 MiB table (one u64 per 64 KiB title page, ReBAR VRAM); `pool_view` / `unview` queue an entry
  write (`vkCmdUpdateBuffer` or one copy per batch) into the next command buffer vkback submits (never a submission
  of its own: ~130-160 us each on this driver).
- Translator (`crates/victory-shader/src/emit/lower.rs`, the flat-view lowering at `FLAT_VIEWS` / `FLAT_SLICE_BITS`):
  behind a fork-only switch, by-address accesses load `table[a >> 16]` and read at `entry + (a & 0xffff)`; accesses
  that can cross a 64 KiB boundary are split. Retranslation of the store needed.
- Buffer views and the rest: as D1 decides.
- **Done when:** boat and prison render as in M1; remap CPU time per boat run measured.

### WP7. VRAM replicas (M3) (M)
- Pages of the write-combined heaps: the table (and window) point the GPU at a VRAM copy, refreshed from the RAM
  pages the CPU wrote since the last submission (vkback's write tracking, `texwatch.rs` / page guards), one batched
  copy per submission.
- **Done when:** GPU time per frame against M2 measured on both scenes.

## Order

WP1 -> WP2 -> WP3 and WP4 in parallel -> WP5 -> M1 runs -> D1 -> WP6 -> WP7. WP3 and WP4 touch different files
and can be separate sessions.

## Risks

| Risk | Seen in | Plan |
|---|---|---|
| Sparse window + host import is outside the driver's stated support | test 7 | Fine for M1; WP6 moves the hot remaps off it; a driver update is re-checked with `win-probe all` |
| Bind flushes block the CPU and cost ~2-5x RADV | tests 5-6 | Accepted for M1 (correct first), removed by WP6 |
| AMD's SPIR-V compiler treats translated shaders differently from ACO (float, helper lanes, wave ops) | not measured | WP5 compiles the whole store; M1 picture checks; the translator's on-card tests run through D3D12 today (ROADMAP "On-card tests on the Vulkan path") |
| GPU reads of CPU-visible heaps from RAM | test 4 | Measured in M1; WP7 |
| No `VK_KHR_present_wait` | vulkaninfo | FIFO pacing only for now |
| Upstream merges change the Linux code under the fork | the fork | Rebase per milestone; Windows code stays in its own files and `cfg(windows)` modules |
