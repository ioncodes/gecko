use crate::gekko::condition::ConditionRegister;
use crate::gekko::instruction::{Instruction, opcode};
use crate::system::{System, SystemId};

#[inline(always)]
pub fn compare<const OP: usize, const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(OP) as u64;
    let mut field = match OP {
        opcode::CMP => ConditionRegister::field_from_ord(
            (ctx.gekko.read_gpr(instr.ra()) as i32).cmp(&(ctx.gekko.read_gpr(instr.rb()) as i32)),
        ),
        opcode::CMPI => ConditionRegister::field_from_ord((ctx.gekko.read_gpr(instr.ra()) as i32).cmp(&instr.simm())),
        opcode::CMPL => {
            ConditionRegister::field_from_ord(ctx.gekko.read_gpr(instr.ra()).cmp(&ctx.gekko.read_gpr(instr.rb())))
        }
        opcode::CMPLI => ConditionRegister::field_from_ord(ctx.gekko.read_gpr(instr.ra()).cmp(&(instr.uimm() as u32))),
        _ => todo!("Compare instruction with OP = {OP:#x}"),
    };

    field = field.with_so(ctx.gekko.spr.xer.summary_overflow());
    ctx.gekko.cr.set_field(instr.crfd(), field);
}
