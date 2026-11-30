//! The probe's shaders, built as SPIR-V in code (no glslc/dxc on the machine).

use rspirv::binary::Assemble;
use rspirv::dr::{Builder, Operand};
use rspirv::spirv::{
    AddressingModel, BuiltIn, Capability, Decoration, ExecutionMode, ExecutionModel, FunctionControl, GroupOperation, MemoryAccess,
    MemoryModel, Scope, StorageClass,
};

type Built = Result<Vec<u32>, rspirv::dr::Error>;

/// Compute, 64 lanes: `dst[i] = src[i] * 3 + 7`, with `src`, `dst` raw device addresses in push
/// constants `{u64 src, u64 dst}` (how translated shaders read title memory: by address).
/// With `reduce`, `src[i]` is first summed over the subgroup (a subgroup op, so the wave size matters).
pub fn bda_compute(reduce: bool) -> Vec<u32> {
    build_bda(reduce).expect("SPIR-V builder")
}

/// Mesh shader of `local` lanes writing one position per lane, from a subgroup sum with `reduce`.
pub fn mesh(local: u32, reduce: bool) -> Vec<u32> {
    build_mesh(local, reduce).expect("SPIR-V builder")
}

/// Writes, per lane `i` of a `local`-lane group, `dst[2i] = SubgroupSize` and `dst[2i+1] =` the
/// subgroup sum of 1 (the lanes really running together). `dst` is a device address in push constants.
/// As a mesh shader (no outputs) with `mesh`, else as compute.
pub fn wave_probe(mesh: bool, local: u32) -> Vec<u32> {
    build_wave_probe(mesh, local).expect("SPIR-V builder")
}

fn build_wave_probe(mesh: bool, local: u32) -> Built {
    let mut b = Builder::new();
    b.set_version(1, 5);
    b.capability(if mesh { Capability::MeshShadingEXT } else { Capability::Shader });
    for c in [Capability::Int64, Capability::PhysicalStorageBufferAddresses, Capability::GroupNonUniform, Capability::GroupNonUniformArithmetic] {
        b.capability(c);
    }
    if mesh {
        b.extension("SPV_EXT_mesh_shader");
    }
    b.memory_model(AddressingModel::PhysicalStorageBuffer64, MemoryModel::GLSL450);
    let void = b.type_void();
    let u32t = b.type_int(32, 0);
    let u64t = b.type_int(64, 0);
    let in_u32 = b.type_pointer(None, StorageClass::Input, u32t);
    let lidx = b.variable(in_u32, None, StorageClass::Input, None);
    b.decorate(lidx, Decoration::BuiltIn, [Operand::BuiltIn(BuiltIn::LocalInvocationIndex)]);
    let sgs = b.variable(in_u32, None, StorageClass::Input, None);
    b.decorate(sgs, Decoration::BuiltIn, [Operand::BuiltIn(BuiltIn::SubgroupSize)]);
    let pc_t = b.type_struct([u64t]);
    b.decorate(pc_t, Decoration::Block, []);
    b.member_decorate(pc_t, 0, Decoration::Offset, [Operand::LiteralBit32(0)]);
    let pc_ptr = b.type_pointer(None, StorageClass::PushConstant, pc_t);
    let pc = b.variable(pc_ptr, None, StorageClass::PushConstant, None);
    let pc_u64 = b.type_pointer(None, StorageClass::PushConstant, u64t);
    let psb_u32 = b.type_pointer(None, StorageClass::PhysicalStorageBuffer, u32t);
    let c0 = b.constant_bit32(u32t, 0);
    let c1 = b.constant_bit32(u32t, 1);
    let c8 = b.constant_bit64(u64t, 8);
    let c4 = b.constant_bit64(u64t, 4);
    let subgroup = b.constant_bit32(u32t, Scope::Subgroup as u32);
    let fnty = b.type_function(void, []);
    let f = b.begin_function(void, None, FunctionControl::NONE, fnty)?;
    b.begin_block(None)?;
    if mesh {
        b.set_mesh_outputs_ext(c0, c0)?;
    }
    let i = b.load(u32t, None, lidx, None, [])?;
    let s = b.load(u32t, None, sgs, None, [])?;
    let n = b.group_non_uniform_i_add(u32t, None, subgroup, GroupOperation::Reduce, c1, None)?;
    let i64v = b.u_convert(u64t, None, i)?;
    let off = b.i_mul(u64t, None, i64v, c8)?;
    let dp = b.access_chain(pc_u64, None, pc, [c0])?;
    let dst = b.load(u64t, None, dp, None, [])?;
    let a0 = b.i_add(u64t, None, dst, off)?;
    let p0 = b.convert_u_to_ptr(psb_u32, None, a0)?;
    b.store(p0, s, Some(MemoryAccess::ALIGNED), [Operand::LiteralBit32(4)])?;
    let a1 = b.i_add(u64t, None, a0, c4)?;
    let p1 = b.convert_u_to_ptr(psb_u32, None, a1)?;
    b.store(p1, n, Some(MemoryAccess::ALIGNED), [Operand::LiteralBit32(4)])?;
    b.ret()?;
    b.end_function()?;
    b.entry_point(if mesh { ExecutionModel::MeshEXT } else { ExecutionModel::GLCompute }, f, "main", [lidx, sgs, pc]);
    b.execution_mode(f, ExecutionMode::LocalSize, [local, 1, 1]);
    if mesh {
        b.execution_mode(f, ExecutionMode::OutputVertices, [1]);
        b.execution_mode(f, ExecutionMode::OutputPrimitivesEXT, [1]);
        b.execution_mode(f, ExecutionMode::OutputTrianglesEXT, []);
    }
    Ok(b.module().assemble())
}

