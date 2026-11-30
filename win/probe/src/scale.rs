//! Test 6: the route at the game's size. Title memory is ~11 GB (ROADMAP "Current status"); a boat
//! run makes ~630k pool views and ~490k unviews, all 64 KiB (docs/learnings/title-waits.md).
//! Imports `PROBE_SCALE_GB` (default 8, capped at free RAM minus 6 GB) as 4 MiB chunks (umem's
//! pool chunk) of 64 MiB sections, binds it all, then churns 100,000 page views/unviews.

use crate::bindcost::stats;
use crate::dev::{check, sb, Dev, R, TITLE_WINDOW};
use crate::win::{free_ram, Section};
use ash::vk;
use std::time::{Duration, Instant};

const SEC: usize = 64 << 20;
const OPS: usize = 100_000;
const BATCH: usize = 256;

pub fn run(d: &Dev) -> R<()> {
    let ht = vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT;
    let env = |k: &str, def: u64| std::env::var(k).ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(def);
    let chunk: u64 = env("PROBE_SCALE_CHUNK_MB", 4).clamp(1, 64) << 20;
    let bind_all = env("PROBE_SCALE_BIND_ALL", 1) != 0;
    let want = std::env::var("PROBE_SCALE_GB").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(8) << 30;
    let free = free_ram();
    let target = want.min(free.saturating_sub(6 << 30)) / SEC as u64 * SEC as u64;
    println!(
        "  target {} GiB (asked {} GiB, {} GiB RAM free); maxMemoryAllocationCount {}",
        target >> 30,
        want >> 30,
        free >> 30,
        d.max_allocations
    );
    let win = d.sparse_window(TITLE_WINDOW, ht)?;
    let req = unsafe { d.device.get_buffer_memory_requirements(win) };
    let g = req.alignment;
    let probe = Section::new(1 << 16)?;
    let ty = (d.host_pointer_types(ht, probe.p)? & req.memory_type_bits).trailing_zeros();
    drop(probe);

    // What a 64 KiB import costs (if the HLE imported per page instead of per chunk).
    {
        let s = Section::new(16 << 20)?;
        s.touch(16 << 20);
        let mut t = Vec::new();
        let mut ms = Vec::new();
        for k in 0..256usize {
            let w = Instant::now();
            ms.push(d.alloc(g, ty, Some((ht, unsafe { s.p.add(k * g as usize) })))?);
            t.push(w.elapsed());
        }
        stats("import of one 64 KiB page", t);
        let w = Instant::now();
        for m in ms {
            unsafe { d.device.free_memory(m, None) };
        }
        println!("    free of 256 such imports: {:.2} ms", w.elapsed().as_secs_f64() * 1e3);
    }

    let mut sections = Vec::new();
    let mut chunks = Vec::new();
    let (mut touch, mut import) = (Duration::ZERO, Vec::new());
    'all: for _ in 0..target / SEC as u64 {
        let s = Section::new(SEC)?;
        let w = Instant::now();
        s.touch(SEC);
        touch += w.elapsed();
        for c in 0..SEC / chunk as usize {
            let w = Instant::now();
            match d.alloc(chunk, ty, Some((ht, unsafe { s.p.add(c * chunk as usize) }))) {
                Ok(m) => chunks.push(m),
                Err(e) => {
                    println!("    import failed after {} MiB: {e}", chunks.len() as u64 * chunk >> 20);
                    sections.push(s);
                    break 'all;
                }
            }
            import.push(w.elapsed());
        }
        sections.push(s);
    }
    let got = chunks.len() as u64 * chunk;
    let import_s: f64 = import.iter().map(|d| d.as_secs_f64()).sum();
    check(got == target, &format!("{} MiB imported as {} chunks of {} MiB", got >> 20, chunks.len(), chunk >> 20));
    println!("    pages backed (touch) {:.2} s, imports {import_s:.2} s in total", touch.as_secs_f64());
    stats("import of one chunk", import);

    let w = Instant::now();
    for (b, batch) in chunks.chunks(BATCH).filter(|_| bind_all).enumerate() {
        let binds: Vec<_> = batch.iter().enumerate().map(|(k, &m)| sb(((b * BATCH + k) as u64) * chunk, chunk, m, 0)).collect();
        d.bind(win, &binds, false)?;
    }
    d.idle()?;
    check(true, &format!("all of it bound as chunk ranges (on: {bind_all}) in {:.1} ms", w.elapsed().as_secs_f64() * 1e3));

    // Churn: 64 KiB pages shown and hidden in batches. Variants, each one step closer to the game,
    // to find what the cost comes from (test 2's scattered batches cost ~40 us a page).
    let per_chunk = chunk / g;
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let sem = d.timeline()?;
    let mut v = 0u64;
    let variants = [
        ("A test-2-like: 4 GiB area, memory in order, binds only", false, false, false, false),
        ("B + memory pages at random", true, false, false, false),
        ("C + slots at random over 16 GiB at +64 GiB", true, true, false, false),
        ("D + every batch hidden again (null unbinds)", true, true, true, false),
        ("E = D + timeline semaphore per call (the game's order)", true, true, true, true),
        ("F = D, hidden by binding a dummy page instead of null", true, true, false, false),
        ("G = F + timeline semaphore per call", true, true, false, true),
    ];
    let dummy = chunks[0];
    let mut last = 0.0;
    for (label, rnd_mem, far, null_hide, semas) in variants {
        let hide = label.starts_with('D') || label.starts_with('E') || label.starts_with('F') || label.starts_with('G');
        // a fresh window per variant: bound pages left by one variant must not slow the next
        let win = d.sparse_window(TITLE_WINDOW, ht)?;
        let (base, span) = if far { (64u64 << 30, 16u64 << 30) } else { (0, 4u64 << 30) };
        let slots = span / g;
        let mut seq = 0u64;
        let w = Instant::now();
        let mut ops = 0usize;
        while ops < OPS / 4 {
            let at: Vec<u64> = (0..BATCH)
                .map(|_| {
                    seq += 1;
                    base + if far { rnd() % slots } else { (seq * 7919) % slots } * g
                })
                .collect();
            let shown: Vec<_> = at
                .iter()
                .enumerate()
                .map(|(k, &a)| {
                    let (c, p) = if rnd_mem {
                        ((rnd() % chunks.len() as u64) as usize, rnd() % per_chunk)
                    } else {
                        ((seq as usize / per_chunk as usize) % chunks.len(), (seq + k as u64) % per_chunk)
                    };
                    sb(a, g, chunks[c], p * g)
                })
                .collect();
            let mut calls = vec![shown];
            if hide {
                let (m, o) = if null_hide { (vk::DeviceMemory::null(), 0) } else { (dummy, 0) };
                calls.push(at.iter().map(|&a| sb(a, g, m, o)).collect());
            }
            for binds in calls {
                if semas {
                    d.bind_async(d.queue, win, &binds, sem, v, v + 1)?;
                    v += 1;
                } else {
                    d.bind(win, &binds, false)?;
                }
                ops += binds.len();
            }
        }
        if semas {
            d.wait_value(sem, v)?;
        }
        d.idle()?;
        let per = w.elapsed().as_secs_f64() * 1e6 / ops as f64;
        println!("    churn {label:<56} {ops} ops: {per:>7.1} us per op");
        if label.starts_with('E') {
            last = per;
        }
        unsafe { d.device.destroy_buffer(win, None) };
    }
    println!("    projected for a boat run (~1.12M ops) the game's way (E): {:.0} s of bind work (RADV in game: ~37 s)", last * 1.12);

    d.idle()?;
    let w = Instant::now();
    unsafe {
        d.device.destroy_semaphore(sem, None);
        d.device.destroy_buffer(win, None);
        for m in chunks {
            d.device.free_memory(m, None);
        }
    }
    println!("    freeing everything: {:.2} s", w.elapsed().as_secs_f64());
    drop(sections);
    Ok(())
}
