use jit_gir::{Condition, FunctionBuilder, Type, Value};

use crate::flipper::dsp::core::reg;
use crate::flipper::dsp::instruction::{Instruction, opcode};
use crate::system::SystemId;

use super::{DspFrontend, IROM_BASE, RAISED_FLAG, WORD_MASK};

const DRAM_END: u64 = 0x1000;
const COEF_END: u64 = 0x2000;
const INTERFACE_BASE: u64 = 0xFF00;
const MEMORY_INDEX_MASK: u64 = 0x0FFF;
const IMEM_INVALID_BITS: u64 = 0x7000;
const BANK_SHIFT: u64 = 10;
const INDEX_SIGN: u64 = 0x8000;

#[derive(Clone, Copy)]
enum Step {
    Increment,
    Decrement,
    Index(usize),
}

impl<const SYSTEM: SystemId> DspFrontend<SYSTEM> {
    fn memory_offset(&self, builder: &mut FunctionBuilder, address: Value) -> Value {
        let mask = builder.iconst(Type::I32, MEMORY_INDEX_MASK);
        let index = builder.band(address, mask);
        let index = builder.zext(Type::I64, index);
        let one = builder.iconst(Type::I64, 1);
        builder.shl(index, one)
    }

    fn read_data(&mut self, builder: &mut FunctionBuilder, address: Value, enabled: Value) -> Value {
        let coef_end = builder.iconst(Type::I32, COEF_END);
        let in_memory = builder.icmp(Condition::Ult, address, coef_end);

        let memory = if builder.const_value(in_memory) == Some(0) {
            builder.iconst(Type::I32, 0)
        } else {
            let offset = self.memory_offset(builder, address);
            let dram_end = builder.iconst(Type::I32, DRAM_END);
            let in_dram = builder.icmp(Condition::Ult, address, dram_end);
            let dram = builder.get_state(self.registers.dram);
            let coef = builder.get_state(self.registers.coef);
            let base = builder.select(in_dram, dram, coef);
            let pointer = builder.iadd(base, offset);
            let raw = builder.load_host(Type::I32, 2, pointer);
            builder.bswap(raw, 2)
        };

        let interface_base = builder.iconst(Type::I32, INTERFACE_BASE);
        let in_interface = builder.icmp(Condition::Uge, address, interface_base);
        let call = builder.band(in_interface, enabled);
        let interface = builder
            .call_if(call, self.functions.read, &[address])
            .expect("interface read returns a value");

        if builder.const_value(interface) != Some(0) {
            let raised = builder.test_bits(interface, RAISED_FLAG as u64);
            self.request_exit(builder, raised);
        }

        let word = builder.iconst(Type::I32, WORD_MASK);
        let interface = builder.band(interface, word);
        builder.select(in_memory, memory, interface)
    }

    fn write_data(&mut self, builder: &mut FunctionBuilder, address: Value, value: Value) {
        let offset = self.memory_offset(builder, address);
        let dram_end = builder.iconst(Type::I32, DRAM_END);
        let in_dram = builder.icmp(Condition::Ult, address, dram_end);
        let dram = builder.get_state(self.registers.dram);
        let pointer = builder.iadd(dram, offset);
        let discard = builder.iconst(Type::I64, self.discard.as_ptr() as u64);
        let pointer = builder.select(in_dram, pointer, discard);

        if builder.const_value(in_dram) != Some(0) {
            let swapped = builder.bswap(value, 2);
            builder.store_host(2, pointer, swapped);
        }

        let interface_base = builder.iconst(Type::I32, INTERFACE_BASE);
        let in_interface = builder.icmp(Condition::Uge, address, interface_base);

        if builder.const_value(in_interface) != Some(0) {
            let stop = builder
                .call_if(in_interface, self.functions.write, &[address, value])
                .expect("interface write returns a value");
            let zero = builder.iconst(Type::I32, 0);
            let stop = builder.icmp(Condition::Ne, stop, zero);
            self.request_exit(builder, stop);
        }
    }

    fn read_instruction(&self, builder: &mut FunctionBuilder, address: Value) -> Value {
        let offset = self.memory_offset(builder, address);
        let in_rom = builder.test_bits(address, IROM_BASE as u64);
        let iram = builder.get_state(self.registers.iram);
        let irom = builder.get_state(self.registers.irom);
        let base = builder.select(in_rom, irom, iram);
        let pointer = builder.iadd(base, offset);
        let raw = builder.load_host(Type::I32, 2, pointer);
        let value = builder.bswap(raw, 2);
        let invalid = builder.iconst(Type::I32, IMEM_INVALID_BITS);
        let invalid = builder.band(address, invalid);
        let zero = builder.iconst(Type::I32, 0);
        let valid = builder.icmp(Condition::Eq, invalid, zero);
        builder.select(valid, value, zero)
    }

