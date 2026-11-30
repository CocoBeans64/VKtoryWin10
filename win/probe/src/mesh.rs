//! Test 3: wave sizes the driver picks. vkback forces 64 lanes on mesh/task stages
//! (greenfield/vkback/src/pipejob.rs `stage_size`), but this driver allows a required subgroup size
//! on compute only. What does it choose for mesh shaders on its own, and does a required size on
//! compute do what it says?

use crate::dev::{check, Dev, HostBuf, R};
use crate::spv;
use crate::win::{rd, wr};
use ash::vk;
use std::collections::BTreeSet;

fn show(d: &Dev, p: vk::Pipeline, label: &str) -> R<Vec<u32>> {
    let ex = unsafe { d.pexe.get_pipeline_executable_properties(&vk::PipelineInfoKHR::default().pipeline(p))? };
    let mut sizes = Vec::new();
    for (i, e) in ex.iter().enumerate() {
        let name = e.name_as_c_str().map(|c| c.to_string_lossy().into_owned()).unwrap_or_default();
        let st = unsafe {
            d.pexe.get_pipeline_executable_statistics(&vk::PipelineExecutableInfoKHR::default().pipeline(p).executable_index(i as u32))?
        };
        let stats: Vec<String> = st
            .iter()
            .map(|s| {
                let n = s.name_as_c_str().map(|c| c.to_string_lossy().into_owned()).unwrap_or_default();
                let v = unsafe {
                    match s.format {
                        vk::PipelineExecutableStatisticFormatKHR::BOOL32 => s.value.b32.to_string(),
                        vk::PipelineExecutableStatisticFormatKHR::INT64 => s.value.i64.to_string(),
                        vk::PipelineExecutableStatisticFormatKHR::UINT64 => s.value.u64.to_string(),
                        _ => format!("{:.2}", s.value.f64),
                    }
                };
                format!("{n}={v}")
            })
            .collect();
        println!("  {label:<34} [{:?}] {name}: subgroup {} | {}", e.stages, e.subgroup_size, stats.join(", "));
        if e.stages.intersects(vk::ShaderStageFlags::MESH_EXT | vk::ShaderStageFlags::COMPUTE) {
            sizes.push(e.subgroup_size);
        }
    }
    Ok(sizes)
}

fn mesh_pipeline(d: &Dev, mesh: vk::ShaderModule, frag: vk::ShaderModule, layout: vk::PipelineLayout) -> R<vk::Pipeline> {
    let stages = [
        vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::MESH_EXT).module(mesh).name(c"main"),
        vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(frag).name(c"main"),
    ];
    let vp = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
    let rs = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(vk::CullModeFlags::NONE)
        .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
        .line_width(1.0);
    let ms = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let dynst = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dy = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynst);
    let mut ri = vk::PipelineRenderingCreateInfo::default();
    let ci = vk::GraphicsPipelineCreateInfo::default()
        .flags(vk::PipelineCreateFlags::CAPTURE_STATISTICS_KHR)
        .stages(&stages)
        .viewport_state(&vp)
        .rasterization_state(&rs)
        .multisample_state(&ms)
        .dynamic_state(&dy)
        .layout(layout)
        .push_next(&mut ri);
    let r = unsafe { d.device.create_graphics_pipelines(vk::PipelineCache::null(), &[ci], None) };
    Ok(r.map_err(|(_, e)| e)?[0])
}

fn read(rb: &HostBuf, lanes: usize) -> (BTreeSet<u32>, BTreeSet<u32>) {
    let s = (0..lanes).map(|i| rd(rb.ptr, i * 8)).collect();
    let n = (0..lanes).map(|i| rd(rb.ptr, i * 8 + 4)).collect();
    (s, n)
}

fn clear(rb: &HostBuf) {
    for i in 0..1024 {
        wr(rb.ptr, i * 4, 0xdead_beef);
    }
}

