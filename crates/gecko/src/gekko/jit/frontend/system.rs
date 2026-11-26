use jit_gir::{Condition, Effects, FunctionBuilder, HostFunctionId, HostFunctions, Opcode, SlotSet, Type, Value};

use crate::gekko::instruction::{Instruction, opcode};
use crate::gekko::interpreter::RFI_MSR_MASK;
use crate::gekko::irq::{IRQ_PROGRAM, IRQ_SYSTEM_CALL};
use crate::gekko::msr::Msr;
use crate::gekko::spr::Spr;
use crate::mmio::constants::{MEM2_BASE, MEM2_END, RAM_END};
use crate::mmio::{
    CODE_LINE_BYTES, CODE_LINE_MASK, CODE_LINE_SHIFT, MEM1_DIRTY_PAGES, MEM1_LINES, MEMORY_DIRTY_PAGE_SHIFT, PHYS_MASK,
};
use crate::scheduler::TIMEBASE_DIVISOR;
use crate::system::{System, SystemId, WII};

use super::{CodeLocation, GekkoFrontend, Registers, abi};

const MSR_POWER_MANAGEMENT: u32 = Msr::zeroed().with_pow(true).raw();

const DIRECT_TRANSLATION_MASK: u32 = 0xB000_0000;
const DIRECT_TRANSLATION: u32 = 0x8000_0000;
const HID0: u32 = 1008;
const GQR0: u32 = 912;
const GQR7: u32 = 919;

pub(super) const SEGMENT_NAMES: [&str; 16] = [
    "sr0", "sr1", "sr2", "sr3", "sr4", "sr5", "sr6", "sr7", "sr8", "sr9", "sr10", "sr11", "sr12", "sr13", "sr14",
    "sr15",
];

pub(super) const SPECIAL_NAMES: &[(u16, &str)] = &[
    (1, "xer"),
    (8, "lr"),
    (9, "ctr"),
    (18, "dsisr"),
    (19, "dar"),
    (22, "dec"),
    (25, "sdr1"),
    (26, "srr0"),
    (27, "srr1"),
    (272, "sprg0"),
    (273, "sprg1"),
    (274, "sprg2"),
    (275, "sprg3"),
    (282, "ear"),
    (287, "pvr"),
    (528, "ibat0u"),
    (529, "ibat0l"),
    (530, "ibat1u"),
    (531, "ibat1l"),
    (532, "ibat2u"),
    (533, "ibat2l"),
    (534, "ibat3u"),
    (535, "ibat3l"),
    (536, "dbat0u"),
    (537, "dbat0l"),
    (538, "dbat1u"),
    (539, "dbat1l"),
    (540, "dbat2u"),
    (541, "dbat2l"),
    (542, "dbat3u"),
    (543, "dbat3l"),
    (560, "ibat4u"),
    (561, "ibat4l"),
    (562, "ibat5u"),
    (563, "ibat5l"),
    (564, "ibat6u"),
    (565, "ibat6l"),
    (566, "ibat7u"),
    (567, "ibat7l"),
    (568, "dbat4u"),
    (569, "dbat4l"),
    (570, "dbat5u"),
    (571, "dbat5l"),
    (572, "dbat6u"),
    (573, "dbat6l"),
    (574, "dbat7u"),
    (575, "dbat7l"),
    (912, "gqr0"),
    (913, "gqr1"),
    (914, "gqr2"),
    (915, "gqr3"),
    (916, "gqr4"),
    (917, "gqr5"),
    (918, "gqr6"),
    (919, "gqr7"),
    (920, "hid2"),
    (921, "wpar"),
    (922, "dmau"),
    (923, "dmal"),
    (936, "ummcr0"),
    (937, "upmc1"),
    (938, "upmc2"),
    (939, "usia"),
    (940, "ummcr1"),
    (941, "upmc3"),
    (942, "upmc4"),
    (943, "usda"),
    (952, "mmcr0"),
    (953, "pmc1"),
    (954, "pmc2"),
    (955, "sia"),
    (956, "mmcr1"),
    (957, "pmc3"),
    (958, "pmc4"),
    (959, "sda"),
    (1008, "hid0"),
    (1009, "hid1"),
    (1010, "iabr"),
    (1011, "hid4"),
    (1013, "dabr"),
    (1017, "l2cr"),
    (1019, "ictc"),
    (1020, "thrm1"),
    (1021, "thrm2"),
    (1022, "thrm3"),
];

