//! Shaders that read title addresses through a software page table (phase 0c): `table[a >> 16]` is
//! the device address of the 64 KiB page behind title address `a`. Push constants for all of them:
//! `{u64 table, u64 base (title address), u64 out, u32 arg}`, 64 lanes.

use rspirv::binary::Assemble;
use rspirv::dr::{Builder, Operand};
use rspirv::spirv::{
    AddressingModel, BuiltIn, Capability, Decoration, ExecutionMode, ExecutionModel, FunctionControl, MemoryAccess, MemoryModel,
    SelectionControl, StorageClass,
};

type Built = Result<Vec<u32>, rspirv::dr::Error>;
type E = rspirv::dr::Error;

/// Test 4's stream through the table (`arg` = threads per row).
pub fn stream() -> Vec<u32> {
    build(Kind::Stream).expect("SPIR-V builder")
}

/// Test 4's chase through the table (`arg` = lines between chain starts).
pub fn chase(steps: u32) -> Vec<u32> {
    build(Kind::Chase(steps)).expect("SPIR-V builder")
}

/// Reads the u32 at title address `base` and stores it to `out + 4 arg`.
pub fn read_one() -> Vec<u32> {
    build(Kind::ReadOne).expect("SPIR-V builder")
}

enum Kind {
    Stream,
    Chase(u32),
    ReadOne,
}

struct T {
    b: Builder,
    u64t: u32,
    psb_u32: u32,
    psb_u64: u32,
    table: u32,
    mask: u32,
    c16: u32,
    c8: u32,
}

impl T {
    /// The device address behind title address `a` (u64).
    fn translate(&mut self, a: u32) -> Result<u32, E> {
        let b = &mut self.b;
        let idx = b.shift_right_logical(self.u64t, None, a, self.c16)?;
        let eo = b.i_mul(self.u64t, None, idx, self.c8)?;
        let ea = b.i_add(self.u64t, None, self.table, eo)?;
        let ep = b.convert_u_to_ptr(self.psb_u64, None, ea)?;
        let e = b.load(self.u64t, None, ep, Some(MemoryAccess::ALIGNED), [Operand::LiteralBit32(8)])?;
        let lo = b.bitwise_and(self.u64t, None, a, self.mask)?;
        b.i_add(self.u64t, None, e, lo)
    }
}

