//! Phase 0c (docs/win10/PHASE0C.md): title memory reached through a software page table instead of
//! a sparse window. Chunks are plain buffers; `table[a >> 16]` gives the device address of the
//! 64 KiB page behind title address `a`; a remap is a `vkCmdUpdateBuffer` of one entry in the stream.

use crate::dev::{check, Dev, HostBuf, R, WINDOW_USAGE};
use crate::win::{rd, wr, Section};
use crate::{spv, spv_table};
use ash::vk;
use std::time::Instant;

const PAGE: u64 = 64 << 10;
const CHUNK: u64 = 4 << 20;
const REGION: u64 = 256 << 20;
const TITLE_BASE: u64 = 1 << 32;
const TABLE_BYTES: u64 = (1u64 << 37) / PAGE * 8;
const CHASE: u64 = 128 << 20;
const LINES: u32 = (CHASE / 64) as u32;
const CHAINS: u32 = 65536;
const STEPS: u32 = 64;
const ROW: u32 = 4096 * 64;
const N: usize = 2000;
const HT: vk::ExternalMemoryHandleTypeFlags = vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT;

struct Buf {
    buf: vk::Buffer,
    mem: vk::DeviceMemory,
    addr: u64,
}

impl Buf {
    fn free(self, d: &Dev) {
        unsafe {
            d.device.destroy_buffer(self.buf, None);
            d.device.free_memory(self.mem, None);
        }
    }
}

fn buffer(d: &Dev, size: u64, imported: bool) -> R<vk::Buffer> {
    let mut ext = vk::ExternalMemoryBufferCreateInfo::default().handle_types(HT);
    let mut ci = vk::BufferCreateInfo::default().size(size).usage(WINDOW_USAGE);
    if imported {
        ci = ci.push_next(&mut ext);
    }
    Ok(unsafe { d.device.create_buffer(&ci, None)? })
}

/// A plain buffer over `mem` (made by the caller), with its device address.
fn over(d: &Dev, mem: vk::DeviceMemory, size: u64, imported: bool) -> R<Buf> {
    let buf = buffer(d, size, imported)?;
    unsafe { d.device.bind_buffer_memory(buf, mem, 0)? };
    Ok(Buf { buf, mem, addr: d.address(buf) })
}

/// 64 chunks of 4 MiB: VRAM, or a section imported chunk by chunk.
fn chunks(d: &Dev, imported: bool, section: Option<&Section>) -> R<Vec<Buf>> {
    let probe = buffer(d, CHUNK, imported)?;
    let bits = unsafe { d.device.get_buffer_memory_requirements(probe).memory_type_bits };
    unsafe { d.device.destroy_buffer(probe, None) };
    let mut v = Vec::new();
    for c in 0..(REGION / CHUNK) as usize {
        let mem = match section {
            Some(s) => {
                let p = unsafe { s.p.add(c * CHUNK as usize) };
                let t = (d.host_pointer_types(HT, p)? & bits).trailing_zeros();
                d.alloc(CHUNK, t, Some((HT, p)))?
            }
            None => {
                let t = d
                    .type_index(bits, vk::MemoryPropertyFlags::DEVICE_LOCAL, vk::MemoryPropertyFlags::HOST_VISIBLE)
                    .ok_or("no VRAM type")?;
                d.alloc(CHUNK, t, None)?
            }
        };
        v.push(over(d, mem, CHUNK, imported)?);
    }
    Ok(v)
}

fn push(table: u64, base: u64, out: u64, arg: u32) -> [u8; 28] {
    let mut p = [0u8; 28];
    p[..8].copy_from_slice(&table.to_le_bytes());
    p[8..16].copy_from_slice(&base.to_le_bytes());
    p[16..24].copy_from_slice(&out.to_le_bytes());
    p[24..].copy_from_slice(&arg.to_le_bytes());
    p
}

