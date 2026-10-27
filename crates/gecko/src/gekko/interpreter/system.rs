use crate::gekko::instruction::{Instruction, opcode};
use crate::gekko::spr::{Hid0, Spr};
use crate::gekko::sr::Sr;
use crate::system::{System, SystemId};

#[inline(always)]
pub fn msr<const OP: usize, const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(OP) as u64;
    match OP {
        opcode::MTMSR => {
            ctx.gekko.msr = crate::gekko::msr::Msr::from(ctx.gekko.read_gpr(instr.rs()));
        }
        opcode::MFMSR => {
            ctx.gekko.write_gpr(instr.rd(), ctx.gekko.msr.raw());
        }
        opcode::RFI => {
            const RFI_MSR_MASK: u32 = 0x87C0_FFFF;
            let msr = (ctx.gekko.msr.raw() & !RFI_MSR_MASK) | (ctx.gekko.spr.srr1 & RFI_MSR_MASK);
            ctx.gekko.msr = crate::gekko::msr::Msr::from(msr & !0x0004_0000);
            ctx.gekko.nia = ctx.gekko.spr.srr0.value() << 2;
        }
        _ => todo!("MSR instruction with OP = {OP:#x}"),
    }
}

#[inline(always)]
pub fn spr<const OP: usize, const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(OP) as u64;
    match OP {
        opcode::MTSPR => {
            let spr_num = instr.spr_swapped();
            let val = ctx.gekko.read_gpr(instr.rs());
            ctx.write_spr(spr_num, val);
        }
        opcode::MFSPR => {
            let spr_num = instr.spr_swapped();
            let val = match spr_num {
                22 => {
                    ctx.gekko.spr.dec = ctx.gekko.dec.read(ctx.scheduler.cycles);
                    ctx.gekko.spr.dec
                }
                268 => ctx.scheduler.timebase_lower(),
                269 => ctx.scheduler.timebase_upper(),
                _ => ctx.gekko.spr.read(spr_num),
            };
            ctx.gekko.write_gpr(instr.rd(), val);
        }
        _ => todo!("SPR instruction with OP = {OP:#x}"),
    }
}

#[inline(always)]
pub fn segment<const OP: usize, const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(OP) as u64;
    match OP {
        opcode::MTSR => {
            ctx.gekko.sr[instr.sr() as usize] = Sr::from_raw(ctx.gekko.read_gpr(instr.rs()));
        }
        opcode::MFSR => {
            ctx.gekko.write_gpr(instr.rd(), ctx.gekko.sr[instr.sr() as usize].raw());
        }
        _ => todo!("Segment Register instruction with OP = {OP:#x}"),
    }
}

#[inline(always)]
pub fn mtsrin<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(opcode::MTSRIN) as u64;
    let sr_idx = (ctx.gekko.read_gpr(instr.rb()) >> 28) as usize;
    ctx.gekko.sr[sr_idx] = Sr::from_raw(ctx.gekko.read_gpr(instr.rs()));
}

#[inline(always)]
pub fn mfsrin<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(opcode::MFSRIN) as u64;
    let sr_idx = (ctx.gekko.read_gpr(instr.rb()) >> 28) as usize;
    ctx.gekko.write_gpr(instr.rd(), ctx.gekko.sr[sr_idx].raw());
}

#[inline(always)]
pub fn mftb<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(opcode::MFTB) as u64;
    let tbr = instr.spr_swapped();
    let val = match tbr {
        268 => ctx.scheduler.timebase_lower(),
        269 => ctx.scheduler.timebase_upper(),
        _ => panic!("unknown TBR {tbr}"),
    };
    ctx.gekko.write_gpr(instr.rd(), val);
}

#[inline(always)]
pub fn twi<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(opcode::TWI) as u64;
    let a = ctx.gekko.read_gpr(instr.ra()) as i32;
    let simm = instr.simm();
    let to = instr.to();

    let trap = (to & 0x10 != 0 && a < simm)
        || (to & 0x08 != 0 && a > simm)
        || (to & 0x04 != 0 && a == simm)
        || (to & 0x02 != 0 && (a as u32) < (simm as u32))
        || (to & 0x01 != 0 && (a as u32) > (simm as u32));

    if trap {
        ctx.cause_trap_exception();
    }
}

