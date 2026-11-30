//! The Vulkan device the probes share, and small helpers.

use ash::vk;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

pub type R<T> = Result<T, Box<dyn std::error::Error>>;

/// The sparse window as umem makes it (greenfield/umem/src/lib.rs `window`).
pub const SPARSE: vk::BufferCreateFlags = vk::BufferCreateFlags::from_raw(
    vk::BufferCreateFlags::SPARSE_BINDING.as_raw()
        | vk::BufferCreateFlags::SPARSE_RESIDENCY.as_raw()
        | vk::BufferCreateFlags::SPARSE_ALIASED.as_raw(),
);
pub const WINDOW_USAGE: vk::BufferUsageFlags = vk::BufferUsageFlags::from_raw(
    vk::BufferUsageFlags::STORAGE_BUFFER.as_raw()
        | vk::BufferUsageFlags::TRANSFER_SRC.as_raw()
        | vk::BufferUsageFlags::TRANSFER_DST.as_raw()
        | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS.as_raw(),
);
/// The title window: title addresses below 2^37 (umem `TITLE_ADDRESS_BITS`).
pub const TITLE_WINDOW: u64 = 1 << 37;

static PASS: AtomicU32 = AtomicU32::new(0);
static FAIL: AtomicU32 = AtomicU32::new(0);

pub fn check(ok: bool, what: &str) -> bool {
    println!("  {} {what}", if ok { "PASS" } else { "FAIL" });
    if ok { &PASS } else { &FAIL }.fetch_add(1, Ordering::Relaxed);
    ok
}

pub fn tally() -> (u32, u32) {
    (PASS.load(Ordering::Relaxed), FAIL.load(Ordering::Relaxed))
}

pub fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

pub struct Dev {
    _entry: ash::Entry,
    pub instance: ash::Instance,
    pub pdev: vk::PhysicalDevice,
    pub device: ash::Device,
    pub queue: vk::Queue,
    /// A second queue of the same family for binds (the main queue if the family has one queue).
    pub bind_queue: vk::Queue,
    pub timestamp_ns: f64,
    pub max_allocations: u32,
    pub mem: vk::PhysicalDeviceMemoryProperties,
    pub host: ash::ext::external_memory_host::Device,
    pub pexe: ash::khr::pipeline_executable_properties::Device,
    pub meshx: ash::ext::mesh_shader::Device,
    pool: vk::CommandPool,
    fence: vk::Fence,
}

impl Dev {
    pub fn new() -> R<Dev> {
        let entry = unsafe { ash::Entry::load()? };
        let app = vk::ApplicationInfo::default().application_name(c"win-probe").api_version(vk::API_VERSION_1_3);
        let instance = unsafe { entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None)? };
        let want = std::env::var("PROBE_GPU").ok();
        let pdev = unsafe { instance.enumerate_physical_devices()? }
            .into_iter()
            .find(|&p| {
                let pr = unsafe { instance.get_physical_device_properties(p) };
                let name = pr.device_name_as_c_str().map(|c| c.to_string_lossy().into_owned()).unwrap_or_default();
                match &want {
                    Some(w) => name.contains(w.as_str()),
                    None => pr.device_type == vk::PhysicalDeviceType::DISCRETE_GPU,
                }
            })
            .ok_or("no matching GPU (set PROBE_GPU to part of its name)")?;
        let fams = unsafe { instance.get_physical_device_queue_family_properties(pdev) };
        let need = vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE | vk::QueueFlags::SPARSE_BINDING;
        let family = fams.iter().position(|f| f.queue_flags.contains(need)).ok_or("no queue family with graphics, compute and sparse binding")?
            as u32;

