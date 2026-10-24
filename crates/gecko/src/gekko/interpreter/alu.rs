use crate::gekko::instruction::{Instruction, opcode};
use crate::system::{System, SystemId};

#[inline(always)]
fn set_overflow<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, overflow: bool) {
    ctx.gekko.spr.xer = ctx
        .gekko
        .spr
        .xer
        .with_overflow(overflow)
        .with_summary_overflow(ctx.gekko.spr.xer.summary_overflow() || overflow);
}

#[inline(always)]
fn add_overflow(a: u32, b: u32, result: u32) -> bool {
    (((a ^ result) & (b ^ result)) >> 31) != 0
}

#[inline(always)]
pub fn alu<const OP: usize, const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(OP) as u64;
    match OP {
        opcode::ADDX => {
            let a = ctx.gekko.read_gpr(instr.ra());
            let b = ctx.gekko.read_gpr(instr.rb());
            let res = a.wrapping_add(b);
            ctx.gekko.write_gpr(instr.rd(), res);
            if instr.oe() {
                set_overflow(ctx, add_overflow(a, b, res));
            }
            if instr.rc() {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::ADDI | opcode::ADDIS => {
            let ra = ctx.gekko.read_gpr_or_zero(instr.ra());
            let simm = if OP == opcode::ADDIS {
                instr.simm() << 16
            } else {
                instr.simm()
            };
            ctx.gekko.write_gpr(instr.rd(), ra.wrapping_add_signed(simm));
        }
        opcode::ORI | opcode::ORIS => {
            let imm = if OP == opcode::ORIS {
                (instr.uimm() as u32) << 16
            } else {
                instr.uimm() as u32
            };
            ctx.gekko.write_gpr(instr.ra(), ctx.gekko.read_gpr(instr.rs()) | imm);
        }
        opcode::XORI | opcode::XORIS => {
            let imm = if OP == opcode::XORIS {
                (instr.uimm() as u32) << 16
            } else {
                instr.uimm() as u32
            };
            ctx.gekko.write_gpr(instr.ra(), ctx.gekko.read_gpr(instr.rs()) ^ imm);
        }
        opcode::ANDI_DOT | opcode::ANDIS_DOT => {
            let mask = if OP == opcode::ANDIS_DOT {
                (instr.uimm() as u32) << 16
            } else {
                instr.uimm() as u32
            };
            let val = ctx.gekko.read_gpr(instr.rs()) & mask;
            ctx.gekko.write_gpr(instr.ra(), val);
            ctx.gekko.update_cr0(val);
        }
        opcode::SUBFX => {
            let a = !ctx.gekko.read_gpr(instr.ra());
            let b = ctx.gekko.read_gpr(instr.rb());
            let res = a.wrapping_add(b).wrapping_add(1);
            ctx.gekko.write_gpr(instr.rd(), res);
            if instr.oe() {
                set_overflow(ctx, add_overflow(a, b, res));
            }
            if instr.rc() {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::NEGX => {
            let a = ctx.gekko.read_gpr(instr.ra());
            let res = (!a).wrapping_add(1);
            ctx.gekko.write_gpr(instr.rd(), res);
            if instr.oe() {
                set_overflow(ctx, a == 0x8000_0000);
            }
            if instr.rc() {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::ADDCX => {
            let ra = ctx.gekko.read_gpr(instr.ra());
            let rb = ctx.gekko.read_gpr(instr.rb());
            let (res, carry) = ra.overflowing_add(rb);
            ctx.gekko.write_gpr(instr.rd(), res);
            ctx.gekko.spr.xer = ctx.gekko.spr.xer.with_carry(carry);
            if instr.oe() {
                set_overflow(ctx, add_overflow(ra, rb, res));
            }
            if instr.rc() {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::SUBFCX => {
            let ra = ctx.gekko.read_gpr(instr.ra());
            let rb = ctx.gekko.read_gpr(instr.rb());
            let res = rb.wrapping_sub(ra);
            ctx.gekko.spr.xer = ctx.gekko.spr.xer.with_carry(rb >= ra);
            ctx.gekko.write_gpr(instr.rd(), res);
            if instr.oe() {
                set_overflow(ctx, add_overflow(!ra, rb, res));
            }
            if instr.rc() {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::ADDEX => {
            let ra = ctx.gekko.read_gpr(instr.ra());
            let rb = ctx.gekko.read_gpr(instr.rb());
            let ca = ctx.gekko.spr.xer.carry() as u32;
            let (t1, c1) = ra.overflowing_add(rb);
            let (res, c2) = t1.overflowing_add(ca);
            ctx.gekko.write_gpr(instr.rd(), res);
            ctx.gekko.spr.xer = ctx.gekko.spr.xer.with_carry(c1 || c2);
            if instr.oe() {
                set_overflow(ctx, add_overflow(ra, rb, res));
            }
            if instr.rc() {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::SUBFEX => {
            let ra = ctx.gekko.read_gpr(instr.ra());
            let rb = ctx.gekko.read_gpr(instr.rb());
            let ca = ctx.gekko.spr.xer.carry() as u32;
            let (t1, c1) = (!ra).overflowing_add(rb);
            let (res, c2) = t1.overflowing_add(ca);
            ctx.gekko.write_gpr(instr.rd(), res);
            ctx.gekko.spr.xer = ctx.gekko.spr.xer.with_carry(c1 || c2);
            if instr.oe() {
                set_overflow(ctx, add_overflow(!ra, rb, res));
            }
            if instr.rc() {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::ADDZEX => {
            let ra = ctx.gekko.read_gpr(instr.ra());
            let ca = ctx.gekko.spr.xer.carry() as u32;
            let (res, carry) = ra.overflowing_add(ca);
            ctx.gekko.write_gpr(instr.rd(), res);
            ctx.gekko.spr.xer = ctx.gekko.spr.xer.with_carry(carry);
            if instr.oe() {
                set_overflow(ctx, add_overflow(ra, 0, res));
            }
            if instr.rc() {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::SUBFZEX => {
            let ra = ctx.gekko.read_gpr(instr.ra());
            let ca = ctx.gekko.spr.xer.carry() as u32;
            let (res, carry) = (!ra).overflowing_add(ca);
            ctx.gekko.write_gpr(instr.rd(), res);
            ctx.gekko.spr.xer = ctx.gekko.spr.xer.with_carry(carry);
            if instr.oe() {
                set_overflow(ctx, add_overflow(!ra, 0, res));
            }
            if instr.rc() {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::ADDMEX => {
            let ra = ctx.gekko.read_gpr(instr.ra());
            let ca = ctx.gekko.spr.xer.carry() as u32;
            let (t1, c1) = ra.overflowing_add(ca);
            let (res, c2) = t1.overflowing_add(0xFFFF_FFFF);
            ctx.gekko.write_gpr(instr.rd(), res);
            ctx.gekko.spr.xer = ctx.gekko.spr.xer.with_carry(c1 || c2);
            if instr.oe() {
                set_overflow(ctx, add_overflow(ra, 0xFFFF_FFFF, res));
            }
            if instr.rc() {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::SUBFMEX => {
            let ra = ctx.gekko.read_gpr(instr.ra());
            let ca = ctx.gekko.spr.xer.carry() as u32;
            let (t1, c1) = (!ra).overflowing_add(ca);
            let (res, c2) = t1.overflowing_add(0xFFFF_FFFF);
            ctx.gekko.write_gpr(instr.rd(), res);
            ctx.gekko.spr.xer = ctx.gekko.spr.xer.with_carry(c1 || c2);
            if instr.oe() {
                set_overflow(ctx, add_overflow(!ra, 0xFFFF_FFFF, res));
            }
            if instr.rc() {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::MULLWX => {
            let full = (ctx.gekko.read_gpr(instr.ra()) as i32 as i64)
                .wrapping_mul(ctx.gekko.read_gpr(instr.rb()) as i32 as i64);
            let res = full as u32;
            ctx.gekko.write_gpr(instr.rd(), res);
            if instr.oe() {
                set_overflow(ctx, full < i32::MIN as i64 || full > i32::MAX as i64);
            }
            if instr.rc() {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::DIVWUX => {
            let ra = ctx.gekko.read_gpr(instr.ra());
            let rb = ctx.gekko.read_gpr(instr.rb());
            let res = if rb == 0 { 0 } else { ra / rb };
            ctx.gekko.write_gpr(instr.rd(), res);
            if instr.oe() {
                set_overflow(ctx, rb == 0);
            }
            if instr.rc() {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::DIVWX => {
            let ra = ctx.gekko.read_gpr(instr.ra()) as i32;
            let rb = ctx.gekko.read_gpr(instr.rb()) as i32;
            let res = if rb == 0 || (ra == i32::MIN && rb == -1) {
                if ra < 0 { u32::MAX } else { 0 }
            } else {
                (ra / rb) as u32
            };
            ctx.gekko.write_gpr(instr.rd(), res);
            if instr.oe() {
                set_overflow(ctx, rb == 0 || (ra == i32::MIN && rb == -1));
            }
            if instr.rc() {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::MULHWUX => {
            let res = ((ctx.gekko.read_gpr(instr.ra()) as u64 * ctx.gekko.read_gpr(instr.rb()) as u64) >> 32) as u32;
            ctx.gekko.write_gpr(instr.rd(), res);
            if instr.rc() {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::MULHWX => {
            let res = ((ctx.gekko.read_gpr(instr.ra()) as i32 as i64 * ctx.gekko.read_gpr(instr.rb()) as i32 as i64)
                >> 32) as u32;
            ctx.gekko.write_gpr(instr.rd(), res);
            if instr.rc() {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::SUBFIC => {
            let ra = ctx.gekko.read_gpr(instr.ra());
            let simm = instr.simm() as u32;
            ctx.gekko.write_gpr(instr.rd(), simm.wrapping_sub(ra));
            ctx.gekko.spr.xer = ctx.gekko.spr.xer.with_carry(simm >= ra);
        }
        opcode::ADDIC | opcode::ADDIC_DOT => {
            let ra = ctx.gekko.read_gpr(instr.ra());
            let (res, carry) = ra.overflowing_add(instr.simm() as u32);
            ctx.gekko.write_gpr(instr.rd(), res);
            ctx.gekko.spr.xer = ctx.gekko.spr.xer.with_carry(carry);
            if OP == opcode::ADDIC_DOT {
                ctx.gekko.update_cr0(res);
            }
        }
        opcode::MULLI => {
            let res = (ctx.gekko.read_gpr(instr.ra()) as i32 as i64).wrapping_mul(instr.simm() as i64) as u32;
            ctx.gekko.write_gpr(instr.rd(), res);
        }
        _ => todo!("ALU instruction with OP = {OP:#x}"),
    }
}

#[inline(always)]
pub fn logical<const OP: usize, const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(OP) as u64;
    let rs = ctx.gekko.read_gpr(instr.rs());
    let rb = ctx.gekko.read_gpr(instr.rb());

    let res = match OP {
        opcode::ANDX => rs & rb,
        opcode::ORX => rs | rb,
        opcode::XORX => rs ^ rb,
        opcode::NANDX => !(rs & rb),
        opcode::NORX => !(rs | rb),
        opcode::ANDCX => rs & !rb,
        opcode::ORCX => rs | !rb,
        opcode::EQVX => !(rs ^ rb),
        opcode::SLWX => {
            let sh = rb & 0x3F;
            if sh >= 32 { 0 } else { rs << sh }
        }
        opcode::SRWX => {
            let sh = rb & 0x3F;
            if sh >= 32 { 0 } else { rs >> sh }
        }
        opcode::SRAWX => {
            let sh = rb & 0x3F;
            let signed = rs as i32;
            if sh >= 32 {
                ctx.gekko.spr.xer = ctx.gekko.spr.xer.with_carry(signed < 0);
                (signed >> 31) as u32
            } else if sh == 0 {
                ctx.gekko.spr.xer = ctx.gekko.spr.xer.with_carry(false);
                rs
            } else {
                let mask = (1u32 << sh) - 1;
                ctx.gekko.spr.xer = ctx.gekko.spr.xer.with_carry(signed < 0 && (rs & mask) != 0);
                (signed >> sh) as u32
            }
        }
        opcode::SRAWIX => {
            let sh = instr.sh() as u32;
            let signed = rs as i32;
            if sh == 0 {
                ctx.gekko.spr.xer = ctx.gekko.spr.xer.with_carry(false);
                rs
            } else {
                let mask = (1u32 << sh) - 1;
                ctx.gekko.spr.xer = ctx.gekko.spr.xer.with_carry(signed < 0 && (rs & mask) != 0);
                (signed >> sh) as u32
            }
        }
        opcode::CNTLZWX => rs.leading_zeros(),
        opcode::EXTSHX => rs as i16 as i32 as u32,
        opcode::EXTSBX => rs as i8 as i32 as u32,
        _ => todo!("Logical instruction with OP = {OP:#x}"),
    };

    ctx.gekko.write_gpr(instr.ra(), res);
    if instr.rc() {
        ctx.gekko.update_cr0(res);
    }
}
