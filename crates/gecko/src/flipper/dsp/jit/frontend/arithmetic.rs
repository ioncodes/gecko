use jit_gir::{Condition, FunctionBuilder, Type, Value};

use crate::flipper::dsp::core::reg;
use crate::flipper::dsp::instruction::{Instruction, opcode};
use crate::system::SystemId;

use super::{
    ABOVE_S32, CARRY, DspFrontend, LOGICAL_ZERO, MASK_40, MULTIPLY_UNSCALED, OVERFLOW, OVERFLOW_STICKY, SIGN,
    SIGN_EXTEND_40, TOP_BITS_EQUAL, UNSIGNED_OPERANDS, ZERO,
};

const ROUNDING_HALF: u64 = 0x8000;
const ROUNDING_UNIT: u64 = 0x1_0000;
const ROUNDING_MASK: u64 = 0xFFFF;
const SHIFT_AMOUNT_MASK: u64 = 0x3F;
const SHIFT_LEFT_FLAG: u64 = 0x40;
const SHIFT_WIDTH: u64 = 64;
const STATUS_BIT_BASE: u32 = 6;
const STATUS_PROTECTED_BIT: u32 = 13;
const STATUS_UNWRITABLE_BIT: u32 = 8;
const CLEARED_PRODUCT: [u64; 4] = [0x0000, 0xFFF0, 0x00FF, 0x0010];

#[derive(Clone, Copy, PartialEq)]
enum Logic {
    Xor,
    And,
    Or,
}

impl<const SYSTEM: SystemId> DspFrontend<SYSTEM> {
    fn shifted_word(&self, builder: &mut FunctionBuilder, value: Value) -> Value {
        let value = builder.sign_extend_inreg(value, 16);
        let value = builder.sext(Type::I64, value);
        let sixteen = builder.iconst(Type::I64, 16);
        builder.shl(value, sixteen)
    }

    fn ax_pair(&self, builder: &mut FunctionBuilder, index: usize) -> Value {
        let high = builder.get_state(self.registers.ax[index][1]);
        let high = self.shifted_word(builder, high);
        let low = builder.get_state(self.registers.ax[index][0]);
        let low = builder.zext(Type::I64, low);
        builder.bor(high, low)
    }

    fn masked_40(&self, builder: &mut FunctionBuilder, value: Value) -> Value {
        let mask = builder.iconst(Type::I64, MASK_40);
        builder.band(value, mask)
    }

    fn round(&self, builder: &mut FunctionBuilder, value: Value, tie: Value) -> (Value, Value) {
        let bits = self.masked_40(builder, value);
        let fraction_mask = builder.iconst(Type::I64, ROUNDING_MASK);
        let fraction = builder.band(bits, fraction_mask);
        let half = builder.iconst(Type::I64, ROUNDING_HALF);
        let above = builder.icmp(Condition::Ugt, fraction, half);
        let exact = builder.icmp(Condition::Eq, fraction, half);
        let odd = builder.test_bits(tie, ROUNDING_UNIT);
        let tie_up = builder.band(exact, odd);
        let up = builder.bor(above, tie_up);
        let unit = builder.iconst(Type::I64, ROUNDING_UNIT);
        let sum = builder.iadd(bits, unit);
        let rounded = builder.select(up, sum, bits);
        let keep = builder.iconst(Type::I64, !ROUNDING_MASK);
        let rounded = builder.band(rounded, keep);
        let limit = builder.iconst(Type::I64, MASK_40);
        let overflowed = builder.icmp(Condition::Ugt, sum, limit);
        let carry = builder.band(up, overflowed);
        (rounded, carry)
    }

    fn write_accumulator_result(&self, builder: &mut FunctionBuilder, index: usize, result: Value, flags: [Value; 2]) {
        let [carry, overflow] = flags;
        self.set_accumulator(builder, index, result);
        self.update_result_flags(builder, result, carry, overflow);
    }

    fn clear_carry_overflow(&self, builder: &mut FunctionBuilder, index: usize, result: Value) {
        let clear = builder.bconst(false);
        self.write_accumulator_result(builder, index, result, [clear, clear]);
    }