pub fn frag() -> Vec<u32> {
    build_frag().expect("SPIR-V builder")
}

fn build_bda(reduce: bool) -> Built {
    let mut b = Builder::new();
    b.set_version(1, 5);
    b.capability(Capability::Shader);
    b.capability(Capability::Int64);
    b.capability(Capability::PhysicalStorageBufferAddresses);
    if reduce {
        b.capability(Capability::GroupNonUniform);
        b.capability(Capability::GroupNonUniformArithmetic);
    }
    b.memory_model(AddressingModel::PhysicalStorageBuffer64, MemoryModel::GLSL450);
    let void = b.type_void();
    let u32t = b.type_int(32, 0);
    let u64t = b.type_int(64, 0);
    let v3 = b.type_vector(u32t, 3);
    let in_v3 = b.type_pointer(None, StorageClass::Input, v3);
    let gid = b.variable(in_v3, None, StorageClass::Input, None);
    b.decorate(gid, Decoration::BuiltIn, [Operand::BuiltIn(BuiltIn::GlobalInvocationId)]);
    let pc_t = b.type_struct([u64t, u64t]);
    b.decorate(pc_t, Decoration::Block, []);
    b.member_decorate(pc_t, 0, Decoration::Offset, [Operand::LiteralBit32(0)]);
    b.member_decorate(pc_t, 1, Decoration::Offset, [Operand::LiteralBit32(8)]);
    let pc_ptr = b.type_pointer(None, StorageClass::PushConstant, pc_t);
    let pc = b.variable(pc_ptr, None, StorageClass::PushConstant, None);
    let pc_u64 = b.type_pointer(None, StorageClass::PushConstant, u64t);
    let psb_u32 = b.type_pointer(None, StorageClass::PhysicalStorageBuffer, u32t);
    let c0 = b.constant_bit32(u32t, 0);
    let c1 = b.constant_bit32(u32t, 1);
    let c3 = b.constant_bit32(u32t, 3);
    let c7 = b.constant_bit32(u32t, 7);
    let c4 = b.constant_bit64(u64t, 4);
    let subgroup = b.constant_bit32(u32t, Scope::Subgroup as u32);
    let fnty = b.type_function(void, []);
    let f = b.begin_function(void, None, FunctionControl::NONE, fnty)?;
    b.begin_block(None)?;
    let g = b.load(v3, None, gid, None, [])?;
    let i = b.composite_extract(u32t, None, g, [0])?;
    let i64v = b.u_convert(u64t, None, i)?;
    let off = b.i_mul(u64t, None, i64v, c4)?;
    let sp = b.access_chain(pc_u64, None, pc, [c0])?;
    let src = b.load(u64t, None, sp, None, [])?;
    let dp = b.access_chain(pc_u64, None, pc, [c1])?;
    let dst = b.load(u64t, None, dp, None, [])?;
    let sa = b.i_add(u64t, None, src, off)?;
    let sptr = b.convert_u_to_ptr(psb_u32, None, sa)?;
    let mut v = b.load(u32t, None, sptr, Some(MemoryAccess::ALIGNED), [Operand::LiteralBit32(4)])?;
    if reduce {
        v = b.group_non_uniform_i_add(u32t, None, subgroup, GroupOperation::Reduce, v, None)?;
    }
    let m = b.i_mul(u32t, None, v, c3)?;
    let r = b.i_add(u32t, None, m, c7)?;
    let da = b.i_add(u64t, None, dst, off)?;
    let dptr = b.convert_u_to_ptr(psb_u32, None, da)?;
    b.store(dptr, r, Some(MemoryAccess::ALIGNED), [Operand::LiteralBit32(4)])?;
    b.ret()?;
    b.end_function()?;
    b.entry_point(ExecutionModel::GLCompute, f, "main", [gid, pc]);
    b.execution_mode(f, ExecutionMode::LocalSize, [64, 1, 1]);
    Ok(b.module().assemble())
}

