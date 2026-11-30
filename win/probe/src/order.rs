//! Test 5: remaps ordered against GPU work by a timeline semaphore, with no CPU wait. One window
//! address is re-pointed 2,000 times (as the title remaps a page); after each bind a copy reads
//! the page there. Bind i waits for copy i-1, copy i waits for bind i, all on the GPU side.

use crate::dev::{check, sb, Dev, HostBuf, R, TITLE_WINDOW};
use crate::win::{rd, wr, Section};
use ash::vk;
use std::time::Instant;

const PAGES: u64 = 256;
const N: usize = 2000;

pub fn run(d: &Dev) -> R<()> {
    let ht = vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT;
    let win = d.sparse_window(TITLE_WINDOW, ht)?;
    let req = unsafe { d.device.get_buffer_memory_requirements(win) };
    let g = req.alignment;
    let len = (PAGES * g) as usize;
    let s = Section::new(len)?;
    for p in 0..PAGES as usize {
        wr(s.p, p * g as usize, 0x1000_0000 + p as u32);
    }
    let bits = d.host_pointer_types(ht, s.p)? & req.memory_type_bits;
    let mem = d.alloc(len as u64, bits.trailing_zeros(), Some((ht, s.p)))?;
    let at = 2u64 << 30;
    let page = |i: usize| (i as u64 * 37) % PAGES;
    let res = HostBuf::new(d, (N * 4) as u64)?;
    let cbs: Vec<vk::CommandBuffer> = (0..N)
        .map(|i| {
            d.record(|cb| unsafe {
                d.device.cmd_copy_buffer(cb, win, res.buf, &[vk::BufferCopy { src_offset: at, dst_offset: (i * 4) as u64, size: 4 }]);
            })
        })
        .collect::<R<_>>()?;
    let separate = d.bind_queue != d.queue;
    println!("  binds on {} queue", if separate { "a second" } else { "the main (only one in the family)" });

    let verify = |label: &str, ms: f64| {
        let wrong: Vec<usize> = (0..N).filter(|&i| rd(res.ptr, i * 4) != 0x1000_0000 + page(i) as u32).collect();
        let bad = wrong.len();
        let show = |i: usize| {
            let got = rd(res.ptr, i * 4).wrapping_sub(0x1000_0000) as u64;
            let what = match (0..=i).rev().find(|&j| page(j) == got) {
                Some(j) => format!("page of remap {j} ({} back)", i - j),
                None => format!("{got:#x}"),
            };
            format!("#{i}: wanted page {}, read {what}", page(i))
        };
        if bad != 0 {
            println!("    first wrong: {}", wrong.iter().take(6).map(|&i| show(i)).collect::<Vec<_>>().join("; "));
        }
        check(bad == 0, &format!("{label}: every copy reads the page bound just before it ({}/{N} right)", N - bad));
        println!("    {label}: {ms:.1} ms for {N} remaps, {:.1} us per remap (bind + read)", ms * 1e3 / N as f64);
        for i in 0..N {
            wr(res.ptr, i * 4, 0);
        }
    };

    for (label, queue) in [("semaphores, bind queue", d.bind_queue), ("semaphores, main queue", d.queue)] {
        let sem = d.timeline()?;
        let t = Instant::now();
        for (i, &cb) in cbs.iter().enumerate() {
            let v = 2 * i as u64;
            d.bind_async(queue, win, &[sb(at, g, mem, page(i) * g)], sem, v, v + 1)?;
            d.submit_async(cb, sem, v + 1, v + 2)?;
        }
        let queued = t.elapsed();
        d.wait_value(sem, 2 * N as u64)?;
        let total = t.elapsed();
        println!("    {label}: queued in {:.1} ms (CPU)", queued.as_secs_f64() * 1e3);
        verify(label, total.as_secs_f64() * 1e3);
        unsafe { d.device.destroy_semaphore(sem, None) };
    }

    // Same queue, no semaphore at all: does this driver keep binds and submissions in queue order?
    // (The spec does not promise it.)
    let t = Instant::now();
    for (i, &cb) in cbs.iter().enumerate() {
        d.bind(win, &[sb(at, g, mem, page(i) * g)], false)?;
        let cbs1 = [cb];
        unsafe { d.device.queue_submit(d.queue, &[vk::SubmitInfo::default().command_buffers(&cbs1)], vk::Fence::null())? };
    }
    let queued = t.elapsed();
    d.idle()?;
    println!("    main queue, no semaphore: queued in {:.1} ms (CPU)", queued.as_secs_f64() * 1e3);
    verify("main queue, no semaphore (queue order only)", t.elapsed().as_secs_f64() * 1e3);

    let t = Instant::now();
    for (i, &cb) in cbs.iter().enumerate() {
        d.bind(win, &[sb(at, g, mem, page(i) * g)], true)?;
        d.run_cb(cb)?;
    }
    verify("CPU wait after each bind and copy (umem today)", t.elapsed().as_secs_f64() * 1e3);

    d.idle()?;
    d.free_cbs(&cbs);
    unsafe {
        d.device.destroy_buffer(win, None);
        d.device.free_memory(mem, None);
    }
    res.free(d);
    drop(s);
    Ok(())
}