    fn add_to_accumulator(&self, builder: &mut FunctionBuilder, index: usize, operand: Value) {
        let a = self.accumulator(builder, index);
        let result = builder.iadd(a, operand);
        self.set_accumulator(builder, index, result);
        self.update_add_flags(builder, a, operand, result);
    }

    fn sub_from_accumulator(&self, builder: &mut FunctionBuilder, index: usize, operand: Value, store: bool) {
        let a = self.accumulator(builder, index);
        let result = builder.isub(a, operand);

        if store {
            self.set_accumulator(builder, index, result);
        }

        self.update_sub_flags(builder, a, operand, result);
    }

    fn combine_product_flags(&self, builder: &mut FunctionBuilder, carry: Value, overflow: Value, sticky: Value) {
        self.write_status(builder, &[(CARRY, carry), (OVERFLOW, overflow)]);

        let sticky = builder.bor(sticky, overflow);
        self.write_status(builder, &[(OVERFLOW_STICKY, sticky)]);
    }

    fn add_product(&self, builder: &mut FunctionBuilder, index: usize, subtract: bool) {
        let a = self.accumulator(builder, index);
        let (product_carry, product_overflow) = self.product_flags(builder);
        let b = self.product(builder);
        let sticky = self.status_bit(builder, OVERFLOW_STICKY);

        let (result, (carry, overflow)) = if subtract {
            let result = builder.isub(a, b);
            let flags = self.sub_flags(builder, a, b, result);
            let borrow = builder.not(product_carry);
            (result, (builder.bxor(flags.0, borrow), flags.1))
        } else {
            let result = builder.iadd(a, b);
            let flags = self.add_flags(builder, a, b, result);
            (result, (builder.bxor(flags.0, product_carry), flags.1))
        };
        let overflow = builder.bxor(overflow, product_overflow);

        self.set_accumulator(builder, index, result);
        let flags = self.result_flags(builder, result);
        self.write_status(builder, &flags);
        self.combine_product_flags(builder, carry, overflow, sticky);
    }

    fn move_product(&self, builder: &mut FunctionBuilder, index: usize, round: bool) {
        let (carry, overflow) = self.product_flags(builder);
        let product = self.product(builder);

        let (value, carry) = if round {
            let (rounded, rounding_carry) = self.round(builder, product, product);
            (rounded, builder.bor(carry, rounding_carry))
        } else {
            (product, carry)
        };

        self.write_accumulator_result(builder, index, value, [carry, overflow]);
        self.set_sticky_overflow(builder, overflow);
    }

    fn logic(&self, builder: &mut FunctionBuilder, index: usize, operation: Logic, operand: Value) {
        let mid = builder.get_state(self.registers.accumulators[index].mid);
        let result = match operation {
            Logic::Xor => builder.bxor(mid, operand),
            Logic::And => builder.band(mid, operand),
            Logic::Or => builder.bor(mid, operand),
        };

        builder.set_state(self.registers.accumulators[index].mid, result);
        self.logic_flags(builder, index);
    }

    fn logic_flags(&self, builder: &mut FunctionBuilder, index: usize) {
        let result = builder.get_state(self.registers.accumulators[index].mid);
        let accumulator = self.accumulator(builder, index);
        let [_, _, above, _] = self.result_flags(builder, accumulator);
        let sign = builder.test_bits(result, 0x8000);
        let zero = builder.iconst(Type::I32, 0);
        let is_zero = builder.icmp(Condition::Eq, result, zero);
        let one = builder.iconst(Type::I32, 1);
        let shifted = builder.shl(result, one);
        let differing = builder.bxor(result, shifted);
        let top_differ = builder.test_bits(differing, 0x8000);
        let top_equal = builder.not(top_differ);
        let clear = builder.bconst(false);

        self.write_status(
            builder,
            &[
                (SIGN, sign),
                (ZERO, is_zero),
                above,
                (TOP_BITS_EQUAL, top_equal),
                (OVERFLOW, clear),
                (CARRY, clear),
            ],
        );
    }