fn xorshift(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

pub fn run(d: &Dev) -> R<()> {
    // 8. Is a host import into a plain buffer inside the driver's stated support?
    let info = vk::PhysicalDeviceExternalBufferInfo::default().usage(WINDOW_USAGE).handle_type(HT);
    let mut p = vk::ExternalBufferProperties::default();
    unsafe { d.instance.get_physical_device_external_buffer_properties(d.pdev, &info, &mut p) };
    let f = p.external_memory_properties.external_memory_features;
    println!("  plain buffer + HOST_ALLOCATION: features {f:?}");
    check(f.contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE), "the driver states host imports into plain buffers are supported (in spec)");

    // The table: 16 MiB in ReBAR VRAM, written by the CPU for set-up, by the stream for remaps.
    let tb = buffer(d, TABLE_BYTES, false)?;
    let treq = unsafe { d.device.get_buffer_memory_requirements(tb) };
    let tt = d
        .type_index(treq.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL | vk::MemoryPropertyFlags::HOST_VISIBLE, vk::MemoryPropertyFlags::empty())
        .ok_or("no ReBAR type")?;
    let table = over(d, d.alloc(treq.size, tt, None)?, TABLE_BYTES, false)?;
    let tptr = unsafe { d.device.map_memory(table.mem, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())? } as *mut u64;
    let entry = |a: u64| (a >> 16) as usize;
    let set = |a: u64, phys: u64| unsafe { tptr.add(entry(a)).write_volatile(phys) };

    let layout = d.layout(28, vk::ShaderStageFlags::COMPUTE)?;
    let tstream = d.compute(&spv_table::stream(), layout, Some(64), vk::PipelineCreateFlags::empty())?;
    let tchase = d.compute(&spv_table::chase(STEPS), layout, Some(64), vk::PipelineCreateFlags::empty())?;
    let read_one = d.compute(&spv_table::read_one(), layout, Some(64), vk::PipelineCreateFlags::empty())?;
    let out = HostBuf::new(d, (N * 4).max(CHAINS as usize * 4) as u64)?;

    // Chase data in title order: line L (title base + 64 L) holds the next line of one random cycle.
    let staging = HostBuf::new(d, CHASE)?;
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut perm: Vec<u32> = (0..LINES).collect();
    for i in (1..LINES as usize).rev() {
        perm.swap(i, (xorshift(&mut seed) % i as u64) as usize);
    }
    for k in 0..LINES as usize {
        wr(staging.ptr, perm[k] as usize * 64, perm[(k + 1) % LINES as usize]);
    }

    // 9. Read speed through the table.
    let flat = {
        let lay = d.layout(20, vk::ShaderStageFlags::COMPUTE)?;
        let s = d.compute(&spv::stream_read(), lay, Some(64), vk::PipelineCreateFlags::empty())?;
        let c = d.compute(&spv::chase(STEPS), lay, Some(64), vk::PipelineCreateFlags::empty())?;
        let b = buffer(d, REGION, false)?;
        let bt = d
            .type_index(unsafe { d.device.get_buffer_memory_requirements(b).memory_type_bits }, vk::MemoryPropertyFlags::DEVICE_LOCAL, vk::MemoryPropertyFlags::HOST_VISIBLE)
            .ok_or("no VRAM type")?;
        unsafe { d.device.destroy_buffer(b, None) };
        let plain = over(d, d.alloc(REGION, bt, None)?, REGION, false)?;
        d.submit(|cb| unsafe {
            d.device.cmd_fill_buffer(cb, plain.buf, 0, REGION, 0);
            d.barrier(cb);
            d.device.cmd_copy_buffer(cb, staging.buf, plain.buf, &[vk::BufferCopy { src_offset: 0, dst_offset: 0, size: CHASE }]);
            d.barrier(cb);
        })?;
        let pc = |base: u64, arg: u32| {
            let mut p = [0u8; 20];
            p[..8].copy_from_slice(&base.to_le_bytes());
            p[8..16].copy_from_slice(&out.addr.to_le_bytes());
            p[16..].copy_from_slice(&arg.to_le_bytes());
            p
        };
        let r = best(d, |cb| unsafe {
            d.device.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, s);
            d.device.cmd_push_constants(cb, lay, vk::ShaderStageFlags::COMPUTE, 0, &pc(plain.addr, ROW));
            d.device.cmd_dispatch(cb, ROW / 64, (REGION / 16 / ROW as u64) as u32, 1);
        }, |cb| unsafe {
            d.device.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, c);
            d.device.cmd_push_constants(cb, lay, vk::ShaderStageFlags::COMPUTE, 0, &pc(plain.addr, LINES / CHAINS));
            d.device.cmd_dispatch(cb, CHAINS / 64, 1, 1);
        })?;
        unsafe {
            d.device.destroy_pipeline(s, None);
            d.device.destroy_pipeline(c, None);
            d.device.destroy_pipeline_layout(lay, None);
        }
        plain.free(d);
        r
    };
    println!("  {:<58} {:>12} {:>16}", "backing", "stream GB/s", "chase us/step");
    println!("  {:<58} {:>12.1} {:>16.2}", "flat VRAM buffer, no table (reference)", flat.0, flat.1);

    let section = Section::new(REGION as usize)?;
    section.touch(REGION as usize);
    let mut kept = None;
    for imported in [false, true] {
        let cs = chunks(d, imported, imported.then_some(&section))?;
        let phys = |p: u64| cs[(p * PAGE / CHUNK) as usize].addr + (p * PAGE) % CHUNK;
        let pages = REGION / PAGE;
        for scattered in [false, true] {
            let mut map: Vec<u64> = (0..pages).collect();
            if scattered {
                for i in (1..pages as usize).rev() {
                    map.swap(i, (xorshift(&mut seed) % i as u64) as usize);
                }
            }
            for k in 0..pages {
                set(TITLE_BASE + k * PAGE, phys(map[k as usize]));
            }
            // Fill: zeros, then the chase lines page by page where the table puts them.
            d.submit(|cb| unsafe {
                for c in &cs {
                    d.device.cmd_fill_buffer(cb, c.buf, 0, CHUNK, 0);
                }
                d.barrier(cb);
                for k in 0..CHASE / PAGE {
                    let pp = map[k as usize];
                    let c = &cs[(pp * PAGE / CHUNK) as usize];
                    let at = (pp * PAGE) % CHUNK;
                    d.device.cmd_copy_buffer(cb, staging.buf, c.buf, &[vk::BufferCopy { src_offset: k * PAGE, dst_offset: at, size: PAGE }]);
                }
                d.barrier(cb);
            })?;
            let (s, c) = best(d, |cb| unsafe {
                d.device.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, tstream);
                d.device.cmd_push_constants(cb, layout, vk::ShaderStageFlags::COMPUTE, 0, &push(table.addr, TITLE_BASE, out.addr, ROW));
                d.device.cmd_dispatch(cb, ROW / 64, (REGION / 16 / ROW as u64) as u32, 1);
            }, |cb| unsafe {
                d.device.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, tchase);
                d.device.cmd_push_constants(cb, layout, vk::ShaderStageFlags::COMPUTE, 0, &push(table.addr, TITLE_BASE, out.addr, LINES / CHAINS));
                d.device.cmd_dispatch(cb, CHAINS / 64, 1, 1);
            })?;
            let name = format!(
                "through the table: {} chunks, pages {}",
                if imported { "imported RAM" } else { "VRAM" },
                if scattered { "at random" } else { "in order" }
            );
            println!("  {name:<58} {s:>12.1} {c:>16.2}");
        }
        if imported {
            kept = Some(cs);
        } else {
            for c in cs {
                c.free(d);
            }
        }
    }
    let cs = kept.ok_or("no imported chunks")?;

    // 10. Remaps as in-stream entry writes: one title page re-pointed N times, each read right after.
    let x = TITLE_BASE + (1 << 30);
    let phys = |p: u64| cs[(p * PAGE / CHUNK) as usize].addr + (p * PAGE) % CHUNK;
    let page = |i: usize| (i as u64 * 37) % 256;
    d.submit(|cb| unsafe {
        for p in 0..256u64 {
            let c = &cs[(p * PAGE / CHUNK) as usize];
            d.device.cmd_fill_buffer(cb, c.buf, (p * PAGE) % CHUNK, 4, 0x2000_0000 + p as u32);
        }
        d.barrier(cb);
    })?;
    set(x, 0);
    let remap = |cb: vk::CommandBuffer, i: usize| unsafe {
        let war = [vk::MemoryBarrier::default().src_access_mask(vk::AccessFlags::SHADER_READ).dst_access_mask(vk::AccessFlags::TRANSFER_WRITE)];
        d.device.cmd_pipeline_barrier(cb, vk::PipelineStageFlags::COMPUTE_SHADER, vk::PipelineStageFlags::TRANSFER, vk::DependencyFlags::empty(), &war, &[], &[]);
        d.device.cmd_update_buffer(cb, table.buf, entry(x) as u64 * 8, &phys(page(i)).to_le_bytes());
        let raw = [vk::MemoryBarrier::default().src_access_mask(vk::AccessFlags::TRANSFER_WRITE).dst_access_mask(vk::AccessFlags::SHADER_READ)];
        d.device.cmd_pipeline_barrier(cb, vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::COMPUTE_SHADER, vk::DependencyFlags::empty(), &raw, &[], &[]);
        d.device.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, read_one);
        d.device.cmd_push_constants(cb, layout, vk::ShaderStageFlags::COMPUTE, 0, &push(table.addr, x, out.addr, i as u32));
        d.device.cmd_dispatch(cb, 1, 1, 1);
    };
    let verify = |label: &str, ms: f64| {
        let bad = (0..N).filter(|&i| rd(out.ptr, i * 4) != 0x2000_0000 + page(i) as u32).count();
        check(bad == 0, &format!("{label}: every read sees the page mapped just before it ({}/{N} right)", N - bad));
        println!("    {label}: {ms:.1} ms for {N} remaps, {:.1} us per remap (entry write + read)", ms * 1e3 / N as f64);
        for i in 0..N {
            wr(out.ptr, i * 4, 0);
        }
    };
    // a) one submission per remap, no semaphore, no wait until the end
    let t = Instant::now();
    let mut cbs = Vec::with_capacity(N);
    for i in 0..N {
        let cb = d.record(|cb| remap(cb, i))?;
        let one = [cb];
        unsafe { d.device.queue_submit(d.queue, &[vk::SubmitInfo::default().command_buffers(&one)], vk::Fence::null())? };
        cbs.push(cb);
    }
    d.idle()?;
    verify("one submission per remap (recorded and submitted in the loop)", t.elapsed().as_secs_f64() * 1e3);
    d.free_cbs(&cbs);
    // b) all remaps inside one command buffer, as a frame's stream would carry them
    let t = Instant::now();
    let cb = d.record(|cb| (0..N).for_each(|i| remap(cb, i)))?;
    d.run_cb(cb)?;
    verify("all in one command buffer", t.elapsed().as_secs_f64() * 1e3);
    d.free_cbs(&[cb]);

    // 100,000 entry writes at random pages of the title window, 256 per submission.
    let t = Instant::now();
    let mut cbs = Vec::new();
    for _ in 0..100_000 / 256 {
        let ents: Vec<(u64, u64)> =
            (0..256).map(|_| ((xorshift(&mut seed) % ((1u64 << 37) / PAGE)) * 8, phys(xorshift(&mut seed) % 4096))).collect();
        let cb = d.record(|cb| unsafe {
            for (off, v) in &ents {
                d.device.cmd_update_buffer(cb, table.buf, *off, &v.to_le_bytes());
            }
            d.barrier(cb);
        })?;
        let one = [cb];
        unsafe { d.device.queue_submit(d.queue, &[vk::SubmitInfo::default().command_buffers(&one)], vk::Fence::null())? };
        cbs.push(cb);
    }
    d.idle()?;
    let per = t.elapsed().as_secs_f64() * 1e6 / (cbs.len() * 256) as f64;
    println!("    {} entry writes in batches of 256: {per:.2} us per write (record + submit + GPU)", cbs.len() * 256);
    println!("    projected for a boat run (~1.12M ops): {:.1} s (sparse on this driver ~190 s, RADV ~37 s)", per * 1.12);
    d.free_cbs(&cbs);

    d.idle()?;
    unsafe {
        d.device.destroy_pipeline(tstream, None);
        d.device.destroy_pipeline(tchase, None);
        d.device.destroy_pipeline(read_one, None);
        d.device.destroy_pipeline_layout(layout, None);
        d.device.unmap_memory(table.mem);
    }
    table.free(d);
    for c in cs {
        c.free(d);
    }
    staging.free(d);
    out.free(d);
    drop(section);
    Ok(())
}

/// Best of 6 GPU times for a stream and a chase dispatch: (GB/s, us per chase step).
fn best(d: &Dev, stream: impl Fn(vk::CommandBuffer), chase: impl Fn(vk::CommandBuffer)) -> R<(f64, f64)> {
    let mut b = (f64::MAX, f64::MAX);
    for _ in 0..6 {
        b.0 = b.0.min(d.gpu_ms(&stream)?);
        b.1 = b.1.min(d.gpu_ms(&chase)?);
    }
    Ok((REGION as f64 / (b.0 / 1e3) / 1e9, b.1 * 1e3 / STEPS as f64))
}
