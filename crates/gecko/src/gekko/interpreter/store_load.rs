use crate::gekko::condition::ConditionField;
use crate::gekko::instruction::{Instruction, opcode};
use crate::system::{System, SystemId};

#[inline(always)]
pub fn store_load<const OP: usize, const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(OP) as u64;
    match OP {
        opcode::STW | opcode::STWU => {
            let addr = ctx.gekko.read_gpr_or_zero(instr.ra()).wrapping_add_signed(instr.disp());
            ctx.write_u32(addr, ctx.gekko.read_gpr(instr.rs()));
            if OP == opcode::STWU {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::STH | opcode::STHU => {
            let addr = ctx.gekko.read_gpr_or_zero(instr.ra()).wrapping_add_signed(instr.disp());
            ctx.write_u16(addr, ctx.gekko.read_gpr(instr.rs()) as u16);
            if OP == opcode::STHU {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::STB | opcode::STBU => {
            let addr = ctx.gekko.read_gpr_or_zero(instr.ra()).wrapping_add_signed(instr.disp());
            ctx.write_u8(addr, ctx.gekko.read_gpr(instr.rs()) as u8);
            if OP == opcode::STBU {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::LWZ | opcode::LWZU => {
            let addr = ctx.gekko.read_gpr_or_zero(instr.ra()).wrapping_add_signed(instr.disp());
            let val = ctx.read_u32(addr);
            ctx.gekko.write_gpr(instr.rd(), val);
            if OP == opcode::LWZU {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::LBZ | opcode::LBZU => {
            let addr = ctx.gekko.read_gpr_or_zero(instr.ra()).wrapping_add_signed(instr.disp());
            let val = ctx.read_u8(addr) as u32;
            ctx.gekko.write_gpr(instr.rd(), val);
            if OP == opcode::LBZU {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::LHZ | opcode::LHZU => {
            let addr = ctx.gekko.read_gpr_or_zero(instr.ra()).wrapping_add_signed(instr.disp());
            let val = ctx.read_u16(addr) as u32;
            ctx.gekko.write_gpr(instr.rd(), val);
            if OP == opcode::LHZU {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::LHA | opcode::LHAU => {
            let addr = ctx.gekko.read_gpr_or_zero(instr.ra()).wrapping_add_signed(instr.disp());
            let val = ctx.read_u16(addr) as i16 as i32 as u32;
            ctx.gekko.write_gpr(instr.rd(), val);
            if OP == opcode::LHAU {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::LMW => {
            let mut addr = ctx.gekko.read_gpr_or_zero(instr.ra()).wrapping_add_signed(instr.disp());
            for r in instr.rd()..32 {
                let val = ctx.read_u32(addr);
                ctx.gekko.write_gpr(r, val);
                addr = addr.wrapping_add(4);
            }
        }
        opcode::STMW => {
            let mut addr = ctx.gekko.read_gpr_or_zero(instr.ra()).wrapping_add_signed(instr.disp());
            for r in instr.rs()..32 {
                let val = ctx.gekko.read_gpr(r);
                ctx.write_u32(addr, val);
                addr = addr.wrapping_add(4);
            }
        }
        opcode::LWZX | opcode::LWZUX => {
            let addr = ctx
                .gekko
                .read_gpr_or_zero(instr.ra())
                .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
            let val = ctx.read_u32(addr);
            ctx.gekko.write_gpr(instr.rd(), val);
            if OP == opcode::LWZUX {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::LBZX | opcode::LBZUX => {
            let addr = ctx
                .gekko
                .read_gpr_or_zero(instr.ra())
                .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
            let val = ctx.read_u8(addr) as u32;
            ctx.gekko.write_gpr(instr.rd(), val);
            if OP == opcode::LBZUX {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::LHZX | opcode::LHZUX => {
            let addr = ctx
                .gekko
                .read_gpr_or_zero(instr.ra())
                .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
            let val = ctx.read_u16(addr) as u32;
            ctx.gekko.write_gpr(instr.rd(), val);
            if OP == opcode::LHZUX {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::LHAX | opcode::LHAUX => {
            let addr = ctx
                .gekko
                .read_gpr_or_zero(instr.ra())
                .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
            let val = ctx.read_u16(addr) as i16 as i32 as u32;
            ctx.gekko.write_gpr(instr.rd(), val);
            if OP == opcode::LHAUX {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::STWX | opcode::STWUX => {
            let addr = ctx
                .gekko
                .read_gpr_or_zero(instr.ra())
                .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
            ctx.write_u32(addr, ctx.gekko.read_gpr(instr.rs()));
            if OP == opcode::STWUX {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::STBX | opcode::STBUX => {
            let addr = ctx
                .gekko
                .read_gpr_or_zero(instr.ra())
                .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
            ctx.write_u8(addr, ctx.gekko.read_gpr(instr.rs()) as u8);
            if OP == opcode::STBUX {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::STHX | opcode::STHUX => {
            let addr = ctx
                .gekko
                .read_gpr_or_zero(instr.ra())
                .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
            ctx.write_u16(addr, ctx.gekko.read_gpr(instr.rs()) as u16);
            if OP == opcode::STHUX {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::LWBRX => {
            let addr = ctx
                .gekko
                .read_gpr_or_zero(instr.ra())
                .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
            let val = ctx.read_u32(addr).swap_bytes();
            ctx.gekko.write_gpr(instr.rd(), val);
        }
        opcode::LHBRX => {
            let addr = ctx
                .gekko
                .read_gpr_or_zero(instr.ra())
                .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
            let val = ctx.read_u16(addr).swap_bytes() as u32;
            ctx.gekko.write_gpr(instr.rd(), val);
        }
        opcode::STWBRX => {
            let addr = ctx
                .gekko
                .read_gpr_or_zero(instr.ra())
                .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
            ctx.write_u32(addr, ctx.gekko.read_gpr(instr.rs()).swap_bytes());
        }
        opcode::STHBRX => {
            let addr = ctx
                .gekko
                .read_gpr_or_zero(instr.ra())
                .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
            ctx.write_u16(addr, (ctx.gekko.read_gpr(instr.rs()) as u16).swap_bytes());
        }
        _ => todo!("Store/Load instruction with OP = {OP:#x}"),
    }
}

#[inline(always)]
pub fn lwarx<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(opcode::LWARX) as u64;
    let addr = ctx
        .gekko
        .read_gpr_or_zero(instr.ra())
        .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
    let val = ctx.read_u32(addr);
    ctx.gekko.write_gpr(instr.rd(), val);
    ctx.gekko.reserve_addr = addr;
}

#[inline(always)]
pub fn stwcx_dot<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(opcode::STWCX_DOT) as u64;
    let addr = ctx
        .gekko
        .read_gpr_or_zero(instr.ra())
        .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
    let so = ctx.gekko.spr.xer.summary_overflow();
    let store_performed = ctx.gekko.reserve_addr == addr;
    if store_performed {
        ctx.write_u32(addr, ctx.gekko.read_gpr(instr.rs()));
        ctx.gekko.reserve_addr = crate::gekko::Gekko::NO_RESERVATION;
        ctx.gekko.cr.set_cr0(ConditionField::zeroed().with_eq(true).with_so(so));
    } else {
        ctx.gekko.cr.set_cr0(ConditionField::zeroed().with_so(so));
    }
}

#[inline(always)]
pub fn store_load_fp<const OP: usize, const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(OP) as u64;
    if !ctx.check_fp_available() {
        return;
    }

    match OP {
        opcode::LFD | opcode::LFDU => {
            let addr = ctx.gekko.read_gpr_or_zero(instr.ra()).wrapping_add_signed(instr.disp());
            let val = ctx.read_f64(addr);
            ctx.gekko.write_fpr(instr.rd(), val);
            if OP == opcode::LFDU {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::STFD | opcode::STFDU => {
            let addr = ctx.gekko.read_gpr_or_zero(instr.ra()).wrapping_add_signed(instr.disp());
            ctx.write_f64(addr, ctx.gekko.read_fpr(instr.rs()));
            if OP == opcode::STFDU {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::LFS | opcode::LFSU => {
            let addr = ctx.gekko.read_gpr_or_zero(instr.ra()).wrapping_add_signed(instr.disp());
            let val = ctx.read_f32(addr);
            ctx.gekko.write_fpr(instr.rd(), val);
            ctx.gekko.write_ps1(instr.rd(), val);
            if OP == opcode::LFSU {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::STFS | opcode::STFSU => {
            let addr = ctx.gekko.read_gpr_or_zero(instr.ra()).wrapping_add_signed(instr.disp());
            ctx.write_f32(addr, ctx.gekko.read_fpr(instr.rs()));
            if OP == opcode::STFSU {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::LFSX | opcode::LFSUX => {
            let addr = ctx
                .gekko
                .read_gpr_or_zero(instr.ra())
                .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
            let val = ctx.read_f32(addr);
            ctx.gekko.write_fpr(instr.rd(), val);
            ctx.gekko.write_ps1(instr.rd(), val);
            if OP == opcode::LFSUX {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::LFDX | opcode::LFDUX => {
            let addr = ctx
                .gekko
                .read_gpr_or_zero(instr.ra())
                .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
            let val = ctx.read_f64(addr);
            ctx.gekko.write_fpr(instr.rd(), val);
            if OP == opcode::LFDUX {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::STFSX | opcode::STFSUX => {
            let addr = ctx
                .gekko
                .read_gpr_or_zero(instr.ra())
                .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
            ctx.write_f32(addr, ctx.gekko.read_fpr(instr.rs()));
            if OP == opcode::STFSUX {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::STFDX | opcode::STFDUX => {
            let addr = ctx
                .gekko
                .read_gpr_or_zero(instr.ra())
                .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
            ctx.write_f64(addr, ctx.gekko.read_fpr(instr.rs()));
            if OP == opcode::STFDUX {
                ctx.gekko.write_gpr(instr.ra(), addr);
            }
        }
        opcode::STFIWX => {
            let addr = ctx
                .gekko
                .read_gpr_or_zero(instr.ra())
                .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
            ctx.write_u32(addr, ctx.gekko.read_fpr(instr.rs()).to_bits() as u32);
        }
        _ => todo!("FP Store/Load instruction with OP = {OP:#x}"),
    }
}

#[inline(always)]
pub fn lswx<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(opcode::LSWX) as u64;
    let ea = ctx
        .gekko
        .read_gpr_or_zero(instr.ra())
        .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
    let mut n = ctx.gekko.spr.xer.byte_count() as u32;
    if n == 0 {
        return;
    }
    let mut r = (instr.rd() as u32).wrapping_sub(1) & 31;
    let mut i = 0u32;
    let mut addr = ea;
    while n > 0 {
        if i == 0 {
            r = (r + 1) & 31;
            ctx.gekko.write_gpr(r as u8, 0);
        }
        let byte = ctx.read_u8(addr) as u32;
        let shift = 24 - i;
        let val = ctx.gekko.read_gpr(r as u8) | (byte << shift);
        ctx.gekko.write_gpr(r as u8, val);
        i += 8;
        if i == 32 {
            i = 0;
        }
        addr = addr.wrapping_add(1);
        n -= 1;
    }
}

#[inline(always)]
pub fn stswx<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(opcode::STSWX) as u64;
    let ea = ctx
        .gekko
        .read_gpr_or_zero(instr.ra())
        .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
    let mut n = ctx.gekko.spr.xer.byte_count() as u32;
    let mut r = (instr.rs() as u32).wrapping_sub(1) & 31;
    let mut i = 0u32;
    let mut addr = ea;
    while n > 0 {
        if i == 0 {
            r = (r + 1) & 31;
        }
        let byte = (ctx.gekko.read_gpr(r as u8) >> (24 - i)) as u8;
        ctx.write_u8(addr, byte);
        i += 8;
        if i == 32 {
            i = 0;
        }
        addr = addr.wrapping_add(1);
        n -= 1;
    }
}

#[inline(always)]
pub fn lswi<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(opcode::LSWI) as u64;
    let ea = ctx.gekko.read_gpr_or_zero(instr.ra());
    let nb = instr.nb();
    let mut n = if nb == 0 { 32u32 } else { nb as u32 };
    let mut r = (instr.rd() as u32).wrapping_sub(1) & 31;
    let mut i = 0u32;
    let mut addr = ea;
    while n > 0 {
        if i == 0 {
            r = (r + 1) & 31;
            ctx.gekko.write_gpr(r as u8, 0);
        }
        let byte = ctx.read_u8(addr) as u32;
        let shift = 24 - i;
        let val = ctx.gekko.read_gpr(r as u8) | (byte << shift);
        ctx.gekko.write_gpr(r as u8, val);
        i += 8;
        if i == 32 {
            i = 0;
        }
        addr = addr.wrapping_add(1);
        n -= 1;
    }
}

#[inline(always)]
pub fn stswi<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(opcode::STSWI) as u64;
    let ea = ctx.gekko.read_gpr_or_zero(instr.ra());
    let nb = instr.nb();
    let mut n = if nb == 0 { 32u32 } else { nb as u32 };
    let mut r = (instr.rs() as u32).wrapping_sub(1) & 31;
    let mut i = 0u32;
    let mut addr = ea;
    while n > 0 {
        if i == 0 {
            r = (r + 1) & 31;
        }
        let byte = (ctx.gekko.read_gpr(r as u8) >> (24 - i)) as u8;
        ctx.write_u8(addr, byte);
        i += 8;
        if i == 32 {
            i = 0;
        }
        addr = addr.wrapping_add(1);
        n -= 1;
    }
}

#[inline(always)]
pub fn eciwx<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(opcode::ECIWX) as u64;
    let ea = ctx
        .gekko
        .read_gpr_or_zero(instr.ra())
        .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
    let val = ctx.read_u32(ea);
    ctx.gekko.write_gpr(instr.rd(), val);
}

#[inline(always)]
pub fn ecowx<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(opcode::ECOWX) as u64;
    let ea = ctx
        .gekko
        .read_gpr_or_zero(instr.ra())
        .wrapping_add(ctx.gekko.read_gpr(instr.rb()));
    let val = ctx.gekko.read_gpr(instr.rs());
    ctx.write_u32(ea, val);
}