    fn dynamic_shift(&self, builder: &mut FunctionBuilder, index: usize, amount: Value, logical: bool, reversed: bool) {
        let mask = builder.iconst(Type::I32, SHIFT_AMOUNT_MASK);
        let low = builder.band(amount, mask);
        let left_flag = builder.test_bits(amount, SHIFT_LEFT_FLAG);
        let width = builder.iconst(Type::I32, SHIFT_WIDTH);
        let negated = builder.isub(width, low);
        let negated = builder.band(negated, mask);
        let count = builder.select(left_flag, negated, low);
        let count = builder.zext(Type::I64, count);
        let left = if reversed { builder.not(left_flag) } else { left_flag };

        let accumulator = self.accumulator(builder, index);
        let bits = self.masked_40(builder, accumulator);
        let shifted_left = builder.shl(bits, count);
        let shifted_right = if logical {
            builder.lshr(bits, count)
        } else {
            builder.ashr(accumulator, count)
        };
        let value = builder.select(left, shifted_left, shifted_right);

        self.clear_carry_overflow(builder, index, value);
    }

    pub(super) fn arithmetic(&mut self, builder: &mut FunctionBuilder, instruction: Instruction) {
        let operation = instruction.opcode();
        let d = instruction.b7() as usize;

        match operation {
            opcode::ADDR_ | opcode::SUBR => {
                let operand = self.read_register(builder, reg::AX0L + instruction.ss());
                let operand = self.shifted_word(builder, operand);

                if operation == opcode::ADDR_ {
                    self.add_to_accumulator(builder, d, operand);
                } else {
                    self.sub_from_accumulator(builder, d, operand, true);
                }
            }
            opcode::ADDAX | opcode::SUBAX => {
                let operand = self.ax_pair(builder, instruction.b6() as usize);

                if operation == opcode::ADDAX {
                    self.add_to_accumulator(builder, d, operand);
                } else {
                    self.sub_from_accumulator(builder, d, operand, true);
                }
            }
            opcode::ADD | opcode::SUB => {
                let operand = self.accumulator(builder, 1 - d);

                if operation == opcode::ADD {
                    self.add_to_accumulator(builder, d, operand);
                } else {
                    self.sub_from_accumulator(builder, d, operand, true);
                }
            }
            opcode::ADDP | opcode::SUBP => self.add_product(builder, d, operation == opcode::SUBP),
            opcode::ADDAXL => {
                let low = builder.get_state(self.registers.ax[instruction.b6() as usize][0]);
                let operand = builder.zext(Type::I64, low);
                self.add_to_accumulator(builder, d, operand);
            }
            opcode::ADDPAXZ => {
                let (product_carry, product_overflow) = self.product_flags(builder);
                let product = self.product(builder);
                let high = builder.get_state(self.registers.ax[instruction.b6() as usize][1]);
                let operand = self.shifted_word(builder, high);
                let sticky = self.status_bit(builder, OVERFLOW_STICKY);

                let bits = self.masked_40(builder, product);
                let tie = builder.iadd(bits, operand);
                let tie = self.masked_40(builder, tie);
                let (rounded, rounding_carry) = self.round(builder, product, tie);
                let sum = builder.iadd(rounded, operand);
                let keep = builder.iconst(Type::I64, !ROUNDING_MASK);
                let result = builder.band(sum, keep);
                let (carry, overflow) = self.add_flags(builder, rounded, operand, result);
                let product_carry = builder.bor(product_carry, rounding_carry);
                let carry = builder.bxor(carry, product_carry);
                let overflow = builder.bxor(overflow, product_overflow);

                self.set_accumulator(builder, d, result);
                let flags = self.result_flags(builder, result);
                self.write_status(builder, &flags);
                self.combine_product_flags(builder, carry, overflow, sticky);
            }
            opcode::CMP => {
                let operand = self.accumulator(builder, 1);
                self.sub_from_accumulator(builder, 0, operand, false);
            }
            opcode::CMPAXH => {
                let high = builder.get_state(self.registers.ax[instruction.b3() as usize][1]);
                let operand = self.shifted_word(builder, high);
                self.sub_from_accumulator(builder, instruction.b4() as usize, operand, false);
            }
            opcode::TST => {
                let accumulator = self.accumulator(builder, instruction.b4() as usize);
                let flags = self.result_flags(builder, accumulator);
                let clear = builder.bconst(false);
                self.write_status(builder, &flags);
                self.write_status(builder, &[(CARRY, clear), (OVERFLOW, clear)]);
            }
            opcode::TSTPROD => {
                let (carry, overflow) = self.product_flags(builder);
                let product = self.product(builder);
                self.update_result_flags(builder, product, carry, overflow);
                self.set_sticky_overflow(builder, overflow);
            }
            opcode::TSTAXH => {
                let high = builder.get_state(self.registers.ax[d][1]);
                let value = self.shifted_word(builder, high);
                let flags = self.result_flags(builder, value);
                let clear = builder.bconst(false);
                self.write_status(builder, &flags);
                self.write_status(builder, &[(ABOVE_S32, clear), (CARRY, clear), (OVERFLOW, clear)]);
            }
            opcode::CLR => {
                let zero = builder.iconst(Type::I64, 0);
                let set = builder.bconst(true);
                let clear = builder.bconst(false);
                self.set_accumulator(builder, instruction.b4() as usize, zero);
                self.write_status(
                    builder,
                    &[
                        (TOP_BITS_EQUAL, set),
                        (ABOVE_S32, clear),
                        (SIGN, clear),
                        (ZERO, set),
                        (OVERFLOW, clear),
                        (CARRY, clear),
                    ],
                );
            }
            opcode::CLRP => {
                let slots = [
                    self.registers.product_low,
                    self.registers.product_mid1,
                    self.registers.product_high,
                    self.registers.product_mid2,
                ];

                for (slot, value) in slots.into_iter().zip(CLEARED_PRODUCT) {
                    let value = builder.iconst(Type::I32, value);
                    builder.set_state(slot, value);
                }
            }
            opcode::CLRL => {
                let accumulator = self.accumulator(builder, d);
                let (rounded, carry) = self.round(builder, accumulator, accumulator);
                let clear = builder.bconst(false);
                self.write_accumulator_result(builder, d, rounded, [carry, clear]);
            }
            opcode::ADDI | opcode::ADDIS => {
                let immediate = if operation == opcode::ADDI {
                    instruction.imm16() as i16
                } else {
                    instruction.simm()
                };
                let operand = builder.iconst(Type::I64, ((immediate as i64) << 16) as u64);
                self.add_to_accumulator(builder, d, operand);
            }
            opcode::CMPI | opcode::CMPIS => {
                let immediate = if operation == opcode::CMPI {
                    instruction.imm16() as i16
                } else {
                    instruction.simm()
                };
                let operand = builder.iconst(Type::I64, ((immediate as i64) << 16) as u64);
                self.sub_from_accumulator(builder, d, operand, false);
            }
            opcode::XORI | opcode::ANDI | opcode::ORI => {
                let operand = builder.iconst(Type::I32, instruction.imm16() as u64);
                let logic = match operation {
                    opcode::XORI => Logic::Xor,
                    opcode::ANDI => Logic::And,
                    _ => Logic::Or,
                };
                self.logic(builder, d, logic, operand);
            }
            opcode::ANDF | opcode::ANDCF => {
                let immediate = builder.iconst(Type::I32, instruction.imm16() as u64);
                let mid = builder.get_state(self.registers.accumulators[d].mid);
                let masked = builder.band(mid, immediate);
                let expected = if operation == opcode::ANDF {
                    builder.iconst(Type::I32, 0)
                } else {
                    immediate
                };
                let logical_zero = builder.icmp(Condition::Eq, masked, expected);
                self.write_status(builder, &[(LOGICAL_ZERO, logical_zero)]);
            }
            opcode::LRIS => {
                let value = builder.iconst(Type::I32, instruction.simm() as u16 as u64);
                self.write_register(builder, reg::AX0L + instruction.acsel3(), value);
            }
            opcode::INCM | opcode::INC => {
                let step = if operation == opcode::INCM { ROUNDING_UNIT } else { 1 };
                let operand = builder.iconst(Type::I64, step);
                self.add_to_accumulator(builder, d, operand);
            }
            opcode::DECM | opcode::DEC => {
                let step = if operation == opcode::DECM { ROUNDING_UNIT } else { 1 };
                let operand = builder.iconst(Type::I64, step);
                self.sub_from_accumulator(builder, d, operand, true);
            }
            opcode::NEG => {
                let a = self.accumulator(builder, d);
                let zero = builder.iconst(Type::I64, 0);
                let result = builder.isub(zero, a);
                self.set_accumulator(builder, d, result);
                self.update_sub_flags(builder, zero, a, result);
            }
            opcode::ABS_AC => {
                let index = instruction.b4() as usize;
                let a = self.accumulator(builder, index);
                let zero = builder.iconst(Type::I64, 0);
                let negative = builder.icmp(Condition::Slt, a, zero);
                let negated = builder.isub(zero, a);
                let value = builder.select(negative, negated, a);
                self.set_accumulator(builder, index, value);

                let result = self.accumulator(builder, index);
                let still_negative = builder.icmp(Condition::Slt, result, zero);
                let overflow = builder.band(negative, still_negative);
                let clear = builder.bconst(false);
                self.update_result_flags(builder, result, clear, overflow);
                self.set_sticky_overflow(builder, overflow);
            }
            opcode::XORR | opcode::ANDR | opcode::ORR => {
                let operand = builder.get_state(self.registers.ax[instruction.b6() as usize][1]);
                let logic = match operation {
                    opcode::XORR => Logic::Xor,
                    opcode::ANDR => Logic::And,
                    _ => Logic::Or,
                };
                self.logic(builder, d, logic, operand);
            }
            opcode::ANDC | opcode::ORC | opcode::XORC => {
                let operand = builder.get_state(self.registers.accumulators[1 - d].mid);
                let logic = match operation {
                    opcode::XORC => Logic::Xor,
                    opcode::ANDC => Logic::And,
                    _ => Logic::Or,
                };
                self.logic(builder, d, logic, operand);
            }
            opcode::NOT_AC => {
                let mid = builder.get_state(self.registers.accumulators[d].mid);
                let inverted = builder.bnot(mid);
                builder.set_state(self.registers.accumulators[d].mid, inverted);
                self.logic_flags(builder, d);
            }
            opcode::MOVR => {
                let operand = self.read_register(builder, reg::AX0L + instruction.ss());
                let value = self.shifted_word(builder, operand);
                self.clear_carry_overflow(builder, d, value);
            }
            opcode::MOVAX => {
                let value = self.ax_pair(builder, instruction.b6() as usize);
                self.clear_carry_overflow(builder, d, value);
            }
            opcode::MOV => {
                let value = self.accumulator(builder, 1 - d);
                self.clear_carry_overflow(builder, d, value);
            }
            opcode::MOVP | opcode::MOVPZ => self.move_product(builder, d, operation == opcode::MOVPZ),
            opcode::MOVNP => {
                let product = self.product(builder);
                let (carry, overflow) = self.product_flags(builder);
                let zero = builder.iconst(Type::I64, 0);
                let value = builder.isub(zero, product);
                let bits = self.masked_40(builder, product);
                let product_zero = builder.icmp(Condition::Eq, bits, zero);
                let no_carry = builder.not(carry);
                let carry = builder.bxor(no_carry, product_zero);
                self.write_accumulator_result(builder, d, value, [carry, overflow]);
                self.set_sticky_overflow(builder, overflow);
            }
            opcode::LSL | opcode::ASL | opcode::LSL16 => {
                let amount = if operation == opcode::LSL16 {
                    16
                } else {
                    instruction.shift() as u64
                };
                let accumulator = self.accumulator(builder, d);
                let bits = self.masked_40(builder, accumulator);
                let amount = builder.iconst(Type::I64, amount);
                let value = builder.shl(bits, amount);
                self.clear_carry_overflow(builder, d, value);
            }
            opcode::LSR | opcode::LSR16 => {
                let amount = match operation {
                    opcode::LSR16 => 16,
                    _ => (SHIFT_WIDTH - instruction.shift() as u64) % SHIFT_WIDTH,
                };
                let accumulator = self.accumulator(builder, d);
                let bits = self.masked_40(builder, accumulator);
                let amount = builder.iconst(Type::I64, amount);
                let value = builder.lshr(bits, amount);
                self.clear_carry_overflow(builder, d, value);
            }
            opcode::ASR | opcode::ASR16 => {
                let (index, amount) = match operation {
                    opcode::ASR16 => (instruction.b4() as usize, 16),
                    _ => (d, (SHIFT_WIDTH - instruction.shift() as u64) % SHIFT_WIDTH),
                };
                let accumulator = self.accumulator(builder, index);
                let amount = builder.iconst(Type::I64, amount);
                let value = builder.ashr(accumulator, amount);
                self.clear_carry_overflow(builder, index, value);
            }
            opcode::LSRN | opcode::ASRN => {
                let amount = builder.get_state(self.registers.accumulators[1].mid);
                self.dynamic_shift(builder, 0, amount, operation == opcode::LSRN, false);
            }
            opcode::LSRNRX | opcode::ASRNRX => {
                let amount = builder.get_state(self.registers.ax[instruction.b6() as usize][1]);
                self.dynamic_shift(builder, d, amount, operation == opcode::LSRNRX, true);
            }
            opcode::LSRNR | opcode::ASRNR => {
                let amount = builder.get_state(self.registers.accumulators[1 - d].mid);
                self.dynamic_shift(builder, d, amount, operation == opcode::LSRNR, true);
            }
            opcode::SBCLR | opcode::SBSET => {
                let bit = STATUS_BIT_BASE + instruction.bit3() as u32;
                let protected =
                    bit == STATUS_PROTECTED_BIT || (operation == opcode::SBSET && bit == STATUS_UNWRITABLE_BIT);

                if !protected {
                    let set = builder.bconst(operation == opcode::SBSET);
                    self.write_status(builder, &[(1 << bit, set)]);
                }
            }
            opcode::M2 | opcode::M0 => {
                let set = builder.bconst(operation == opcode::M0);
                self.write_status(builder, &[(MULTIPLY_UNSCALED, set)]);
            }
            opcode::CLR15 | opcode::SET15 => {
                let set = builder.bconst(operation == opcode::SET15);
                self.write_status(builder, &[(UNSIGNED_OPERANDS, set)]);
            }
            opcode::SET16 | opcode::SET40 => {
                let set = builder.bconst(operation == opcode::SET40);
                self.write_status(builder, &[(SIGN_EXTEND_40, set)]);
            }
            _ => unimplemented!("DSP JIT operation {operation} ({:#010X})", instruction.0),
        }
    }