pub(super) struct RuntimeFunctions {
    write_special: HostFunctionId,
    cache: HostFunctionId,
    pub(super) flush_range: HostFunctionId,
    pub(super) invalidate_range: HostFunctionId,
    pub(super) refill: HostFunctionId,
    pub(super) store_byte: HostFunctionId,
    pub(super) refresh_gqr_ids: HostFunctionId,
}

impl RuntimeFunctions {
    pub(super) fn register<const SYSTEM: SystemId>(functions: &mut HostFunctions, registers: &Registers) -> Self {
        let special = |number: u32| registers.special[number as usize].expect("special register slot");
        let translation: SlotSet = SPECIAL_NAMES
            .iter()
            .map(|&(number, _)| number as u32)
            .filter(|&number| Spr::is_dbat(number) || number == HID0)
            .map(special)
            .chain([registers.msr])
            .collect();

        Self {
            store_byte: functions.register(
                "store_byte",
                super::memory::store_byte::<SYSTEM> as extern "C" fn(&mut System<SYSTEM>, u32, u32),
                Effects {
                    reads: SlotSet::all(),
                    writes: SlotSet::from_iter([registers.interrupt_status, registers.dirty, registers.deadline]),
                    may_exit: false,
                },
            ),
            refill: functions.register(
                "refill",
                super::memory::refill::<SYSTEM> as extern "C" fn(&mut System<SYSTEM>, u32, u32),
                Effects {
                    reads: translation.union(SlotSet::from_iter([registers.cycles])),
                    writes: SlotSet::from_iter([registers.deadline]),
                    may_exit: false,
                },
            ),
            write_special: functions.register(
                "write_special",
                write_special::<SYSTEM> as extern "C" fn(&mut System<SYSTEM>, u32, u32),
                Effects::ALL,
            ),
            flush_range: functions.register(
                "flush_range",
                cache_range::<SYSTEM, true> as extern "C" fn(&mut System<SYSTEM>, u32, u32, u32) -> u32,
                Effects {
                    reads: SlotSet::from_iter([registers.cycles, registers.deadline]),
                    ..Effects::NONE
                },
            ),
            invalidate_range: functions.register(
                "invalidate_range",
                cache_range::<SYSTEM, false> as extern "C" fn(&mut System<SYSTEM>, u32, u32, u32) -> u32,
                Effects {
                    reads: SlotSet::from_iter([registers.cycles, registers.deadline]),
                    ..Effects::NONE
                },
            ),
            cache: functions.register(
                "cache",
                cache::<SYSTEM> as extern "C" fn(&mut System<SYSTEM>, u32, u32),
                Effects {
                    reads: translation.union(SlotSet::from_iter([registers.cycles])),
                    writes: SlotSet::from_iter([registers.dirty, registers.deadline]),
                    may_exit: false,
                },
            ),
            refresh_gqr_ids: functions.register(
                "refresh_gqr_ids",
                super::quantized::refresh_gqr_ids::<SYSTEM> as extern "C" fn(&mut System<SYSTEM>, u64),
                Effects {
                    reads: (GQR0..=GQR7).map(special).collect(),
                    writes: SlotSet::from_iter([registers.gqr_load_ids, registers.gqr_store_ids]),
                    may_exit: false,
                },
            ),
        }
    }
}

fn needs_system_write(number: u32) -> bool {
    matches!(number, 22 | 921 | 923 | 1008) || Spr::is_dbat(number)
}

