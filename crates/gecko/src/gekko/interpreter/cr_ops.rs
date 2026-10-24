use crate::gekko::condition::{ConditionField, ConditionRegister};
use crate::gekko::instruction::{Instruction, opcode};
use crate::system::{System, SystemId};

#[inline(always)]
pub fn mcrxr<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(opcode::MCRXR) as u64;
    let xer = ctx.gekko.spr.xer;
    let field = ConditionField::zeroed()
        .with_lt(xer.summary_overflow())
        .with_gt(xer.overflow())
        .with_eq(xer.carry())
        .with_so(false);
    ctx.gekko.cr.set_field(instr.crfd(), field);
    ctx.gekko.spr.xer = xer.with_summary_overflow(false).with_overflow(false).with_carry(false);
}

#[inline(always)]
pub fn cr_ops<const OP: usize, const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(OP) as u64;
    match OP {
        opcode::MTCRF => {
            let crm = instr.crm();
            let rs = ctx.gekko.read_gpr(instr.rs());
            let mut cr = ctx.gekko.cr.raw();
            for i in 0u8..8 {
                if crm & (1 << (7 - i)) != 0 {
                    let shift = (7 - i) * 4;
                    let mask = 0xFu32 << shift;
                    cr = (cr & !mask) | (rs & mask);
                }
            }
            ctx.gekko.cr = ConditionRegister::from(cr);
        }
        opcode::MFCR => {
            ctx.gekko.write_gpr(instr.rd(), ctx.gekko.cr.raw());
        }
        opcode::MCRF => {
            let src = ctx.gekko.cr.get_field(instr.crfs());
            ctx.gekko.cr.set_field(instr.crfd(), src);
        }
        // CR bit operations
        _ => {
            let a = ctx.gekko.cr.get_bit(instr.crba());
            let b = ctx.gekko.cr.get_bit(instr.crbb());
            let result = match OP {
                opcode::CRXOR => a ^ b,
                opcode::CROR => a | b,
                opcode::CRAND => a & b,
                opcode::CREQV => a == b,
                opcode::CRNOR => !(a | b),
                opcode::CRNAND => !(a & b),
                opcode::CRANDC => a & !b,
                opcode::CRORC => a | !b,
                _ => todo!("CR instruction with OP = {OP:#x}"),
            };
            ctx.gekko.cr.set_bit(instr.crbd(), result);
        }
    }
}