    fn scaled_product(&self, builder: &mut FunctionBuilder, a: Value, b: Value) -> Value {
        let product = builder.imul(a, b);
        let one = builder.iconst(Type::I64, 1);
        let doubled = builder.shl(product, one);
        let unscaled = self.status_bit(builder, MULTIPLY_UNSCALED);
        builder.select(unscaled, product, doubled)
    }

    fn signed_word(&self, builder: &mut FunctionBuilder, value: Value) -> Value {
        let value = builder.sign_extend_inreg(value, 16);
        builder.sext(Type::I64, value)
    }

    fn mulx_product(&self, builder: &mut FunctionBuilder, s: u8, t: u8) -> Value {
        let a = builder.get_state(self.registers.ax[0][s as usize]);
        let b = builder.get_state(self.registers.ax[1][t as usize]);
        let signed_a = self.signed_word(builder, a);
        let signed_b = self.signed_word(builder, b);
        let unsigned_a = builder.zext(Type::I64, a);
        let unsigned_b = builder.zext(Type::I64, b);

        let signed = builder.imul(signed_a, signed_b);
        let unsigned = match (s, t) {
            (0, 0) => builder.imul(unsigned_a, unsigned_b),
            (0, _) => builder.imul(unsigned_a, signed_b),
            (_, 0) => builder.imul(unsigned_b, signed_a),
            _ => signed,
        };
        let mode = self.status_bit(builder, UNSIGNED_OPERANDS);
        let product = builder.select(mode, unsigned, signed);

        let one = builder.iconst(Type::I64, 1);
        let doubled = builder.shl(product, one);
        let unscaled = self.status_bit(builder, MULTIPLY_UNSCALED);
        builder.select(unscaled, product, doubled)
    }