        let mut s12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut s13 = vk::PhysicalDeviceVulkan13Features::default();
        let mut smesh = vk::PhysicalDeviceMeshShaderFeaturesEXT::default();
        let mut spexe = vk::PhysicalDevicePipelineExecutablePropertiesFeaturesKHR::default();
        let mut f2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut s12).push_next(&mut s13).push_next(&mut smesh).push_next(&mut spexe);
        unsafe { instance.get_physical_device_features2(pdev, &mut f2) };
        let core = f2.features;
        let needed = [
            ("bufferDeviceAddress", s12.buffer_device_address),
            ("sparseBinding", core.sparse_binding),
            ("sparseResidencyBuffer", core.sparse_residency_buffer),
            ("sparseResidencyAliased", core.sparse_residency_aliased),
            ("shaderInt64", core.shader_int64),
            ("dynamicRendering", s13.dynamic_rendering),
            ("subgroupSizeControl", s13.subgroup_size_control),
            ("meshShader", smesh.mesh_shader),
            ("pipelineExecutableInfo", spexe.pipeline_executable_info),
        ];
        let missing: Vec<&str> = needed.iter().filter(|(_, v)| *v != vk::TRUE).map(|(n, _)| *n).collect();
        if !missing.is_empty() {
            return Err(format!("missing features: {}", missing.join(", ")).into());
        }
        let fcore = vk::PhysicalDeviceFeatures::default()
            .sparse_binding(true)
            .sparse_residency_buffer(true)
            .sparse_residency_aliased(true)
            .shader_int64(true)
            .vertex_pipeline_stores_and_atomics(core.vertex_pipeline_stores_and_atomics == vk::TRUE);
        let mut e12 = vk::PhysicalDeviceVulkan12Features::default()
            .buffer_device_address(true)
            .timeline_semaphore(true)
            .buffer_device_address_capture_replay(s12.buffer_device_address_capture_replay == vk::TRUE);
        let mut e13 = vk::PhysicalDeviceVulkan13Features::default().dynamic_rendering(true).subgroup_size_control(true);
        let mut emesh = vk::PhysicalDeviceMeshShaderFeaturesEXT::default().mesh_shader(true);
        let mut epexe = vk::PhysicalDevicePipelineExecutablePropertiesFeaturesKHR::default().pipeline_executable_info(true);
        let exts = [
            ash::ext::external_memory_host::NAME.as_ptr(),
            ash::ext::mesh_shader::NAME.as_ptr(),
            ash::khr::pipeline_executable_properties::NAME.as_ptr(),
        ];
        let nq = fams[family as usize].queue_count.min(2) as usize;
        let prio = [1.0f32; 2];
        let q = [vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&prio[..nq])];
        let ci = vk::DeviceCreateInfo::default()
            .queue_create_infos(&q)
            .enabled_extension_names(&exts)
            .enabled_features(&fcore)
            .push_next(&mut e12)
            .push_next(&mut e13)
            .push_next(&mut emesh)
            .push_next(&mut epexe);
        let device = unsafe { instance.create_device(pdev, &ci, None)? };
        let queue = unsafe { device.get_device_queue(family, 0) };
        let bind_queue = unsafe { device.get_device_queue(family, (nq - 1) as u32) };
        let limits = unsafe { instance.get_physical_device_properties(pdev) }.limits;
        let mem = unsafe { instance.get_physical_device_memory_properties(pdev) };
        let host = ash::ext::external_memory_host::Device::new(&instance, &device);
        let pexe = ash::khr::pipeline_executable_properties::Device::new(&instance, &device);
        let meshx = ash::ext::mesh_shader::Device::new(&instance, &device);
        let pool = unsafe {
            device.create_command_pool(
                &vk::CommandPoolCreateInfo::default().queue_family_index(family).flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                None,
            )?
        };
        let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None)? };
        Ok(Dev {
            _entry: entry,
            instance,
            pdev,
            device,
            queue,
            bind_queue,
            timestamp_ns: limits.timestamp_period as f64,
            max_allocations: limits.max_memory_allocation_count,
            mem, host, pexe, meshx, pool, fence })
    }

    /// Driver, limits and the properties the port depends on.
    pub fn report(&self) {
        let mut drv = vk::PhysicalDeviceDriverProperties::default();
        let mut hostp = vk::PhysicalDeviceExternalMemoryHostPropertiesEXT::default();
        let mut p13 = vk::PhysicalDeviceVulkan13Properties::default();
        let mut meshp = vk::PhysicalDeviceMeshShaderPropertiesEXT::default();
        let mut p2 =
            vk::PhysicalDeviceProperties2::default().push_next(&mut drv).push_next(&mut hostp).push_next(&mut p13).push_next(&mut meshp);
        unsafe { self.instance.get_physical_device_properties2(self.pdev, &mut p2) };
        let p = p2.properties;
        let s = |c: Result<&std::ffi::CStr, _>| c.map(|c| c.to_string_lossy().into_owned()).unwrap_or_default();
        println!("device      {} ({})", s(p.device_name_as_c_str()), vk_version(p.api_version));
        println!("driver      {} {}", s(drv.driver_name_as_c_str()), s(drv.driver_info_as_c_str()));
        let sp = p.sparse_properties;
        println!(
            "sparse      address space {:#x}, residencyNonResidentStrict {}, alignedMipSize {}",
            p.limits.sparse_address_space_size, sp.residency_non_resident_strict, sp.residency_aligned_mip_size
        );
        println!("host import minImportedHostPointerAlignment {:#x}", hostp.min_imported_host_pointer_alignment);
        println!(
            "subgroups   {}..{} lanes, requiredSubgroupSizeStages {:?}",
            p13.min_subgroup_size, p13.max_subgroup_size, p13.required_subgroup_size_stages
        );
        println!(
            "mesh        maxMeshWorkGroupInvocations {}, maxPreferredMeshWorkGroupInvocations {}, maxMeshOutputVertices {}, \
             prefersLocalInvocationVertexOutput {}, meshOutputPerVertexGranularity {}",
            meshp.max_mesh_work_group_invocations,
            meshp.max_preferred_mesh_work_group_invocations,
            meshp.max_mesh_output_vertices,
            meshp.prefers_local_invocation_vertex_output,
            meshp.mesh_output_per_vertex_granularity
        );
        for i in 0..self.mem.memory_type_count {
            println!("memory      {}", self.type_desc(i));
        }
    }

    pub fn type_desc(&self, i: u32) -> String {
        let t = self.mem.memory_types[i as usize];
        let heap = self.mem.memory_heaps[t.heap_index as usize];
        format!("type {i}: heap {} ({} MiB) {:?}", t.heap_index, heap.size >> 20, t.property_flags)
    }

    pub fn types_desc(&self, bits: u32) -> String {
        (0..self.mem.memory_type_count).filter(|i| bits & (1 << i) != 0).map(|i| self.type_desc(i)).collect::<Vec<_>>().join("; ")
    }

    /// The first type in `bits` with every flag of `want` and none of `avoid`.
    pub fn type_index(&self, bits: u32, want: vk::MemoryPropertyFlags, avoid: vk::MemoryPropertyFlags) -> Option<u32> {
        (0..self.mem.memory_type_count).find(|&i| {
            let f = self.mem.memory_types[i as usize].property_flags;
            bits & (1 << i) != 0 && f.contains(want) && !f.intersects(avoid)
        })
    }

    /// Device memory with device addresses on; `import` makes it from a host pointer instead.
    pub fn alloc(&self, size: u64, ty: u32, import: Option<(vk::ExternalMemoryHandleTypeFlags, *mut u8)>) -> ash::prelude::VkResult<vk::DeviceMemory> {
        let mut fl = vk::MemoryAllocateFlagsInfo::default().flags(vk::MemoryAllocateFlags::DEVICE_ADDRESS);
        let mut imp: vk::ImportMemoryHostPointerInfoEXT;
        let mut ai = vk::MemoryAllocateInfo::default().allocation_size(size).memory_type_index(ty).push_next(&mut fl);
        if let Some((ht, p)) = import {
            imp = vk::ImportMemoryHostPointerInfoEXT::default().handle_type(ht).host_pointer(p as *mut c_void);
            ai = ai.push_next(&mut imp);
        }
        unsafe { self.device.allocate_memory(&ai, None) }
    }

    /// The memory types a host pointer can be imported as (ash 0.38 has no wrapper for this call).
    pub fn host_pointer_types(&self, ht: vk::ExternalMemoryHandleTypeFlags, p: *const u8) -> ash::prelude::VkResult<u32> {
        let mut pp = vk::MemoryHostPointerPropertiesEXT::default();
        unsafe { (self.host.fp().get_memory_host_pointer_properties_ext)(self.device.handle(), ht, p as *const c_void, &mut pp) }
            .result()?;
        Ok(pp.memory_type_bits)
    }

    /// A sparse window of `size` bytes; `handles` are the host-pointer handle types its memory may come from.
    pub fn sparse_window(&self, size: u64, handles: vk::ExternalMemoryHandleTypeFlags) -> ash::prelude::VkResult<vk::Buffer> {
        let mut ext = vk::ExternalMemoryBufferCreateInfo::default().handle_types(handles);
        let mut ci = vk::BufferCreateInfo::default().size(size).flags(SPARSE).usage(WINDOW_USAGE).sharing_mode(vk::SharingMode::EXCLUSIVE);
        if !handles.is_empty() {
            ci = ci.push_next(&mut ext);
        }
        unsafe { self.device.create_buffer(&ci, None) }
    }

    pub fn address(&self, buf: vk::Buffer) -> u64 {
        unsafe { self.device.get_buffer_device_address(&vk::BufferDeviceAddressInfo::default().buffer(buf)) }
    }

    /// One `vkQueueBindSparse` call; with `wait`, also waits for it (umem binds synchronously).
    /// Returns the time of the call (and of the wait).
    pub fn bind(&self, buf: vk::Buffer, binds: &[vk::SparseMemoryBind], wait: bool) -> R<Duration> {
        let info = [vk::SparseBufferMemoryBindInfo::default().buffer(buf).binds(binds)];
        let bi = [vk::BindSparseInfo::default().buffer_binds(&info)];
        let fence = if wait { self.fence } else { vk::Fence::null() };
        let t = Instant::now();
        unsafe {
            self.device.queue_bind_sparse(self.queue, &bi, fence)?;
            if wait {
                self.device.wait_for_fences(&[self.fence], true, u64::MAX)?;
            }
        }
        let el = t.elapsed();
        if wait {
            unsafe { self.device.reset_fences(&[self.fence])? };
        }
        Ok(el)
    }

    /// Waits for everything queued so far, on both queues.
    pub fn idle(&self) -> R<()> {
        unsafe {
            self.device.queue_wait_idle(self.queue)?;
            self.device.queue_wait_idle(self.bind_queue)?;
        }
        Ok(())
    }

    pub fn timeline(&self) -> R<vk::Semaphore> {
        let mut t = vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE).initial_value(0);
        Ok(unsafe { self.device.create_semaphore(&vk::SemaphoreCreateInfo::default().push_next(&mut t), None)? })
    }

    pub fn wait_value(&self, sem: vk::Semaphore, value: u64) -> R<()> {
        let (s, v) = ([sem], [value]);
        unsafe { self.device.wait_semaphores(&vk::SemaphoreWaitInfo::default().semaphores(&s).values(&v), u64::MAX)? };
        Ok(())
    }

    /// A bind on `queue` that waits for `sem >= wait` (0: none) and signals `sem = signal`; no CPU wait.
    #[allow(clippy::too_many_arguments)]
    pub fn bind_async(&self, queue: vk::Queue, buf: vk::Buffer, binds: &[vk::SparseMemoryBind], sem: vk::Semaphore, wait: u64, signal: u64) -> R<()> {
        let info = [vk::SparseBufferMemoryBindInfo::default().buffer(buf).binds(binds)];
        let (ws, wv, ss, sv) = ([sem], [wait], [sem], [signal]);
        let mut tl = vk::TimelineSemaphoreSubmitInfo::default().signal_semaphore_values(&sv);
        let mut bi = vk::BindSparseInfo::default().buffer_binds(&info).signal_semaphores(&ss);
        if wait != 0 {
            tl = tl.wait_semaphore_values(&wv);
            bi = bi.wait_semaphores(&ws);
        }
        unsafe { self.device.queue_bind_sparse(queue, &[bi.push_next(&mut tl)], vk::Fence::null())? };
        Ok(())
    }

    /// Submits a recorded `cb` on the main queue, waiting for `sem >= wait` and signalling `sem = signal`.
    pub fn submit_async(&self, cb: vk::CommandBuffer, sem: vk::Semaphore, wait: u64, signal: u64) -> R<()> {
        let (cbs, ws, wv, ss, sv) = ([cb], [sem], [wait], [sem], [signal]);
        let stages = [vk::PipelineStageFlags::ALL_COMMANDS];
        let mut tl = vk::TimelineSemaphoreSubmitInfo::default().wait_semaphore_values(&wv).signal_semaphore_values(&sv);
        let si = vk::SubmitInfo::default()
            .command_buffers(&cbs)
            .wait_semaphores(&ws)
            .wait_dst_stage_mask(&stages)
            .signal_semaphores(&ss)
            .push_next(&mut tl);
        unsafe { self.device.queue_submit(self.queue, &[si], vk::Fence::null())? };
        Ok(())
    }

    /// Records a reusable command buffer with `f`.
    pub fn record(&self, f: impl FnOnce(vk::CommandBuffer)) -> R<vk::CommandBuffer> {
        unsafe {
            let cb = self.device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default().command_pool(self.pool).level(vk::CommandBufferLevel::PRIMARY).command_buffer_count(1),
            )?[0];
            self.device.begin_command_buffer(cb, &vk::CommandBufferBeginInfo::default())?;
            f(cb);
            self.device.end_command_buffer(cb)?;
            Ok(cb)
        }
    }

    pub fn free_cbs(&self, cbs: &[vk::CommandBuffer]) {
        unsafe { self.device.free_command_buffers(self.pool, cbs) };
    }

    /// Submits a recorded `cb` and waits for it with the fence.
    pub fn run_cb(&self, cb: vk::CommandBuffer) -> R<()> {
        let cbs = [cb];
        unsafe {
            self.device.queue_submit(self.queue, &[vk::SubmitInfo::default().command_buffers(&cbs)], self.fence)?;
            self.device.wait_for_fences(&[self.fence], true, u64::MAX)?;
            self.device.reset_fences(&[self.fence])?;
        }
        Ok(())
    }

    /// GPU time of what `f` records, from two timestamps, in milliseconds.
    pub fn gpu_ms(&self, f: impl FnOnce(vk::CommandBuffer)) -> R<f64> {
        let qp = unsafe {
            self.device.create_query_pool(&vk::QueryPoolCreateInfo::default().query_type(vk::QueryType::TIMESTAMP).query_count(2), None)?
        };
        self.submit(|cb| unsafe {
            self.device.cmd_reset_query_pool(cb, qp, 0, 2);
            self.device.cmd_write_timestamp(cb, vk::PipelineStageFlags::TOP_OF_PIPE, qp, 0);
            f(cb);
            self.device.cmd_write_timestamp(cb, vk::PipelineStageFlags::BOTTOM_OF_PIPE, qp, 1);
        })?;
        let mut t = [0u64; 2];
        unsafe {
            self.device.get_query_pool_results(qp, 0, &mut t, vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT)?;
            self.device.destroy_query_pool(qp, None);
        }
        Ok((t[1] - t[0]) as f64 * self.timestamp_ns / 1e6)
    }

    /// Records with `f`, submits and waits.
    pub fn submit(&self, f: impl FnOnce(vk::CommandBuffer)) -> R<()> {
        unsafe {
            let cb = self.device.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default().command_pool(self.pool).level(vk::CommandBufferLevel::PRIMARY).command_buffer_count(1),
            )?[0];
            self.device.begin_command_buffer(cb, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
            f(cb);
            self.device.end_command_buffer(cb)?;
            let cbs = [cb];
            self.device.queue_submit(self.queue, &[vk::SubmitInfo::default().command_buffers(&cbs)], self.fence)?;
            self.device.wait_for_fences(&[self.fence], true, u64::MAX)?;
            self.device.reset_fences(&[self.fence])?;
            self.device.free_command_buffers(self.pool, &cbs);
        }
        Ok(())
    }

    /// Makes transfer and shader writes visible to the next transfer/shader and to the host.
    pub fn barrier(&self, cb: vk::CommandBuffer) {
        let mb = [vk::MemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::TRANSFER_WRITE | vk::AccessFlags::SHADER_WRITE)
            .dst_access_mask(vk::AccessFlags::TRANSFER_READ | vk::AccessFlags::SHADER_READ | vk::AccessFlags::HOST_READ)];
        let st = vk::PipelineStageFlags::TRANSFER | vk::PipelineStageFlags::COMPUTE_SHADER;
        let src = vk::PipelineStageFlags::ALL_COMMANDS; // mesh-stage writes too
        unsafe { self.device.cmd_pipeline_barrier(cb, src, st | vk::PipelineStageFlags::HOST, vk::DependencyFlags::empty(), &mb, &[], &[]) };
    }

    pub fn module(&self, words: &[u32]) -> R<vk::ShaderModule> {
        Ok(unsafe { self.device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(words), None)? })
    }

    pub fn layout(&self, push_bytes: u32, stages: vk::ShaderStageFlags) -> R<vk::PipelineLayout> {
        let ranges = [vk::PushConstantRange::default().stage_flags(stages).offset(0).size(push_bytes)];
        let mut ci = vk::PipelineLayoutCreateInfo::default();
        if push_bytes != 0 {
            ci = ci.push_constant_ranges(&ranges);
        }
        Ok(unsafe { self.device.create_pipeline_layout(&ci, None)? })
    }

    /// A compute pipeline; `lanes` asks for a required subgroup size.
    pub fn compute(&self, words: &[u32], layout: vk::PipelineLayout, lanes: Option<u32>, flags: vk::PipelineCreateFlags) -> R<vk::Pipeline> {
        let m = self.module(words)?;
        let mut req = vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo::default().required_subgroup_size(lanes.unwrap_or(0));
        let mut st = vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::COMPUTE).module(m).name(c"main");
        if lanes.is_some() {
            st = st.push_next(&mut req);
        }
        let ci = vk::ComputePipelineCreateInfo::default().stage(st).layout(layout).flags(flags);
        let r = unsafe { self.device.create_compute_pipelines(vk::PipelineCache::null(), &[ci], None) };
        unsafe { self.device.destroy_shader_module(m, None) };
        Ok(r.map_err(|(_, e)| e)?[0])
    }
}