extern "C" fn write_special<const SYSTEM: SystemId>(system: &mut System<SYSTEM>, number: u32, value: u32) {
    assert!(needs_system_write(number), "unexpected side effect SPR {number}");
    system.write_spr(number, value);
    system.request_jit_exit_if_needed();
}

extern "C" fn cache_range<const SYSTEM: SystemId, const FLUSH: bool>(
    system: &mut System<SYSTEM>,
    address: u32,
    remaining: u32,
    cost: u32,
) -> u32 {
    let budget = system.scheduler.next_deadline().saturating_sub(system.scheduler.cycles);
    let iterations = (remaining as u64).min(budget.div_ceil(cost as u64)) as u32;

    if !FLUSH || iterations == 0 {
        return iterations;
    }

    if address & DIRECT_TRANSLATION_MASK != DIRECT_TRANSLATION {
        return 0;
    }

    system
        .mmio
        .mark_memory_dirty_lines(address & PHYS_MASK & CODE_LINE_MASK, iterations)
}

extern "C" fn cache<const SYSTEM: SystemId>(system: &mut System<SYSTEM>, address: u32, operation: u32) {
    match operation as usize {
        opcode::DCBZ | opcode::DCBZ_L => system.dcbz_line(address),
        opcode::ICBI => system.icbi_line(address),
        opcode::DCBF | opcode::DCBI | opcode::DCBST => system.data_cache_instruction(address, operation as usize),
        _ => unreachable!("cache operation {operation}"),
    }

    system.request_jit_exit_if_needed();
}

impl<const SYSTEM: SystemId> GekkoFrontend<SYSTEM> {
    pub(super) fn exception(&self, builder: &mut FunctionBuilder, taken: Value, vector: u32) {
        let vector = builder.iconst(Type::I32, vector as u64);
        let none = builder.iconst(Type::I32, 0);
        let pending = builder.select(taken, vector, none);
        builder.set_state(self.registers.exception, pending);

        builder.exit_if(taken);
    }