#[inline(always)]
pub fn tw<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(opcode::TW) as u64;
    let a = ctx.gekko.read_gpr(instr.ra()) as i32;
    let b = ctx.gekko.read_gpr(instr.rb()) as i32;
    let to = instr.to();

    let trap = (to & 0x10 != 0 && a < b)
        || (to & 0x08 != 0 && a > b)
        || (to & 0x04 != 0 && a == b)
        || (to & 0x02 != 0 && (a as u32) < (b as u32))
        || (to & 0x01 != 0 && (a as u32) > (b as u32));

    if trap {
        ctx.cause_trap_exception();
    }
}

#[inline(always)]
pub fn nop<const OP: usize, const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(OP) as u64;

    if !matches!(OP, opcode::DCBF | opcode::DCBST | opcode::DCBI | opcode::ICBI) {
        return;
    }

    let base = ctx.gekko.read_gpr_or_zero(instr.ra());
    let ea = base.wrapping_add(ctx.gekko.read_gpr(instr.rb()));

    if OP == opcode::ICBI {
        let phys = crate::mmio::virt_to_phys(ea);

        #[cfg(feature = "jit")]
        ctx.mmio
            .queue_icbi_for_range(phys & crate::mmio::CODE_LINE_MASK, crate::mmio::CODE_LINE_BYTES);

        #[cfg(not(feature = "jit"))]
        ctx.mmio.instruction_cache.invalidate_line(phys);
    } else {
        ctx.data_cache_instruction(ea, OP);
    }
}

/// dcbz / dcbz_l zero the targeted 32-byte cache line via `System::dcbz_line`.
/// TODO: What happens if games zero out 0x80000000..0x80008000?
#[inline(always)]
pub fn dcbz<const OP: usize, const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(OP) as u64;
    let base = ctx.gekko.read_gpr_or_zero(instr.ra());
    let ea = base.wrapping_add(ctx.gekko.read_gpr(instr.rb()));
    ctx.dcbz_line(ea);
}

#[inline(always)]
pub fn sc<const SYSTEM: SystemId>(ctx: &mut System<SYSTEM>, _instr: Instruction) {
    ctx.scheduler.cycles += crate::gekko::cycles::cycles_for_op(opcode::SC) as u64;
    ctx.cause_syscall_interrupt();
}

impl<const SYSTEM: SystemId> System<SYSTEM> {
    pub(crate) fn write_spr(&mut self, num: u32, val: u32) {
        match num {
            22 => {
                self.scheduler.cancel(crate::scheduler::Handler::DecUnderflow);
                self.gekko.dec.write(self.scheduler.cycles, val);
                self.gekko.spr.dec = val;
                self.scheduler.schedule_in(
                    crate::gekko::dec::cycles_until_underflow(val),
                    crate::scheduler::Handler::DecUnderflow,
                );
                tracing::debug!(cycles = self.scheduler.cycles, value = val, "decrementer set");
            }
            284 => self.scheduler.set_timebase_lower(val),
            285 => self.scheduler.set_timebase_upper(val),
            1008 => self.write_hid0(val),
            _ if Spr::is_dbat(num) => {
                self.gekko.spr.write(num, val);
                self.refresh_lcache_fastmem();
            }
            921 => {
                self.gekko.spr.wpar = val & !1;
                self.cp.gather_pos = 0;
            }
            923 => {
                self.gekko.spr.dmal = crate::gekko::spr::DmaLower::from_raw(val);
                if self.gekko.spr.dmal.trigger() {
                    let dmau = self.gekko.spr.dmau;
                    let dmal = self.gekko.spr.dmal;
                    let written = self.mmio.process_locked_cache_dma(&dmau, &dmal);
                    #[cfg(feature = "jit")]
                    if let Some((phys, len)) = written {
                        self.mmio.queue_icbi_for_range(phys, len);
                    }
                    #[cfg(not(feature = "jit"))]
                    let _ = written;
                    self.gekko.spr.dmal.set_trigger(false);
                }
            }
            _ => self.gekko.spr.write(num, val),
        }
    }

    fn write_hid0(&mut self, val: u32) {
        let mut control = Hid0::from_raw(val);
        let invalidate_instructions = control.instruction_cache_enable() && control.instruction_cache_invalidate();
        let invalidate_data = control.data_cache_enable() && control.data_cache_invalidate();

        self.mmio
            .configure_instruction_cache(control.instruction_cache_enable(), invalidate_instructions);
        self.mmio
            .configure_data_cache(control.data_cache_enable(), invalidate_data);

        if invalidate_instructions {
            control.set_instruction_cache_invalidate(false);
        }

        if invalidate_data {
            control.set_data_cache_invalidate(false);
        }

        self.gekko.spr.hid0 = control.raw();
    }
}