fn build(kind: Kind) -> Built {
    let mut b = Builder::new();
    b.set_version(1, 5);
    for c in [Capability::Shader, Capability::Int64, Capability::PhysicalStorageBufferAddresses] {
        b.capability(c);
    }
    b.memory_model(AddressingModel::PhysicalStorageBuffer64, MemoryModel::GLSL450);
    let void = b.type_void();
    let u32t = b.type_int(32, 0);
    let u64t = b.type_int(64, 0);
    let v3 = b.type_vector(u32t, 3);
    let in_v3 = b.type_pointer(None, StorageClass::Input, v3);
    let gid = b.variable(in_v3, None, StorageClass::Input, None);
    b.decorate(gid, Decoration::BuiltIn, [Operand::BuiltIn(BuiltIn::GlobalInvocationId)]);
    let pc_t = b.type_struct([u64t, u64t, u64t, u32t]);
    b.decorate(pc_t, Decoration::Block, []);
    for (m, off) in [(0u32, 0u32), (1, 8), (2, 16), (3, 24)] {
        b.member_decorate(pc_t, m, Decoration::Offset, [Operand::LiteralBit32(off)]);
    }
    let pc_ptr = b.type_pointer(None, StorageClass::PushConstant, pc_t);
    let pc = b.variable(pc_ptr, None, StorageClass::PushConstant, None);
    let pc_u64 = b.type_pointer(None, StorageClass::PushConstant, u64t);
    let pc_u32 = b.type_pointer(None, StorageClass::PushConstant, u32t);
    let psb_u32 = b.type_pointer(None, StorageClass::PhysicalStorageBuffer, u32t);
    let psb_u64 = b.type_pointer(None, StorageClass::PhysicalStorageBuffer, u64t);
    let idx: Vec<u32> = (0..4).map(|i| b.constant_bit32(u32t, i)).collect();
    let mask = b.constant_bit64(u64t, 0xffff);
    let c16 = b.constant_bit64(u64t, 16);
    let c8 = b.constant_bit64(u64t, 8);
    let c4 = b.constant_bit64(u64t, 4);
    let c64 = b.constant_bit64(u64t, 64);
    let fnty = b.type_function(void, []);
    let f = b.begin_function(void, None, FunctionControl::NONE, fnty)?;
    b.begin_block(None)?;
    let field = |b: &mut Builder, i: usize, ty: u32, pty: u32| -> Result<u32, E> {
        let p = b.access_chain(pty, None, pc, [idx[i]])?;
        b.load(ty, None, p, None, [])
    };
    let table = field(&mut b, 0, u64t, pc_u64)?;
    let base = field(&mut b, 1, u64t, pc_u64)?;
    let out = field(&mut b, 2, u64t, pc_u64)?;
    let arg = field(&mut b, 3, u32t, pc_u32)?;
    let mut t = T { b, u64t, psb_u32, psb_u64, table, mask, c16, c8 };
    let g = t.b.load(v3, None, gid, None, [])?;
    let x = t.b.composite_extract(u32t, None, g, [0])?;
    match kind {
        Kind::Stream => {
            let uv4 = t.b.type_vector(u32t, 4);
            let psb_v4 = t.b.type_pointer(None, StorageClass::PhysicalStorageBuffer, uv4);
            let boolt = t.b.type_bool();
            let magic = t.b.constant_bit32(u32t, 0xdead_beef);
            let c16b = t.b.constant_bit64(u64t, 16);
            let y = t.b.composite_extract(u32t, None, g, [1])?;
            let x64 = t.b.u_convert(u64t, None, x)?;
            let y64 = t.b.u_convert(u64t, None, y)?;
            let row = t.b.u_convert(u64t, None, arg)?;
            let yr = t.b.i_mul(u64t, None, y64, row)?;
            let n = t.b.i_add(u64t, None, yr, x64)?;
            let off = t.b.i_mul(u64t, None, n, c16b)?;
            let a = t.b.i_add(u64t, None, base, off)?;
            let pa = t.translate(a)?;
            let p = t.b.convert_u_to_ptr(psb_v4, None, pa)?;
            let v = t.b.load(uv4, None, p, Some(MemoryAccess::ALIGNED), [Operand::LiteralBit32(16)])?;
            let mut acc = t.b.composite_extract(u32t, None, v, [0])?;
            for k in 1..4 {
                let e = t.b.composite_extract(u32t, None, v, [k])?;
                acc = t.b.bitwise_xor(u32t, None, acc, e)?;
            }
            let hit = t.b.i_equal(boolt, None, acc, magic)?;
            let (then_l, merge_l) = (t.b.id(), t.b.id());
            t.b.selection_merge(merge_l, SelectionControl::NONE)?;
            t.b.branch_conditional(hit, then_l, merge_l, [])?;
            t.b.begin_block(Some(then_l))?;
            store_at(&mut t, out, n, c4, acc)?;
            t.b.branch(merge_l)?;
            t.b.begin_block(Some(merge_l))?;
        }
        Kind::Chase(steps) => {
            let mut line = t.b.i_mul(u32t, None, x, arg)?;
            for _ in 0..steps {
                let l64 = t.b.u_convert(u64t, None, line)?;
                let off = t.b.i_mul(u64t, None, l64, c64)?;
                let a = t.b.i_add(u64t, None, base, off)?;
                let pa = t.translate(a)?;
                let p = t.b.convert_u_to_ptr(psb_u32, None, pa)?;
                line = t.b.load(u32t, None, p, Some(MemoryAccess::ALIGNED), [Operand::LiteralBit32(4)])?;
            }
            let x64 = t.b.u_convert(u64t, None, x)?;
            store_at(&mut t, out, x64, c4, line)?;
        }
        Kind::ReadOne => {
            let pa = t.translate(base)?;
            let p = t.b.convert_u_to_ptr(psb_u32, None, pa)?;
            let v = t.b.load(u32t, None, p, Some(MemoryAccess::ALIGNED), [Operand::LiteralBit32(4)])?;
            let a64 = t.b.u_convert(u64t, None, arg)?;
            store_at(&mut t, out, a64, c4, v)?;
        }
    }
    let mut b = t.b;
    b.ret()?;
    b.end_function()?;
    b.entry_point(ExecutionModel::GLCompute, f, "main", [gid, pc]);
    b.execution_mode(f, ExecutionMode::LocalSize, [64, 1, 1]);
    Ok(b.module().assemble())
}

/// `*(u32 *)(out + n * c4) = v`.
fn store_at(t: &mut T, out: u32, n: u32, c4: u32, v: u32) -> Result<(), E> {
    let oo = t.b.i_mul(t.u64t, None, n, c4)?;
    let oa = t.b.i_add(t.u64t, None, out, oo)?;
    let op = t.b.convert_u_to_ptr(t.psb_u32, None, oa)?;
    t.b.store(op, v, Some(MemoryAccess::ALIGNED), [Operand::LiteralBit32(4)])
}
