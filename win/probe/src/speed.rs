//! Test 4: how fast shaders read title memory through the window, by backing. On Windows the
//! CPU-visible title pages (incl. the ~3 GB write-combined heaps umem keeps in VRAM on Linux) can
//! only be imported system RAM; this puts a number on that. Same method as umem's
//! `tests/sparse_speed.rs` (README "Shader read speed through sparse windows"): a coalesced stream,
//! and 65,536 independent pointer chains over random 64-byte lines.

use crate::dev::{sb, Dev, HostBuf, R, TITLE_WINDOW};
use crate::spv;
use crate::win::{wr, Section};
use ash::vk;

const REGION: u64 = 256 << 20;
const CHASE: u64 = 128 << 20;
const LINES: u32 = (CHASE / 64) as u32;
const CHAINS: u32 = 65536;
const STEPS: u32 = 64;
const ROW: u32 = 4096 * 64;

/// A 256 MiB backing and the device address its first byte is read at.
struct Backing {
    name: String,
    addr: u64,
    /// Where the GPU copy fills it from staging: (buffer, offset).
    dst: (vk::Buffer, u64),
}

pub fn run(d: &Dev) -> R<()> {
    let ht = vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT;
    let win = d.sparse_window(TITLE_WINDOW, ht)?;
    let req = unsafe { d.device.get_buffer_memory_requirements(win) };
    let wa = d.address(win);
    let mut mems = Vec::new();
    let mut sections = Vec::new();
    let mut backs = Vec::new();
    let mut slot = 1u64;
    let mut place = |d: &Dev, mem: vk::DeviceMemory, name: String, backs: &mut Vec<Backing>| -> R<()> {
        let at = slot << 30;
        slot += 1;
        d.bind(win, &[sb(at, REGION, mem, 0)], true)?;
        backs.push(Backing { name, addr: wa + at, dst: (win, at) });
        Ok(())
    };

    // Plain (non-sparse) VRAM buffer: the baseline.
    let plain_buf = unsafe {
        d.device.create_buffer(&vk::BufferCreateInfo::default().size(REGION).usage(crate::dev::WINDOW_USAGE), None)?
    };
    let preq = unsafe { d.device.get_buffer_memory_requirements(plain_buf) };
    let pty = d
        .type_index(preq.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL, vk::MemoryPropertyFlags::HOST_VISIBLE)
        .ok_or("no VRAM type")?;
    let pmem = d.alloc(preq.size, pty, None)?;
    unsafe { d.device.bind_buffer_memory(plain_buf, pmem, 0)? };
    mems.push(pmem);
    backs.push(Backing { name: "VRAM, plain buffer (baseline)".into(), addr: d.address(plain_buf), dst: (plain_buf, 0) });

    let want = [
        (vk::MemoryPropertyFlags::DEVICE_LOCAL, vk::MemoryPropertyFlags::HOST_VISIBLE, "VRAM in the window"),
        (vk::MemoryPropertyFlags::DEVICE_LOCAL | vk::MemoryPropertyFlags::HOST_VISIBLE, vk::MemoryPropertyFlags::empty(), "ReBAR VRAM in the window"),
    ];
    for (w, avoid, name) in want {
        if let Some(t) = d.type_index(req.memory_type_bits, w, avoid) {
            let m = d.alloc(REGION, t, None)?;
            mems.push(m);
            place(d, m, format!("{name} (type {t})"), &mut backs)?;
        }
    }
    // Imported sections, once per importable type the window takes.
    let probe = Section::new(1 << 16)?;
    let bits = d.host_pointer_types(ht, probe.p)? & req.memory_type_bits;
    drop(probe);
    for t in (0..32).filter(|t| bits & (1 << t) != 0) {
        let s = Section::new(REGION as usize)?;
        s.touch(REGION as usize);
        let m = d.alloc(REGION, t, Some((ht, s.p)))?;
        mems.push(m);
        let flags = d.mem.memory_types[t as usize].property_flags;
        place(d, m, format!("imported section, type {t} {flags:?}"), &mut backs)?;
        sections.push(s);
    }

    // One random cycle over the chase lines (Sattolo), written as "next line" at each line start.
    let staging = HostBuf::new(d, CHASE)?;
    let mut next: Vec<u32> = (0..LINES).collect();
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    for i in (1..LINES as usize).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        next.swap(i, (seed % i as u64) as usize);
    }
    // next[] is a permutation; turn it into one cycle: line next[k] -> next[k+1].
    for k in 0..LINES as usize {
        wr(staging.ptr, next[k] as usize * 64, next[(k + 1) % LINES as usize]);
    }
    let out = HostBuf::new(d, 1 << 20)?;

    let layout = d.layout(20, vk::ShaderStageFlags::COMPUTE)?;
    let stream = d.compute(&spv::stream_read(), layout, Some(64), vk::PipelineCreateFlags::empty())?;
    let chase = d.compute(&spv::chase(STEPS), layout, Some(64), vk::PipelineCreateFlags::empty())?;
    let pc = |base: u64, arg: u32| {
        let mut p = [0u8; 20];
        p[..8].copy_from_slice(&base.to_le_bytes());
        p[8..16].copy_from_slice(&out_addr(&out).to_le_bytes());
        p[16..].copy_from_slice(&arg.to_le_bytes());
        p
    };
    println!("  {:<72} {:>12} {:>16}", "backing", "stream GB/s", "chase us/step");
    for bk in &backs {
        d.submit(|cb| unsafe {
            d.device.cmd_fill_buffer(cb, bk.dst.0, bk.dst.1, REGION, 0);
            d.barrier(cb);
            d.device.cmd_copy_buffer(cb, staging.buf, bk.dst.0, &[vk::BufferCopy { src_offset: 0, dst_offset: bk.dst.1, size: CHASE }]);
            d.barrier(cb);
        })?;
        let mut best = (f64::MAX, f64::MAX);
        for _ in 0..6 {
            let s = d.gpu_ms(|cb| unsafe {
                d.device.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, stream);
                d.device.cmd_push_constants(cb, layout, vk::ShaderStageFlags::COMPUTE, 0, &pc(bk.addr, ROW));
                d.device.cmd_dispatch(cb, ROW / 64, (REGION / 16 / ROW as u64) as u32, 1);
            })?;
            let c = d.gpu_ms(|cb| unsafe {
                d.device.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, chase);
                d.device.cmd_push_constants(cb, layout, vk::ShaderStageFlags::COMPUTE, 0, &pc(bk.addr, LINES / CHAINS));
                d.device.cmd_dispatch(cb, CHAINS / 64, 1, 1);
            })?;
            best = (best.0.min(s), best.1.min(c));
        }
        let gbs = REGION as f64 / (best.0 / 1e3) / 1e9;
        println!("  {:<72} {gbs:>12.1} {:>16.2}", bk.name, best.1 * 1e3 / STEPS as f64);
    }
    println!("  (RADV, RX 9070 XT, umem README: VRAM 313 GB/s / 13.9 us; GTT cached 26.3 GB/s / 634 us)");

    d.idle()?;
    unsafe {
        d.device.destroy_pipeline(stream, None);
        d.device.destroy_pipeline(chase, None);
        d.device.destroy_pipeline_layout(layout, None);
        d.device.destroy_buffer(win, None);
        d.device.destroy_buffer(plain_buf, None);
        for m in mems {
            d.device.free_memory(m, None);
        }
    }
    staging.free(d);
    out.free(d);
    drop(sections);
    Ok(())
}

fn out_addr(out: &HostBuf) -> u64 {
    out.addr
}