    fn stepped_address(&self, builder: &mut FunctionBuilder, register: usize, step: Step) -> Value {
        let address = builder.get_state(self.registers.address[register]);
        let wrap = builder.get_state(self.registers.wrap[register]);
        let one = builder.iconst(Type::I32, 1);
        let limit = builder.bor(wrap, one);
        let limit = builder.shl(limit, one);
        let modulus = builder.iadd(wrap, one);

        match step {
            Step::Increment => {
                let next = builder.iadd(address, one);
                let changed = builder.bxor(next, address);
                let wrapped = builder.icmp(Condition::Ugt, changed, limit);
                let reduced = builder.isub(next, modulus);
                builder.select(wrapped, reduced, next)
            }
            Step::Decrement => {
                let next = builder.iadd(address, wrap);
                let changed = builder.bxor(next, address);
                let changed = builder.band(changed, limit);
                let wrapped = builder.icmp(Condition::Ugt, changed, wrap);
                let reduced = builder.isub(next, modulus);
                builder.select(wrapped, reduced, next)
            }
            Step::Index(source) => {
                let index = builder.get_state(self.registers.index[source]);
                let index = builder.sign_extend_inreg(index, 16);
                let next = builder.iadd(address, index);
                let changed = builder.bxor(next, address);
                let changed = builder.bxor(changed, index);
                let changed = builder.band(changed, limit);

                let wrapped_up = builder.icmp(Condition::Ugt, changed, wrap);
                let reduced = builder.isub(next, modulus);
                let forward = builder.select(wrapped_up, reduced, next);

                let raised = builder.iadd(next, modulus);
                let crossed = builder.bxor(raised, next);
                let crossed = builder.band(crossed, changed);
                let wrapped_down = builder.icmp(Condition::Ule, crossed, wrap);
                let backward = builder.select(wrapped_down, raised, next);

                let zero = builder.iconst(Type::I32, 0);
                let negative = builder.icmp(Condition::Slt, index, zero);
                builder.select(negative, backward, forward)
            }
        }
    }

    fn subtracted_address(&self, builder: &mut FunctionBuilder, register: usize) -> Value {
        let address = builder.get_state(self.registers.address[register]);
        let wrap = builder.get_state(self.registers.wrap[register]);
        let index = builder.get_state(self.registers.index[register]);
        let one = builder.iconst(Type::I32, 1);
        let word = builder.iconst(Type::I32, WORD_MASK);
        let all = builder.iconst(Type::I32, u32::MAX as u64);

        let span = builder.bor(wrap, one);
        let leading = builder.clz(span);
        let mask = builder.lshr(all, leading);

        let complement = builder.bxor(index, word);
        let low_address = builder.band(address, mask);
        let low_complement = builder.band(complement, mask);
        let sum = builder.iadd(low_address, low_complement);
        let sum = builder.iadd(sum, one);
        let carry = builder.icmp(Condition::Ugt, sum, mask);

        let difference = builder.isub(address, index);
        let modulus = builder.iadd(wrap, one);
        let lowered = builder.isub(difference, modulus);
        let raised = builder.iadd(difference, modulus);

        let low_difference = builder.band(difference, mask);
        let unwrapped = builder.bxor(wrap, mask);
        let below = builder.icmp(Condition::Ult, low_difference, unwrapped);
        let borrowed = builder.not(carry);
        let borrowed = builder.bor(borrowed, below);
        let subtracting = builder.select(borrowed, raised, difference);
        let adding = builder.select(carry, lowered, difference);

        let negative = builder.test_bits(index, INDEX_SIGN);
        let result = builder.select(negative, adding, subtracting);
        builder.band(result, word)
    }

    fn step_address(&self, builder: &mut FunctionBuilder, register: usize, step: Step) {
        let address = self.stepped_address(builder, register, step);
        builder.set_state(self.registers.address[register], address);
    }

    pub(super) fn address_register(&self, builder: &mut FunctionBuilder, instruction: Instruction) {
        let register = instruction.arn() as usize;

        match instruction.opcode() {
            opcode::DAR => self.step_address(builder, register, Step::Decrement),
            opcode::IAR => self.step_address(builder, register, Step::Increment),
            opcode::SUBARN => {
                let address = self.subtracted_address(builder, register);
                builder.set_state(self.registers.address[register], address);
            }
            opcode::ADDARN => self.step_address(builder, register, Step::Index(instruction.ix2() as usize)),
            operation => unreachable!("DSP address register operation {operation}"),
        }
    }