/// The sizes measured on the card: each lane writes `SubgroupSize` and the subgroup sum of 1.
fn measured(d: &Dev, frag: vk::ShaderModule) -> R<()> {
    let rb = HostBuf::new(d, 1 << 16)?;
    let layout = d.layout(8, vk::ShaderStageFlags::COMPUTE)?;
    for lanes in [None, Some(32), Some(64)] {
        let p = d.compute(&spv::wave_probe(false, 64), layout, lanes, vk::PipelineCreateFlags::empty())?;
        clear(&rb);
        d.submit(|cb| unsafe {
            d.device.cmd_bind_pipeline(cb, vk::PipelineBindPoint::COMPUTE, p);
            d.device.cmd_push_constants(cb, layout, vk::ShaderStageFlags::COMPUTE, 0, &rb.addr.to_le_bytes());
            d.device.cmd_dispatch(cb, 1, 1, 1);
            d.barrier(cb);
        })?;
        let (s, n) = read(&rb, 64);
        println!("  ran: compute 64 threads, required {lanes:?}: SubgroupSize {s:?}, lanes running together {n:?}");
        if let Some(w) = lanes {
            check(s.iter().chain(&n).all(|&x| x == w), &format!("compute with a required size of {w} really runs {w} lanes together"));
        }
        unsafe { d.device.destroy_pipeline(p, None) };
    }
    let mlayout = d.layout(8, vk::ShaderStageFlags::MESH_EXT)?;
    let mut together = BTreeSet::new();
    for local in [32u32, 64, 128] {
        let m = d.module(&spv::wave_probe(true, local))?;
        let p = mesh_pipeline(d, m, frag, mlayout)?;
        clear(&rb);
        let area = vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent: vk::Extent2D { width: 1, height: 1 } };
        d.submit(|cb| unsafe {
            d.device.cmd_begin_rendering(cb, &vk::RenderingInfo::default().render_area(area).layer_count(1));
            d.device.cmd_bind_pipeline(cb, vk::PipelineBindPoint::GRAPHICS, p);
            d.device.cmd_set_viewport(cb, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: 1.0, height: 1.0, min_depth: 0.0, max_depth: 1.0 }]);
            d.device.cmd_set_scissor(cb, 0, &[area]);
            d.device.cmd_push_constants(cb, mlayout, vk::ShaderStageFlags::MESH_EXT, 0, &rb.addr.to_le_bytes());
            d.meshx.cmd_draw_mesh_tasks(cb, 1, 1, 1);
            d.device.cmd_end_rendering(cb);
            d.barrier(cb);
        })?;
        let (s, n) = read(&rb, local as usize);
        println!("  ran: mesh {local} lanes: SubgroupSize {s:?}, lanes running together {n:?}");
        // A group smaller than the wave fills only part of it: wave64 means SubgroupSize 64 and
        // min(group, 64) lanes together.
        let ok = s.len() == 1 && s.contains(&64) && n.len() == 1 && n.contains(&local.min(64));
        together.insert(ok);
        unsafe {
            d.device.destroy_pipeline(p, None);
            d.device.destroy_shader_module(m, None);
        }
    }
    check(together.len() == 1 && together.contains(&true), "mesh shaders run as wave64 without a required size (what vkback forces on RADV)");
    unsafe {
        d.device.destroy_pipeline_layout(layout, None);
        d.device.destroy_pipeline_layout(mlayout, None);
    }
    rb.free(d);
    Ok(())
}

pub fn run(d: &Dev) -> R<()> {
    let empty = d.layout(0, vk::ShaderStageFlags::empty())?;
    let frag = d.module(&spv::frag())?;
    let mut mesh_sizes = Vec::new();
    for local in [32u32, 64, 128] {
        for reduce in [false, true] {
            let m = d.module(&spv::mesh(local, reduce))?;
            let label = format!("mesh {local} lanes{}", if reduce { " + subgroup sum" } else { "" });
            match mesh_pipeline(d, m, frag, empty) {
                Ok(p) => {
                    mesh_sizes.extend(show(d, p, &label)?);
                    unsafe { d.device.destroy_pipeline(p, None) };
                }
                Err(e) => {
                    check(false, &format!("{label}: pipeline: {e}"));
                }
            }
            unsafe { d.device.destroy_shader_module(m, None) };
        }
    }
    println!("  mesh subgroup sizes the driver reports: {mesh_sizes:?} (0 = not reported; measured below)");
    measured(d, frag)?;

    let layout = d.layout(16, vk::ShaderStageFlags::COMPUTE)?;
    let flags = vk::PipelineCreateFlags::CAPTURE_STATISTICS_KHR;
    for (lanes, reduce) in [(None, false), (None, true), (Some(32), true), (Some(64), true)] {
        let label = format!("compute 64 threads{}, required {lanes:?}", if reduce { " + sum" } else { "" });
        let p = d.compute(&spv::bda_compute(reduce), layout, lanes, flags)?;
        let s = show(d, p, &label)?;
        if let Some(want) = lanes {
            println!("  (reported {s:?} for a required size of {want})");
        }
        unsafe { d.device.destroy_pipeline(p, None) };
    }
    unsafe {
        d.device.destroy_pipeline_layout(layout, None);
        d.device.destroy_pipeline_layout(empty, None);
        d.device.destroy_shader_module(frag, None);
    }
    Ok(())
}