fn build_mesh(local: u32, reduce: bool) -> Built {
    let mut b = Builder::new();
    b.set_version(1, 5);
    b.capability(Capability::MeshShadingEXT);
    if reduce {
        b.capability(Capability::GroupNonUniform);
        b.capability(Capability::GroupNonUniformArithmetic);
    }
    b.extension("SPV_EXT_mesh_shader");
    b.memory_model(AddressingModel::Logical, MemoryModel::GLSL450);
    let void = b.type_void();
    let u32t = b.type_int(32, 0);
    let f32t = b.type_float(32);
    let v4f = b.type_vector(f32t, 4);
    let uv3 = b.type_vector(u32t, 3);
    let n = b.constant_bit32(u32t, local);
    let c0 = b.constant_bit32(u32t, 0);
    let f0 = b.constant_bit32(f32t, 0f32.to_bits());
    let f1 = b.constant_bit32(f32t, 1f32.to_bits());
    let subgroup = b.constant_bit32(u32t, Scope::Subgroup as u32);
    let pos_arr = b.type_array(v4f, n);
    let pos_ptr = b.type_pointer(None, StorageClass::Output, pos_arr);
    let pos = b.variable(pos_ptr, None, StorageClass::Output, None);
    b.decorate(pos, Decoration::BuiltIn, [Operand::BuiltIn(BuiltIn::Position)]);
    let idx_arr = b.type_array(uv3, n);
    let idx_ptr = b.type_pointer(None, StorageClass::Output, idx_arr);
    let idx = b.variable(idx_ptr, None, StorageClass::Output, None);
    b.decorate(idx, Decoration::BuiltIn, [Operand::BuiltIn(BuiltIn::PrimitiveTriangleIndicesEXT)]);
    let in_u32 = b.type_pointer(None, StorageClass::Input, u32t);
    let lidx = b.variable(in_u32, None, StorageClass::Input, None);
    b.decorate(lidx, Decoration::BuiltIn, [Operand::BuiltIn(BuiltIn::LocalInvocationIndex)]);
    let out_v4 = b.type_pointer(None, StorageClass::Output, v4f);
    let fnty = b.type_function(void, []);
    let f = b.begin_function(void, None, FunctionControl::NONE, fnty)?;
    b.begin_block(None)?;
    b.set_mesh_outputs_ext(n, c0)?;
    let i = b.load(u32t, None, lidx, None, [])?;
    let v = if reduce { b.group_non_uniform_i_add(u32t, None, subgroup, GroupOperation::Reduce, i, None)? } else { i };
    let fv = b.convert_u_to_f(f32t, None, v)?;
    let vec = b.composite_construct(v4f, None, [fv, f0, f0, f1])?;
    let p = b.access_chain(out_v4, None, pos, [i])?;
    b.store(p, vec, None, [])?;
    b.ret()?;
    b.end_function()?;
    b.entry_point(ExecutionModel::MeshEXT, f, "main", [pos, idx, lidx]);
    b.execution_mode(f, ExecutionMode::LocalSize, [local, 1, 1]);
    b.execution_mode(f, ExecutionMode::OutputVertices, [local]);
    b.execution_mode(f, ExecutionMode::OutputPrimitivesEXT, [local]);
    b.execution_mode(f, ExecutionMode::OutputTrianglesEXT, []);
    Ok(b.module().assemble())
}

fn build_frag() -> Built {
    let mut b = Builder::new();
    b.set_version(1, 5);
    b.capability(Capability::Shader);
    b.memory_model(AddressingModel::Logical, MemoryModel::GLSL450);
    let void = b.type_void();
    let fnty = b.type_function(void, []);
    let f = b.begin_function(void, None, FunctionControl::NONE, fnty)?;
    b.begin_block(None)?;
    b.ret()?;
    b.end_function()?;
    b.entry_point(ExecutionModel::Fragment, f, "main", []);
    b.execution_mode(f, ExecutionMode::OriginUpperLeft, []);
    Ok(b.module().assemble())
}
