use crate::gekko::condition::BranchControl;
use crate::gekko::instruction::{Instruction, opcode};
use crate::system::{System, SystemId};

#[inline(always)]
pub fn branch<const OP: usize, const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(OP) as u64;
    match OP {
        opcode::BX => {
            ctx.gekko.nia = if instr.aa() {
                instr.li() as u32
            } else {
                ctx.gekko.cia.wrapping_add_signed(instr.li() as i32)
            };
            if instr.lk() {
                ctx.gekko.spr.lr = ctx.gekko.cia.wrapping_add(4);
            }
        }
        opcode::BCX => {
            let ctrl = BranchControl::from_bo(instr.bo());
            tracing::trace!("Branch control: {ctrl:?}");

            if ctrl.should_decrement_ctr() {
                ctx.gekko.spr.ctr = ctx.gekko.spr.ctr.wrapping_sub(1);
            }

            let condition = ctx.gekko.cr.get_bit(instr.bi());
            if !ctrl.should_branch(ctx.gekko.spr.ctr, condition) {
                return;
            }

            ctx.gekko.nia = if instr.aa() {
                instr.bd() as u32
            } else {
                ctx.gekko.cia.wrapping_add_signed(instr.bd() as i32)
            };
            if instr.lk() {
                ctx.gekko.spr.lr = ctx.gekko.cia.wrapping_add(4);
            }
        }
        opcode::BCLRX => {
            let ctrl = BranchControl::from_bo(instr.bo());
            tracing::trace!("Branch control: {ctrl:?}");

            if ctrl.should_decrement_ctr() {
                ctx.gekko.spr.ctr = ctx.gekko.spr.ctr.wrapping_sub(1);
            }

            let condition = ctx.gekko.cr.get_bit(instr.bi());
            if !ctrl.should_branch(ctx.gekko.spr.ctr, condition) {
                return;
            }

            ctx.gekko.nia = ctx.gekko.spr.lr & !3;
            if instr.lk() {
                ctx.gekko.spr.lr = ctx.gekko.cia.wrapping_add(4);
            }
        }
        opcode::BCCTRX => {
            let bo = instr.bo();
            let condition = (bo & 0x10) != 0 || (ctx.gekko.cr.get_bit(instr.bi()) == ((bo & 0x08) != 0));
            if !condition {
                return;
            }

            ctx.gekko.nia = ctx.gekko.spr.ctr & !3;
            if instr.lk() {
                ctx.gekko.spr.lr = ctx.gekko.cia.wrapping_add(4);
            }
        }
        _ => todo!("branch instruction with OP = {OP:#x}"),
    };
}
