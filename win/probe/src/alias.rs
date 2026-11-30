//! Test 1: umem's model on Windows. The title's pages are a section mapped at two addresses (views
//! A and B); Vulkan imports view A as device memory and binds it twice into a sparse window, so the
//! GPU sees the pages at `window + X` and `window + Y`. Then: does a GPU write show up in both CPU
//! views, does a CPU write show up at both GPU addresses, and do shaders reach it by device address?
//! GPU-only title pages (attribute 0x801) are plain VRAM bound into the same window.

use crate::dev::{check, ms, sb, Dev, HostBuf, R, TITLE_WINDOW};
use crate::win::{rd, wr, Plain, Views};
use crate::spv;
use ash::vk;

const SEC: usize = 16 << 20;
const N: usize = 16384;

pub fn run(d: &Dev) -> R<()> {
    let v = Views::new(SEC)?;
    println!("  section of {} MiB mapped twice: A={:p} B={:p}", SEC >> 20, v.a, v.b);
    for i in 0..SEC / 4 {
        wr(v.a, i * 4, i as u32 ^ 0x5a5a_0000);
    }
    check((0..SEC / 4).all(|i| rd(v.b, i * 4) == i as u32 ^ 0x5a5a_0000), "CPU: a write through view A reads back through view B");
    for i in 0..SEC / 4 {
        wr(v.a, i * 4, 0);
    }

    // Which memory types take which pointer (section view vs plain VirtualAlloc).
    let plain = Plain::new(SEC)?;
    for i in 0..SEC / 4 {
        wr(plain.0, i * 4, 0);
    }
    let hts = [
        (vk::ExternalMemoryHandleTypeFlags::HOST_ALLOCATION_EXT, "HOST_ALLOCATION"),
        (vk::ExternalMemoryHandleTypeFlags::HOST_MAPPED_FOREIGN_MEMORY_EXT, "HOST_MAPPED_FOREIGN_MEMORY"),
    ];
    let mut usable = Vec::new();
    for (ht, name) in hts {
        for (p, what) in [(v.a, "section view"), (plain.0, "VirtualAlloc")] {
            match d.host_pointer_types(ht, p) {
                Ok(bits) => {
                    println!("  {name} / {what}: types {bits:#x} [{}]", d.types_desc(bits));
                    if what == "section view" && bits != 0 {
                        usable.push((ht, name, bits));
                    }
                }
                Err(e) => println!("  {name} / {what}: {e}"),
            }
        }
        let info = vk::PhysicalDeviceExternalBufferInfo::default().flags(crate::dev::SPARSE).usage(crate::dev::WINDOW_USAGE).handle_type(ht);
        let mut p = vk::ExternalBufferProperties::default();
        unsafe { d.instance.get_physical_device_external_buffer_properties(d.pdev, &info, &mut p) };
        let f = p.external_memory_properties;
        println!("  sparse window + {name}: features {:?}, compatible {:?}", f.external_memory_features, f.compatible_handle_types);
    }
    let Some(&(ht, htname, hbits)) = usable.first() else {
        check(false, "the driver takes a section view as a host pointer");
        return Ok(());
    };
    check(true, &format!("the driver takes a section view as a host pointer ({htname})"));

    let win = match d.sparse_window(TITLE_WINDOW, ht) {
        Ok(w) => w,
        Err(e) => {
            check(false, &format!("a {} GiB sparse window (the title window) is made: {e}", TITLE_WINDOW >> 30));
            return Ok(());
        }
    };
    let req = unsafe { d.device.get_buffer_memory_requirements(win) };
    let da = d.address(win);
    println!(
        "  window {} GiB at device address {da:#x}: alignment {:#x}, types {:#x} [{}]",
        TITLE_WINDOW >> 30,
        req.alignment,
        req.memory_type_bits,
        d.types_desc(req.memory_type_bits)
    );
    let both = hbits & req.memory_type_bits;
    if !check(both != 0, "a memory type is both importable from the view and bindable into the window") {
        unsafe { d.device.destroy_buffer(win, None) };
        return Ok(());
    }
    let ty = both.trailing_zeros();
    println!("  using {}", d.type_desc(ty));
    let mem = match d.alloc(SEC as u64, ty, Some((ht, v.a))) {
        Ok(m) => m,
        Err(e) => {
            check(false, &format!("view A is imported as device memory: {e}"));
            unsafe { d.device.destroy_buffer(win, None) };
            return Ok(());
        }
    };
    check(true, "view A is imported as device memory");
    let al = req.alignment;
    let (x, y) = (1u64 << 30, (5u64 << 30) + al);
    let t = d.bind(win, &[sb(x, SEC as u64, mem, 0), sb(y, SEC as u64, mem, 0)], true)?;
    check(true, &format!("the imported memory is bound at window+X and window+Y ({:.3} ms)", ms(t)));

    let rb = HostBuf::new(d, 1 << 20)?;
    // a) GPU write -> both CPU views.
    d.submit(|cb| unsafe {
        d.device.cmd_fill_buffer(cb, win, x, 4096, 0xa5a5_a5a5);
        d.barrier(cb);
    })?;
    check(
        (0..1024).all(|i| rd(v.a, i * 4) == 0xa5a5_a5a5 && rd(v.b, i * 4) == 0xa5a5_a5a5),
        "a GPU fill at window+X is seen by the CPU through views A and B",
    );
    // b) CPU write through B -> GPU read at the other binding.
    for i in 0..4096 {
        wr(v.b, 65536 + i * 4, i as u32 * 7 + 1);
    }
    d.submit(|cb| unsafe {
        d.device.cmd_copy_buffer(cb, win, rb.buf, &[vk::BufferCopy { src_offset: y + 65536, dst_offset: 0, size: 16384 }]);
        d.barrier(cb);
    })?;
    check((0..4096).all(|i| rd(rb.ptr, i * 4) == i as u32 * 7 + 1), "a CPU write through view B is read by a GPU copy at window+Y");
    // c) a shader by device address: reads at X, writes at Y.
    for i in 0..N {
        wr(v.a, (1 << 20) + i * 4, i as u32 ^ 0x1234);
    }
    let layout = d.layout(16, vk::ShaderStageFlags::COMPUTE)?;
    let pipe = d.compute(&spv::bda_compute(false), layout, None, vk::PipelineCreateFlags::empty())?;
    let mut pc = [0u8; 16];
    pc[..8].copy_from_slice(&(da + x + (1 << 20)).to_le_bytes());
    pc[8..].copy_from_slice(&(da + y + (2 << 20)).to_le_bytes());
    d.submit(|cb| unsafe {
        d.device.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, pipe);
        d.device.cmd_push_constants(cb, layout, vk::ShaderStageFlags::COMPUTE, 0, &pc);
        d.device.cmd_dispatch(cb, (N / 64) as u32, 1, 1);
        d.barrier(cb);
    })?;
    check(
        (0..N).all(|i| rd(v.b, (2 << 20) + i * 4) == (i as u32 ^ 0x1234) * 3 + 7),
        "a compute shader reads by device address at window+X, writes at window+Y; the CPU sees it through view B",
    );

    // d) GPU-only pages: plain VRAM in the same window.
    let vty = d
        .type_index(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL, vk::MemoryPropertyFlags::HOST_VISIBLE)
        .ok_or("no device-local type for the window")?;
    let vram = d.alloc(SEC as u64, vty, None)?;
    let z = 9u64 << 30;
    d.bind(win, &[sb(z, SEC as u64, vram, 0)], true)?;
    d.submit(|cb| unsafe {
        d.device.cmd_fill_buffer(cb, win, z, 4096, 0x1357_9bdf);
        d.barrier(cb);
        d.device.cmd_copy_buffer(cb, win, rb.buf, &[vk::BufferCopy { src_offset: z, dst_offset: 0, size: 4096 }]);
        d.barrier(cb);
    })?;
    check((0..1024).all(|i| rd(rb.ptr, i * 4) == 0x1357_9bdf), &format!("VRAM ({}) bound in the same window", d.type_desc(vty)));

    // e) View B imported as well (same pages, a second import).
    let mut mem2 = None;
    match d.alloc(SEC as u64, ty, Some((ht, v.b))) {
        Ok(m2) => {
            mem2 = Some(m2);
            let w = 13u64 << 30;
            d.bind(win, &[sb(w, SEC as u64, m2, 0)], true)?;
            d.submit(|cb| unsafe {
                d.device.cmd_fill_buffer(cb, win, w + (3 << 20), 4096, 0x2468_ace0);
                d.barrier(cb);
            })?;
            check((0..1024).all(|i| rd(v.a, (3 << 20) + i * 4) == 0x2468_ace0), "view B imported too: its GPU write is seen through view A");
        }
        Err(e) => println!("  note: a second import of the same pages (view B) fails ({e}): each page set is imported once, then re-bound"),
    }

    // f) Where the driver maps host-visible VRAM (ReBAR): the address the title would get if the HLE
    //    handed out driver mappings instead of choosing addresses.
    if let Some(t) = d.type_index(!0, vk::MemoryPropertyFlags::DEVICE_LOCAL | vk::MemoryPropertyFlags::HOST_VISIBLE, vk::MemoryPropertyFlags::empty()) {
        let m = d.alloc(64 << 20, t, None)?;
        let p = unsafe { d.device.map_memory(m, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())? } as u64;
        println!("  host-visible VRAM ({}) maps at {p:#x} (below 2^37: {})", d.type_desc(t), p + (64 << 20) <= TITLE_WINDOW);
        unsafe { d.device.free_memory(m, None) };
    }

    d.idle()?;
    unsafe {
        d.device.destroy_pipeline(pipe, None);
        d.device.destroy_pipeline_layout(layout, None);
        d.device.destroy_buffer(win, None);
        d.device.free_memory(mem, None);
        d.device.free_memory(vram, None);
        if let Some(m2) = mem2 {
            d.device.free_memory(m2, None);
        }
    }
    rb.free(d);
    drop(v);
    Ok(())
}