    fn post_step(operation: usize, register: usize) -> Option<Step> {
        match operation {
            opcode::LRRD | opcode::SRRD | opcode::ILRRD => Some(Step::Decrement),
            opcode::LRRI | opcode::SRRI | opcode::ILRRI => Some(Step::Increment),
            opcode::LRRN | opcode::SRRN | opcode::ILRRN => Some(Step::Index(register)),
            _ => None,
        }
    }

    fn short_address(&self, builder: &mut FunctionBuilder, instruction: Instruction) -> Value {
        let config = builder.get_state(self.registers.config);
        let eight = builder.iconst(Type::I32, 8);
        let high = builder.shl(config, eight);
        let low = builder.iconst(Type::I32, instruction.mem() as u64);
        let address = builder.bor(high, low);
        let word = builder.iconst(Type::I32, WORD_MASK);
        builder.band(address, word)
    }

    pub(super) fn load_store(&mut self, builder: &mut FunctionBuilder, instruction: Instruction) {
        let enabled = builder.bconst(true);
        let operation = instruction.opcode();

        match operation {
            opcode::LRI => {
                let value = builder.iconst(Type::I32, instruction.imm16() as u64);
                self.write_register(builder, instruction.r5(), value);
            }
            opcode::LR => {
                let address = builder.iconst(Type::I32, instruction.imm16() as u64);
                let value = self.read_data(builder, address, enabled);
                self.write_register(builder, instruction.r5(), value);
            }
            opcode::SR => {
                let value = self.read_register(builder, instruction.r5());
                let address = builder.iconst(Type::I32, instruction.imm16() as u64);
                self.write_data(builder, address, value);
            }
            opcode::MRR => {
                let value = self.read_register(builder, instruction.r5());
                self.write_register(builder, instruction.rdst(), value);
            }
            opcode::SI => {
                let address = builder.iconst(Type::I32, INTERFACE_BASE | instruction.mem() as u64);
                let value = builder.iconst(Type::I32, instruction.imm16() as u64);
                self.write_data(builder, address, value);
            }
            opcode::LRR | opcode::LRRD | opcode::LRRI | opcode::LRRN => {
                let source = instruction.ar2() as usize;
                let destination = instruction.r5();
                let address = builder.get_state(self.registers.address[source]);
                let value = self.read_data(builder, address, enabled);
                let stepped =
                    Self::post_step(operation, source).map(|step| self.stepped_address(builder, source, step));

                self.write_register(builder, destination, value);

                if let Some(stepped) = stepped
                    && destination as usize != source
                {
                    builder.set_state(self.registers.address[source], stepped);
                }
            }
            opcode::SRR | opcode::SRRD | opcode::SRRI | opcode::SRRN => {
                let destination = instruction.ar2() as usize;
                let value = self.read_register(builder, instruction.r5());
                let stepped = Self::post_step(operation, destination)
                    .map(|step| self.stepped_address(builder, destination, step));
                let address = builder.get_state(self.registers.address[destination]);

                self.write_data(builder, address, value);

                if let Some(stepped) = stepped {
                    builder.set_state(self.registers.address[destination], stepped);
                }
            }
            opcode::LRS => {
                let address = self.short_address(builder, instruction);
                let value = self.read_data(builder, address, enabled);
                self.write_register(builder, reg::AX0L + instruction.acsel3(), value);
            }
            opcode::SRSH | opcode::SRS => {
                let address = self.short_address(builder, instruction);
                let source = match operation {
                    opcode::SRSH => reg::AC0H + instruction.b7(),
                    _ => reg::AC0L + instruction.acsel2(),
                };
                let value = self.read_register(builder, source);
                self.write_data(builder, address, value);
            }
            opcode::ILRR | opcode::ILRRD | opcode::ILRRI | opcode::ILRRN => {
                let source = instruction.arn() as usize;
                let address = builder.get_state(self.registers.address[source]);
                let value = self.read_instruction(builder, address);
                self.write_register(builder, reg::AC0M + instruction.b7(), value);

                if let Some(step) = Self::post_step(operation, source) {
                    self.step_address(builder, source, step);
                }
            }
            _ => unreachable!("DSP load/store operation {operation}"),
        }
    }

