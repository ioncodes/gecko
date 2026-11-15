use jit_gir::{Condition, FunctionBuilder, Opcode, Type, Value};

use crate::gekko::instruction::{Instruction, opcode};
use crate::mmio::constants::{MEM2_BASE, MEM2_END, RAM_END};
use crate::system::{System, SystemId, WII};

use super::{CONDITION_EQUAL, GekkoFrontend};

pub(super) extern "C" fn store_byte<const SYSTEM: SystemId>(system: &mut System<SYSTEM>, address: u32, value: u32) {
    system.store_byte(address, value);
    system.request_jit_exit_if_needed();
}

pub(super) extern "C" fn refill<const SYSTEM: SystemId>(system: &mut System<SYSTEM>, address: u32, size: u32) {
    system.read_u8(address);

    if size > 1 {
        system.read_u8(address.wrapping_add(size - 1));
    }

    system.request_jit_exit_if_needed();
}

impl<const SYSTEM: SystemId> GekkoFrontend<SYSTEM> {
    pub(super) fn prepare_memory(&self, builder: &mut FunctionBuilder, address: Value, size: u32) {
        let Some(ready) = self.cache_ready else { return };

        let ready = builder.iconst(Type::I64, ready as u64);
        let alias_mask = builder.iconst(Type::I32, !crate::mmio::PHYS_MASK as u64);
        let cached_alias = builder.iconst(Type::I32, crate::mmio::constants::CACHED_ALIAS as u64);
        let physical_mask = builder.iconst(Type::I32, crate::mmio::PHYS_MASK as u64);
        let shift = builder.iconst(Type::I32, crate::mmio::CODE_LINE_SHIFT as u64);
        let one = builder.iconst(Type::I32, 1);
        let zero = builder.iconst(Type::I32, 0);
        let mut lines_ready = builder.bconst(true);

        let last = if size > 1 { Some(size - 1) } else { None };

        for offset in std::iter::once(0).chain(last) {
            let offset = builder.iconst(Type::I32, offset as u64);
            let byte = builder.iadd(address, offset);
            let alias = builder.band(byte, alias_mask);
            let cached = builder.icmp(Condition::Eq, alias, cached_alias);
            let physical = builder.band(byte, physical_mask);
            let line = builder.lshr(physical, shift);
            let index = builder.iadd(line, one);
            let index = builder.select(cached, index, zero);
            let index = builder.zext(Type::I64, index);
            let flag_address = builder.iadd(ready, index);
            let flag = builder.load_host(Type::I32, 1, flag_address);
            let present = builder.icmp(Condition::Ne, flag, zero);
            lines_ready = builder.band(lines_ready, present);
        }

        let absent = builder.bconst(false);
        let missing = builder.icmp(Condition::Eq, lines_ready, absent);
        let size = builder.iconst(Type::I32, size as u64);

        builder.call_if(missing, self.runtime.refill, &[address, size]);
    }

    pub(super) fn effective_address(
        &self,
        builder: &mut FunctionBuilder,
        instruction: Instruction,
        indexed: bool,
    ) -> Value {
        let base = self.general_or_zero(builder, instruction.ra());
        let offset = if indexed {
            builder.get_state(self.registers.general[instruction.rb() as usize])
        } else {
            builder.iconst(Type::I32, instruction.disp() as u32 as u64)
        };

        builder.iadd(base, offset)
    }

    fn string_memory(&self, builder: &mut FunctionBuilder, instruction: Instruction, pc: u32) {
        let operation = instruction.opcode();
        let indexed = matches!(operation, opcode::LSWX | opcode::STSWX);
        let load = matches!(operation, opcode::LSWX | opcode::LSWI);
        let mut address = if indexed {
            self.effective_address(builder, instruction, true)
        } else {
            self.general_or_zero(builder, instruction.ra())
        };
        let count = if indexed {
            let xer = builder.get_state(self.registers.xer);
            let mask = builder.iconst(Type::I32, 127);
            Some(builder.band(xer, mask))
        } else {
            None
        };
        let maximum = if indexed {
            127
        } else if instruction.nb() == 0 {
            32
        } else {
            instruction.nb() as u32
        };

        let next = builder.iconst(Type::I32, pc.wrapping_add(4) as u64);
        self.set_next_pc(builder, next);

        for index in 0..maximum {
            if let Some(count) = count {
                let position = builder.iconst(Type::I32, index as u64);
                let done = builder.icmp(Condition::Eq, count, position);
                builder.exit_if(done);
            }

            let register = (instruction.rd() as u32 + index / 4) as usize & 31;
            let shift = builder.iconst(Type::I32, (24 - (index % 4) * 8) as u64);

            builder.flush(self.observable);
            self.prepare_memory(builder, address, 1);

            if load {
                let byte = builder.load(Type::I32, 1, address);
                let positioned = builder.shl(byte, shift);
                let value = if index % 4 == 0 {
                    positioned
                } else {
                    let old = builder.get_state(self.registers.general[register]);
                    builder.bor(old, positioned)
                };

                builder.set_state(self.registers.general[register], value);
            } else {
                let value = builder.get_state(self.registers.general[register]);
                let byte = builder.lshr(value, shift);
                builder.store(1, address, byte);
            }

            let one = builder.iconst(Type::I32, 1);
            address = builder.iadd(address, one);
        }
    }