/// A host-visible buffer for reading results back.
pub struct HostBuf {
    pub buf: vk::Buffer,
    pub addr: u64,
    mem: vk::DeviceMemory,
    pub ptr: *mut u8,
}

impl HostBuf {
    pub fn new(d: &Dev, size: u64) -> R<HostBuf> {
        unsafe {
            let buf = d.device.create_buffer(
                &vk::BufferCreateInfo::default()
                    .size(size)
                    .usage(
                        vk::BufferUsageFlags::TRANSFER_DST
                            | vk::BufferUsageFlags::TRANSFER_SRC
                            | vk::BufferUsageFlags::STORAGE_BUFFER
                            | vk::BufferUsageFlags::SHADER_DEVICE_ADDRESS,
                    ),
                None,
            )?;
            let req = d.device.get_buffer_memory_requirements(buf);
            let hv = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
            let ty = d
                .type_index(req.memory_type_bits, hv | vk::MemoryPropertyFlags::HOST_CACHED, vk::MemoryPropertyFlags::empty())
                .or_else(|| d.type_index(req.memory_type_bits, hv, vk::MemoryPropertyFlags::empty()))
                .ok_or("no host-visible type")?;
            let mem = d.alloc(req.size, ty, None)?;
            d.device.bind_buffer_memory(buf, mem, 0)?;
            let ptr = d.device.map_memory(mem, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())? as *mut u8;
            Ok(HostBuf { buf, mem, ptr, addr: d.address(buf) })
        }
    }

    pub fn free(self, d: &Dev) {
        unsafe {
            d.device.destroy_buffer(self.buf, None);
            d.device.free_memory(self.mem, None);
        }
    }
}

pub fn sb(at: u64, size: u64, memory: vk::DeviceMemory, memory_offset: u64) -> vk::SparseMemoryBind {
    vk::SparseMemoryBind { resource_offset: at, size, memory, memory_offset, flags: vk::SparseMemoryBindFlags::empty() }
}

fn vk_version(v: u32) -> String {
    format!("Vulkan {}.{}.{}", vk::api_version_major(v), vk::api_version_minor(v), vk::api_version_patch(v))
}