    pub(super) fn cache_instruction(&self, builder: &mut FunctionBuilder, instruction: Instruction) {
        let address = self.effective_address(builder, instruction, true);
        let operation = instruction.opcode();
        let code = builder.iconst(Type::I32, operation as u64);

        if self.cache_ready.is_some() || operation == opcode::ICBI {
            builder.call(self.runtime.cache, &[address, code]);
            return;
        }

        if operation == opcode::DCBI {
            return;
        }

        let line_mask = builder.iconst(Type::I32, CODE_LINE_MASK as u64);
        let line = builder.band(address, line_mask);
        let segment_mask = builder.iconst(Type::I32, DIRECT_TRANSLATION_MASK as u64);
        let segment = builder.band(line, segment_mask);
        let direct_segment = builder.iconst(Type::I32, DIRECT_TRANSLATION as u64);
        let direct = builder.icmp(Condition::Eq, segment, direct_segment);
        let physical_mask = builder.iconst(Type::I32, PHYS_MASK as u64);
        let physical = builder.band(line, physical_mask);
        let ram_end = builder.iconst(Type::I32, RAM_END as u64);
        let in_ram = builder.icmp(Condition::Ule, physical, ram_end);
        let mem2_base = builder.iconst(Type::I32, MEM2_BASE as u64);
        let mem2_offset = builder.isub(physical, mem2_base);
        let mem2_last = builder.iconst(Type::I32, (MEM2_END - MEM2_BASE) as u64);
        let in_mem2 = if SYSTEM == WII {
            builder.icmp(Condition::Ule, mem2_offset, mem2_last)
        } else {
            builder.bconst(false)
        };
        let in_memory = builder.bor(in_ram, in_mem2);
        let zero = builder.iconst(Type::I32, 0);

        if matches!(operation, opcode::DCBF | opcode::DCBST) {
            let indirect = builder.icmp(Condition::Ne, segment, direct_segment);
            builder.call_if(indirect, self.runtime.cache, &[address, code]);

            let valid = builder.band(direct, in_memory);
            let state = builder.state_address();
            let generation_offset = builder.iconst(Type::I64, abi::memory_write_generation_offset::<SYSTEM>() as u64);
            let generation_address = builder.iadd(state, generation_offset);
            let generation = builder.load_host(Type::I64, 8, generation_address);
            let one = builder.iconst(Type::I64, 1);
            let next = builder.iadd(generation, one);
            let none = builder.iconst(Type::I64, 0);
            let wrapped = builder.icmp(Condition::Eq, next, none);
            let next = builder.select(wrapped, one, next);
            let next = builder.select(valid, next, generation);
            builder.store_host(8, generation_address, next);

            let page_shift = builder.iconst(Type::I32, MEMORY_DIRTY_PAGE_SHIFT as u64);
            let ram_page = builder.lshr(physical, page_shift);
            let mem2_page = builder.lshr(mem2_offset, page_shift);
            let mem1_pages = builder.iconst(Type::I32, MEM1_DIRTY_PAGES as u64);
            let mem2_page = builder.iadd(mem2_page, mem1_pages);
            let page = builder.select(in_mem2, mem2_page, ram_page);
            let page = builder.select(valid, page, zero);
            let page = builder.zext(Type::I64, page);
            let entry_shift = builder.iconst(Type::I64, size_of::<u64>().ilog2() as u64);
            let entry_offset = builder.shl(page, entry_shift);
            let generations = builder.iconst(Type::I64, self.host_memory.page_generations as u64);
            let entry = builder.iadd(generations, entry_offset);
            let previous = builder.load_host(Type::I64, 8, entry);
            let marked = builder.select(valid, next, previous);
            builder.store_host(8, entry, marked);

            return;
        }

        let handled = builder.band(direct, in_memory);
        let unhandled = builder.bconst(false);
        let fallback = builder.icmp(Condition::Eq, handled, unhandled);
        builder.call_if(fallback, self.runtime.cache, &[address, code]);

        let line_shift = builder.iconst(Type::I32, CODE_LINE_SHIFT as u64);
        let ram_line = builder.lshr(physical, line_shift);
        let mem2_line = builder.lshr(mem2_offset, line_shift);
        let mem1_lines = builder.iconst(Type::I32, MEM1_LINES as u64);
        let mem2_line = builder.iadd(mem2_line, mem1_lines);
        let code_line = builder.select(in_mem2, mem2_line, ram_line);
        let code_line = builder.select(handled, code_line, zero);
        let code_line = builder.zext(Type::I64, code_line);
        let code_refcount = builder.iconst(Type::I64, self.host_memory.code_refcount as u64);
        let refcount_address = builder.iadd(code_refcount, code_line);
        let refcount = builder.load_host(Type::I32, 1, refcount_address);
        let free = builder.icmp(Condition::Eq, refcount, zero);
        let cleared = builder.band(handled, free);

        let ram = builder.iconst(Type::I64, self.host_memory.ram as u64);
        let ram_offset = builder.zext(Type::I64, physical);
        let ram_line = builder.iadd(ram, ram_offset);
        let mem2 = builder.iconst(Type::I64, self.host_memory.mem2 as u64);
        let mem2_offset = builder.zext(Type::I64, mem2_offset);
        let mem2_line = builder.iadd(mem2, mem2_offset);
        let host_line = builder.select(in_mem2, mem2_line, ram_line);
        let discarded = builder.iconst(Type::I64, self.discarded_line.as_ptr() as u64);
        let target = builder.select(cleared, host_line, discarded);
        let cleared_bits = builder.iconst(Type::I64, 0);

        for offset in (0..CODE_LINE_BYTES).step_by(size_of::<u64>()) {
            let offset = builder.iconst(Type::I64, offset as u64);
            let address = builder.iadd(target, offset);
            builder.store_host(8, address, cleared_bits);
        }
    }