    pub(super) fn memory(&mut self, builder: &mut FunctionBuilder, instruction: Instruction, pc: u32) -> bool {
        let operation = instruction.opcode();

        if matches!(operation, opcode::LSWI | opcode::LSWX | opcode::STSWI | opcode::STSWX) {
            self.string_memory(builder, instruction, pc);
            return true;
        }

        let (size, load, floating, signed, reverse, update) = match operation {
            opcode::LWZ | opcode::LWZX | opcode::LWARX | opcode::ECIWX => (4, true, false, false, false, false),
            opcode::LWZU | opcode::LWZUX => (4, true, false, false, false, true),
            opcode::LBZ | opcode::LBZX => (1, true, false, false, false, false),
            opcode::LBZU | opcode::LBZUX => (1, true, false, false, false, true),
            opcode::LHZ | opcode::LHZX => (2, true, false, false, false, false),
            opcode::LHZU | opcode::LHZUX => (2, true, false, false, false, true),
            opcode::LHA | opcode::LHAX => (2, true, false, true, false, false),
            opcode::LHAU | opcode::LHAUX => (2, true, false, true, false, true),
            opcode::STW | opcode::STWX | opcode::STWCX_DOT | opcode::ECOWX => (4, false, false, false, false, false),
            opcode::STWU | opcode::STWUX => (4, false, false, false, false, true),
            opcode::STB | opcode::STBX => (1, false, false, false, false, false),
            opcode::STBU | opcode::STBUX => (1, false, false, false, false, true),
            opcode::STH | opcode::STHX => (2, false, false, false, false, false),
            opcode::STHU | opcode::STHUX => (2, false, false, false, false, true),
            opcode::LWBRX => (4, true, false, false, true, false),
            opcode::LHBRX => (2, true, false, false, true, false),
            opcode::STWBRX => (4, false, false, false, true, false),
            opcode::STHBRX => (2, false, false, false, true, false),
            opcode::LFD | opcode::LFDX => (8, true, true, false, false, false),
            opcode::LFDU | opcode::LFDUX => (8, true, true, false, false, true),
            opcode::LFS | opcode::LFSX => (4, true, true, false, false, false),
            opcode::LFSU | opcode::LFSUX => (4, true, true, false, false, true),
            opcode::STFD | opcode::STFDX => (8, false, true, false, false, false),
            opcode::STFDU | opcode::STFDUX => (8, false, true, false, false, true),
            opcode::STFS | opcode::STFSX | opcode::STFIWX => (4, false, true, false, false, false),
            opcode::STFSU | opcode::STFSUX => (4, false, true, false, false, true),
            opcode::LMW => (4, true, false, false, false, false),
            opcode::STMW | opcode::DCBZ | opcode::DCBZ_L => (4, false, false, false, false, false),
            _ => return false,
        };

        if floating {
            self.guard_floating_point(builder);
        }

        let indexed = matches!(instruction.primary_opcode(), 4 | 31);
        let mut address = self.effective_address(builder, instruction, indexed);

        if operation == opcode::STWCX_DOT {
            let reservation = builder.get_state(self.registers.reservation);
            let matched = builder.icmp(Condition::Eq, address, reservation);
            let xer = builder.get_state(self.registers.xer);
            let shift = builder.iconst(Type::I32, 31);
            let summary = builder.lshr(xer, shift);
            let equal = builder.iconst(Type::I32, CONDITION_EQUAL as u64);
            let zero = builder.iconst(Type::I32, 0);
            let equal = builder.select(matched, equal, zero);
            let field = builder.bor(summary, equal);
            self.write_condition_field(builder, 0, field);

            let next = builder.iconst(Type::I32, pc.wrapping_add(4) as u64);
            self.set_next_pc(builder, next);

            let failed = builder.icmp(Condition::Ne, address, reservation);
            builder.exit_if(failed);
        }

        if matches!(operation, opcode::DCBZ | opcode::DCBZ_L) {
            self.cache_instruction(builder, instruction);
            return true;
        }

        let multiple = matches!(operation, opcode::LMW | opcode::STMW);
        let first = instruction.rd() as usize;
        let end = if multiple { 32 } else { first + 1 };

        for register in first..end {
            builder.flush(self.observable);
            self.prepare_memory(builder, address, size);

            if load {
                let bits = builder.load(if size == 8 { Type::I64 } else { Type::I32 }, size, address);
                let value = if floating {
                    if size == 4 {
                        let single = builder.float_unary(Opcode::Bitcast, Type::F32, bits);
                        builder.float_unary(Opcode::Fconvert, Type::F64, single)
                    } else {
                        builder.float_unary(Opcode::Bitcast, Type::F64, bits)
                    }
                } else if reverse {
                    builder.bswap(bits, size)
                } else if signed {
                    builder.sign_extend_inreg(bits, size * 8)
                } else {
                    bits
                };

                if floating {
                    builder.set_state(self.registers.floating[register][0], value);

                    if size == 4 {
                        builder.set_state(self.registers.floating[register][1], value);
                    }
                } else {
                    builder.set_state(self.registers.general[register], value);
                }
            } else {
                let value = if floating {
                    let value = builder.get_state(self.registers.floating[register][0]);

                    if operation == opcode::STFIWX {
                        let bits = builder.float_unary(Opcode::Bitcast, Type::I64, value);
                        builder.trunc(Type::I32, bits)
                    } else if size == 4 {
                        let single = builder.float_unary(Opcode::Fconvert, Type::F32, value);
                        builder.float_unary(Opcode::Bitcast, Type::I32, single)
                    } else {
                        builder.float_unary(Opcode::Bitcast, Type::I64, value)
                    }
                } else {
                    let value = builder.get_state(self.registers.general[register]);

                    if reverse { builder.bswap(value, size) } else { value }
                };

                // Fucking Homebrew Channel
                if size == 1 {
                    let alias_mask = builder.iconst(Type::I32, !crate::mmio::PHYS_MASK as u64);
                    let alias = builder.band(address, alias_mask);
                    let uncached_alias = builder.iconst(Type::I32, crate::mmio::constants::UNCACHED_ALIAS as u64);
                    let uncached = builder.icmp(Condition::Eq, alias, uncached_alias);
                    let physical_mask = builder.iconst(Type::I32, crate::mmio::PHYS_MASK as u64);
                    let physical = builder.band(address, physical_mask);
                    let ram_end = builder.iconst(Type::I32, RAM_END as u64);
                    let mut ram = builder.icmp(Condition::Ule, physical, ram_end);

                    if SYSTEM == WII {
                        let base = builder.iconst(Type::I32, MEM2_BASE as u64);
                        let offset = builder.isub(physical, base);
                        let last = builder.iconst(Type::I32, (MEM2_END - MEM2_BASE) as u64);
                        let mem2 = builder.icmp(Condition::Ule, offset, last);
                        ram = builder.bor(ram, mem2);
                    }

                    let uncached = builder.band(uncached, ram);

                    builder.call_if(uncached, self.runtime.store_byte, &[address, value]);
                    if update {
                        builder.set_state(self.registers.general[instruction.ra() as usize], address);
                    }
                    let next = builder.iconst(Type::I32, pc.wrapping_add(4) as u64);
                    self.set_next_pc(builder, next);
                    builder.exit_if(uncached);
                }

                builder.store(size, address, value);
            }

            if multiple {
                let stride = builder.iconst(Type::I32, 4);
                address = builder.iadd(address, stride);
            }
        }

        if update {
            builder.set_state(self.registers.general[instruction.ra() as usize], address);
        }

        if operation == opcode::LWARX {
            builder.set_state(self.registers.reservation, address);
        } else if operation == opcode::STWCX_DOT {
            let empty = builder.iconst(Type::I32, crate::gekko::Gekko::NO_RESERVATION as u64);
            builder.set_state(self.registers.reservation, empty);
        }

        true
    }
}