    fn ax_operands(&self, builder: &mut FunctionBuilder, index: usize) -> (Value, Value) {
        let low = builder.get_state(self.registers.ax[index][0]);
        let high = builder.get_state(self.registers.ax[index][1]);
        (self.signed_word(builder, low), self.signed_word(builder, high))
    }

    fn mulc_operands(&self, builder: &mut FunctionBuilder, s: u8, t: u8) -> (Value, Value) {
        let mid = builder.get_state(self.registers.accumulators[s as usize].mid);
        let high = builder.get_state(self.registers.ax[t as usize][1]);
        (self.signed_word(builder, mid), self.signed_word(builder, high))
    }

    pub(super) fn multiply(&mut self, builder: &mut FunctionBuilder, instruction: Instruction) {
        let operation = instruction.opcode();
        let d = instruction.b7() as usize;
        let (s, t) = (instruction.b3(), instruction.b4());

        let product = match operation {
            opcode::MUL | opcode::MULMV | opcode::MULMVZ | opcode::MULAC => {
                let (a, b) = self.ax_operands(builder, t as usize);
                self.scaled_product(builder, a, b)
            }
            opcode::MULC | opcode::MULCMV | opcode::MULCMVZ | opcode::MULCAC => {
                let (a, b) = self.mulc_operands(builder, s, t);
                self.scaled_product(builder, a, b)
            }
            opcode::MULAXH => {
                let high = builder.get_state(self.registers.ax[0][1]);
                let value = self.signed_word(builder, high);
                self.scaled_product(builder, value, value)
            }
            opcode::MULX | opcode::MULXMV | opcode::MULXMVZ | opcode::MULXAC => Value::NONE,
            opcode::MADD | opcode::MSUB => {
                let (a, b) = self.ax_operands(builder, d);
                self.scaled_product(builder, a, b)
            }
            opcode::MADDX | opcode::MSUBX => {
                let (a, b) = self.mulx_operand_words(builder, instruction.b6(), instruction.b7());
                self.scaled_product(builder, a, b)
            }
            opcode::MADDC | opcode::MSUBC => {
                let (a, b) = self.mulc_operands(builder, instruction.b6(), instruction.b7());
                self.scaled_product(builder, a, b)
            }
            _ => unreachable!("DSP multiply operation {operation}"),
        };

        match operation {
            opcode::MULMV | opcode::MULXMV | opcode::MULCMV => self.move_product(builder, d, false),
            opcode::MULMVZ | opcode::MULXMVZ | opcode::MULCMVZ => self.move_product(builder, d, true),
            opcode::MULAC | opcode::MULXAC | opcode::MULCAC => self.add_product(builder, d, false),
            _ => {}
        }

        let product = match operation {
            opcode::MULX | opcode::MULXMV | opcode::MULXMVZ | opcode::MULXAC => self.mulx_product(builder, s, t),
            opcode::MADD | opcode::MADDX | opcode::MADDC => {
                let current = self.product(builder);
                builder.iadd(current, product)
            }
            opcode::MSUB | opcode::MSUBX | opcode::MSUBC => {
                let current = self.product(builder);
                builder.isub(current, product)
            }
            _ => product,
        };

        self.set_product(builder, product);
    }

    fn mulx_operand_words(&self, builder: &mut FunctionBuilder, s: u8, t: u8) -> (Value, Value) {
        let a = builder.get_state(self.registers.ax[0][s as usize]);
        let b = builder.get_state(self.registers.ax[1][t as usize]);
        (self.signed_word(builder, a), self.signed_word(builder, b))
    }
}