    pub(super) fn extension_source(&self, builder: &mut FunctionBuilder, extension: u8) -> Option<Value> {
        match extension {
            0x10..=0x1F => Some(self.read_register(builder, reg::AC0L + (extension & 0x3))),
            0x20..=0x3F => Some(self.read_register(builder, reg::AC0L + ((extension >> 3) & 0x3))),
            0x80..=0xBF => {
                let accumulator = self.registers.accumulators[(extension & 0x1) as usize];
                Some(builder.get_state(accumulator.mid))
            }
            _ => None,
        }
    }

    fn step_pair(&self, builder: &mut FunctionBuilder, first: usize, first_indexed: bool, second_indexed: bool) {
        let step = |register, indexed| {
            if indexed {
                Step::Index(register)
            } else {
                Step::Increment
            }
        };

        self.step_address(builder, first, step(first, first_indexed));
        self.step_address(builder, 3, step(3, second_indexed));
    }

    pub(super) fn extension(&mut self, builder: &mut FunctionBuilder, extension: u8, source: Option<Value>) {
        let enabled = builder.bconst(true);
        let low = extension & 0xF;

        match extension {
            0x00..=0x03 => {}
            0x04..=0x0F => {
                let register = (extension & 0x3) as usize;
                let step = match extension >> 2 {
                    1 => Step::Decrement,
                    2 => Step::Increment,
                    _ => Step::Index(register),
                };
                self.step_address(builder, register, step);
            }
            0x10..=0x1F => {
                let value = source.expect("move extension source");
                self.write_register(builder, reg::AX0L + ((extension >> 2) & 0x3), value);
            }
            0x20..=0x3F => {
                let register = (extension & 0x3) as usize;
                let value = source.expect("store extension source");
                let address = builder.get_state(self.registers.address[register]);
                self.write_data(builder, address, value);

                let step = if low & 0x4 == 0 {
                    Step::Increment
                } else {
                    Step::Index(register)
                };
                self.step_address(builder, register, step);
            }
            0x40..=0x7F => {
                let register = (extension & 0x3) as usize;
                let address = builder.get_state(self.registers.address[register]);
                let value = self.read_data(builder, address, enabled);
                self.write_register(builder, reg::AX0L + ((extension >> 3) & 0x7), value);

                let step = if low & 0x4 == 0 {
                    Step::Increment
                } else {
                    Step::Index(register)
                };
                self.step_address(builder, register, step);
            }
            0x80..=0xBF => {
                let variant = low >> 1;
                let destination = reg::AX0L + ((extension >> 4) & 0x3);
                let stored = source.expect("load/store extension source");
                let first = builder.get_state(self.registers.address[0]);

                if variant & 0x1 == 0 {
                    let value = self.read_data(builder, first, enabled);
                    self.write_register(builder, destination, value);
                    let second = builder.get_state(self.registers.address[3]);
                    self.write_data(builder, second, stored);
                } else {
                    self.write_data(builder, first, stored);
                    let second = builder.get_state(self.registers.address[3]);
                    let value = self.read_data(builder, second, enabled);
                    self.write_register(builder, destination, value);
                }

                self.step_pair(builder, 0, variant & 0x2 != 0, variant & 0x4 != 0);
            }
            _ => {
                let pair = low & 0x3 == 0x3;
                let variant = low >> 2;
                let upper = (extension >> 5) & 0x1;
                let lower = (extension >> 4) & 0x1;
                let first_register = if pair {
                    upper as usize
                } else {
                    (extension & 0x3) as usize
                };

                let first = builder.get_state(self.registers.address[first_register]);
                let second = builder.get_state(self.registers.address[3]);
                let shift = builder.iconst(Type::I32, BANK_SHIFT);
                let first_bank = builder.lshr(first, shift);
                let second_bank = builder.lshr(second, shift);
                let same_bank = builder.icmp(Condition::Eq, first_bank, second_bank);
                let different_bank = builder.not(same_bank);

                let first_value = self.read_data(builder, first, enabled);

                if pair {
                    let second_value = self.read_data(builder, second, different_bank);
                    let second_value = builder.select(same_bank, first_value, second_value);
                    builder.set_state(self.registers.ax[lower as usize][1], first_value);
                    builder.set_state(self.registers.ax[lower as usize][0], second_value);
                } else {
                    self.write_register(builder, if upper != 0 { reg::AX0H } else { reg::AX0L }, first_value);
                    let second_value = self.read_data(builder, second, different_bank);
                    let second_value = builder.select(same_bank, first_value, second_value);
                    self.write_register(builder, if lower != 0 { reg::AX1H } else { reg::AX1L }, second_value);
                }

                self.step_pair(builder, first_register, variant & 0x1 != 0, variant & 0x2 != 0);
            }
        }
    }
}
