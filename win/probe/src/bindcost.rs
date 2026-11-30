//! Test 2: what a `vkQueueBindSparse` costs on this driver. On RADV umem measured ~16 us per bind
//! including the fence wait, and in game ~0.38 ms per flush (~97k flushes, ~37 s per boat run,
//! ROADMAP "Remaps during streaming"). Streaming lives or dies by this number.

use crate::dev::{check, sb, Dev, R, TITLE_WINDOW};
use crate::win::{wr, Plain};
use ash::vk;
use std::time::{Duration, Instant};

const MEM: u64 = 64 << 20;
const CALLS: usize = 1000;

pub fn stats(label: &str, mut t: Vec<Duration>) {
    t.sort();
    let us = |d: Duration| d.as_secs_f64() * 1e6;
    let mean = t.iter().map(|&d| us(d)).sum::<f64>() / t.len() as f64;
    println!(
        "    {label:<44} n={:<5} mean {mean:>9.1} us  p50 {:>9.1}  p99 {:>9.1}  max {:>9.1}",
        t.len(),
        us(t[t.len() / 2]),
        us(t[t.len() * 99 / 100]),
        us(t[t.len() - 1])
    );
}

pub fn run(d: &Dev) -> R<()> {
    let ht = vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT;
    let win = d.sparse_window(TITLE_WINDOW, ht)?;
    let req = unsafe { d.device.get_buffer_memory_requirements(win) };
    let g = req.alignment;
    println!("  bind granularity {g:#x} ({} KiB); RADV accepts 4 KiB", g >> 10);
    // The title's page remaps are all 64 KiB pool pages (docs/learnings/title-waits.md, "Binds in the stream-in").
    check(g <= 64 << 10, "64 KiB binds possible (every title page remap is a 64 KiB page)");

    let vty = d
        .type_index(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL, vk::MemoryPropertyFlags::HOST_VISIBLE)
        .ok_or("no device-local type")?;
    let vram = d.alloc(MEM, vty, None)?;
    let plain = Plain::new(MEM as usize)?;
    for i in (0..MEM as usize).step_by(4096) {
        wr(plain.0, i, 0);
    }
    let bits = d.host_pointer_types(ht, plain.0).unwrap_or(0);
    let host = match (bits & req.memory_type_bits).trailing_zeros() {
        32 => None,
        t => d.alloc(MEM, t, Some((ht, plain.0))).ok(),
    };
    let mut mems = vec![("VRAM", vram)];
    match host {
        Some(h) => mems.push(("imported RAM", h)),
        None => println!("  imported RAM: not bindable/importable here, VRAM only"),
    }

    let pages = MEM / g;
    let slots = (4u64 << 30) / g; // spread over the first 4 GiB of the window
    let at = |i: usize| ((i as u64 * 7919) % slots) * g;
    for (name, mem) in &mems {
        println!("  {name}:");
        let mut t = Vec::with_capacity(CALLS);
        for i in 0..CALLS {
            t.push(d.bind(win, &[sb(at(i), g, *mem, (i as u64 % pages) * g)], true)?);
        }
        stats("1 page per call, waited (umem today)", t);
        let mut t = Vec::with_capacity(CALLS);
        for i in 0..CALLS {
            t.push(d.bind(win, &[sb(at(i), g, vk::DeviceMemory::null(), 0)], true)?);
        }
        stats("1 page unbound per call, waited", t);
        let mut t = Vec::with_capacity(CALLS);
        for i in 0..CALLS {
            t.push(d.bind(win, &[sb(at(i), g, *mem, (i as u64 % pages) * g)], false)?);
        }
        let w = Instant::now();
        d.idle()?;
        let drain = w.elapsed();
        stats("1 page per call, not waited (call only)", t);
        println!("    {:<44} {:.1} ms for the queue to drain", "", drain.as_secs_f64() * 1e3);
        for batch in [64usize, 1024] {
            let mut t = Vec::new();
            for r in 0..10 {
                let binds: Vec<_> = (0..batch).map(|k| sb(at(r * batch + k), g, *mem, ((r * batch + k) as u64 % pages) * g)).collect();
                t.push(d.bind(win, &binds, true)? / batch as u32);
            }
            stats(&format!("{batch} scattered pages per call, per page"), t);
        }
        let mut t = Vec::new();
        for r in 0..10u64 {
            t.push(d.bind(win, &[sb((r * MEM) % (4 << 30), MEM, *mem, 0)], true)?);
        }
        stats("one 64 MiB range per call", t);
    }
    d.idle()?;
    unsafe {
        d.device.destroy_buffer(win, None);
        for (_, m) in mems {
            d.device.free_memory(m, None);
        }
    }
    Ok(())
}