    fn timebase(&self, builder: &mut FunctionBuilder) -> Value {
        let cycles = builder.get_state(self.registers.cycles);
        let divisor = builder.iconst(Type::I64, TIMEBASE_DIVISOR);
        let ticks = builder.binary(Opcode::Udiv, cycles, divisor);
        let offset = builder.get_state(self.registers.timebase_offset);

        builder.iadd(ticks, offset)
    }

    pub(super) fn system(&self, builder: &mut FunctionBuilder, instruction: Instruction, pc: u32) -> bool {
        let operation = instruction.opcode();

        match operation {
            opcode::ISYNC
            | opcode::SYNC
            | opcode::EIEIO
            | opcode::DCBT
            | opcode::DCBTST
            | opcode::DCBA
            | opcode::TLBIE
            | opcode::TLBIA
            | opcode::TLBSYNC
            | opcode::TLBLD
            | opcode::TLBLI => {}
            opcode::DCBF | opcode::DCBI | opcode::DCBST | opcode::ICBI => self.cache_instruction(builder, instruction),
            opcode::MFMSR => {
                let value = builder.get_state(self.registers.msr);
                builder.set_state(self.registers.general[instruction.rd() as usize], value);
            }
            opcode::MTMSR => {
                let value = builder.get_state(self.registers.general[instruction.rs() as usize]);
                builder.set_state(self.registers.msr, value);

                let next = builder.iconst(Type::I32, pc.wrapping_add(4) as u64);
                self.set_next_pc(builder, next);

                let interrupt = self.interrupt_pending(builder);
                builder.exit_if(interrupt);

                builder.jump(CodeLocation::at(pc.wrapping_add(4)));
            }
            opcode::RFI => {
                let current = builder.get_state(self.registers.msr);
                let saved = builder.get_state(self.registers.srr1);
                let preserve = builder.iconst(Type::I32, !RFI_MSR_MASK as u64);
                let retained = builder.band(current, preserve);
                let mask = builder.iconst(Type::I32, RFI_MSR_MASK as u64);
                let restored = builder.band(saved, mask);
                let combined = builder.bor(retained, restored);
                let mask = builder.iconst(Type::I32, !MSR_POWER_MANAGEMENT as u64);
                let msr = builder.band(combined, mask);
                builder.set_state(self.registers.msr, msr);

                let return_pc = builder.get_state(self.registers.srr0);
                let next = builder.align_down(return_pc, 4);
                self.set_next_pc(builder, next);

                let interrupt = self.interrupt_pending(builder);
                builder.exit_if(interrupt);

                builder.jump_indirect(next);
            }
            opcode::SC => {
                let taken = builder.bconst(true);
                self.exception(builder, taken, IRQ_SYSTEM_CALL);
            }
            opcode::TW | opcode::TWI => {
                let a = builder.get_state(self.registers.general[instruction.ra() as usize]);
                let b = if operation == opcode::TWI {
                    builder.iconst(Type::I32, instruction.simm() as u32 as u64)
                } else {
                    builder.get_state(self.registers.general[instruction.rb() as usize])
                };
                let mut taken = builder.bconst(false);

                for (flag, condition) in [
                    (0x10, Condition::Slt),
                    (0x08, Condition::Sgt),
                    (0x04, Condition::Eq),
                    (0x02, Condition::Ult),
                    (0x01, Condition::Ugt),
                ] {
                    if instruction.to() & flag != 0 {
                        let matches = builder.icmp(condition, a, b);
                        taken = builder.bor(taken, matches);
                    }
                }

                self.exception(builder, taken, IRQ_PROGRAM);
            }
            opcode::MTSR | opcode::MFSR => {
                let segment = self.registers.segment[instruction.sr() as usize];
                let general = self.registers.general[instruction.rd() as usize];
                let (source, destination) = if operation == opcode::MTSR {
                    (general, segment)
                } else {
                    (segment, general)
                };

                let value = builder.get_state(source);
                builder.set_state(destination, value);
            }
            opcode::MTSRIN | opcode::MFSRIN => {
                let address = builder.get_state(self.registers.general[instruction.rb() as usize]);
                let shift = builder.iconst(Type::I32, 28);
                let index = builder.lshr(address, shift);
                let general = self.registers.general[instruction.rd() as usize];
                let mut value = if operation == opcode::MTSRIN {
                    builder.get_state(general)
                } else {
                    builder.iconst(Type::I32, 0)
                };

                for (number, &slot) in self.registers.segment.iter().enumerate() {
                    let number = builder.iconst(Type::I32, number as u64);
                    let selected = builder.icmp(Condition::Eq, index, number);
                    let segment = builder.get_state(slot);

                    if operation == opcode::MTSRIN {
                        let result = builder.select(selected, value, segment);
                        builder.set_state(slot, result);
                    } else {
                        value = builder.select(selected, segment, value);
                    }
                }

                if operation == opcode::MFSRIN {
                    builder.set_state(general, value);
                }
            }
            opcode::MFSPR | opcode::MFTB => {
                let number = instruction.spr_swapped() as usize;
                let value = match number {
                    22 => {
                        let cycles = builder.get_state(self.registers.cycles);
                        let start = builder.get_state(self.registers.decrementer_cycle);
                        let before = builder.icmp(Condition::Ult, cycles, start);
                        let elapsed = builder.isub(cycles, start);
                        let zero = builder.iconst(Type::I64, 0);
                        let elapsed = builder.select(before, zero, elapsed);
                        let divisor = builder.iconst(Type::I64, TIMEBASE_DIVISOR);
                        let ticks = builder.binary(Opcode::Udiv, elapsed, divisor);
                        let ticks = builder.trunc(Type::I32, ticks);
                        let initial = builder.get_state(self.registers.decrementer_value);
                        let value = builder.isub(initial, ticks);

                        builder.set_state(self.registers.special[number].unwrap(), value);
                        value
                    }
                    268 | 269 => {
                        let timebase = self.timebase(builder);
                        let shift = builder.iconst(Type::I64, if number == 269 { 32 } else { 0 });
                        let shifted = builder.lshr(timebase, shift);

                        builder.trunc(Type::I32, shifted)
                    }
                    924..=926 => builder.iconst(Type::I32, Spr::default().read(number as u32) as u64),
                    _ => builder.get_state(
                        self.registers.special[number].unwrap_or_else(|| panic!("unknown SPR {number} at {pc:#010X}")),
                    ),
                };

                builder.set_state(self.registers.general[instruction.rd() as usize], value);
            }
            opcode::MTSPR => {
                let number = instruction.spr_swapped();
                let value = builder.get_state(self.registers.general[instruction.rs() as usize]);

                if needs_system_write(number) {
                    let number = builder.iconst(Type::I32, number as u64);
                    builder.call(self.runtime.write_special, &[number, value]);
                } else if matches!(number, 284 | 285) {
                    let (retained_mask, shift) = if number == 284 {
                        (0xFFFF_FFFF_0000_0000, 0)
                    } else {
                        (0xFFFF_FFFF, 32)
                    };

                    let current = self.timebase(builder);
                    let mask = builder.iconst(Type::I64, retained_mask);
                    let retained = builder.band(current, mask);
                    let value = builder.zext(Type::I64, value);
                    let shift = builder.iconst(Type::I64, shift);
                    let positioned = builder.shl(value, shift);
                    let next = builder.bor(retained, positioned);

                    let offset = builder.get_state(self.registers.timebase_offset);
                    let ticks = builder.isub(current, offset);
                    let offset = builder.isub(next, ticks);
                    builder.set_state(self.registers.timebase_offset, offset);
                } else {
                    let slot = self.registers.special[number as usize]
                        .unwrap_or_else(|| panic!("unknown SPR {number} at {pc:#010X}"));

                    builder.set_state(slot, value);
                }
            }
            _ => return false,
        }

        true
    }
}
