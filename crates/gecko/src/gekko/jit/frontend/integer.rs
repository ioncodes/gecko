use jit_gir::{Condition, FlagCondition, FunctionBuilder, Opcode, Type};

use crate::gekko::condition::field_mask;
use crate::gekko::instruction::{Instruction, opcode};
use crate::gekko::interpreter::rotate;
use crate::system::SystemId;

use super::{
    CONDITION_FIELD_BITS, CONDITION_FIELD_MASK, CONDITION_TOP_FIELD_SHIFT, GekkoFrontend, XER_CARRY,
    XER_CONDITION_FLAGS,
};

impl<const SYSTEM: SystemId> GekkoFrontend<SYSTEM> {
    pub(super) fn integer(&self, builder: &mut FunctionBuilder, instruction: Instruction) -> bool {
        let operation = instruction.opcode();
        let general = &self.registers.general;
        let zero = builder.iconst(Type::I32, 0);
        let mut record = instruction.rc();
        let mut destination = instruction.rd();

        let result = match operation {
            opcode::ADDI | opcode::ADDIS => {
                let a = if instruction.ra() == 0 {
                    zero
                } else {
                    builder.get_state(general[instruction.ra() as usize])
                };
                let immediate = if operation == opcode::ADDIS {
                    instruction.simm().wrapping_shl(16)
                } else {
                    instruction.simm()
                };
                let b = builder.iconst(Type::I32, immediate as u32 as u64);

                record = false;
                builder.iadd(a, b)
            }
            opcode::ORI | opcode::ORIS | opcode::XORI | opcode::XORIS | opcode::ANDI_DOT | opcode::ANDIS_DOT => {
                destination = instruction.ra();
                let a = builder.get_state(general[instruction.rs() as usize]);
                let shift = if matches!(operation, opcode::ORIS | opcode::XORIS | opcode::ANDIS_DOT) {
                    16
                } else {
                    0
                };
                let immediate = (instruction.uimm() as u32) << shift;
                let b = builder.iconst(Type::I32, immediate as u64);

                record = matches!(operation, opcode::ANDI_DOT | opcode::ANDIS_DOT);

                match operation {
                    opcode::ORI | opcode::ORIS => builder.bor(a, b),
                    opcode::XORI | opcode::XORIS => builder.bxor(a, b),
                    _ => builder.band(a, b),
                }
            }
            opcode::ADDX
            | opcode::ADDCX
            | opcode::ADDEX
            | opcode::ADDZEX
            | opcode::ADDMEX
            | opcode::SUBFX
            | opcode::SUBFCX
            | opcode::SUBFEX
            | opcode::SUBFZEX
            | opcode::SUBFMEX
            | opcode::NEGX => {
                let subtract = matches!(
                    operation,
                    opcode::SUBFX | opcode::SUBFCX | opcode::SUBFEX | opcode::SUBFZEX | opcode::SUBFMEX | opcode::NEGX
                );
                let a = builder.get_state(general[instruction.ra() as usize]);
                let b = match operation {
                    opcode::ADDZEX | opcode::SUBFZEX | opcode::NEGX => zero,
                    opcode::ADDMEX | opcode::SUBFMEX => builder.iconst(Type::I32, u32::MAX as u64),
                    _ => builder.get_state(general[instruction.rb() as usize]),
                };
                let (a, b) = if subtract { (b, a) } else { (a, b) };
                let extended = matches!(
                    operation,
                    opcode::ADDEX
                        | opcode::ADDZEX
                        | opcode::ADDMEX
                        | opcode::SUBFEX
                        | opcode::SUBFZEX
                        | opcode::SUBFMEX
                );
                let carry = extended || matches!(operation, opcode::ADDCX | opcode::SUBFCX);
                let arithmetic = if subtract { Opcode::Isub } else { Opcode::Iadd };

                if !carry && !instruction.oe() {
                    builder.binary(arithmetic, a, b)
                } else {
                    let (result, flags) = if extended {
                        let carry = self.read_xer_flag(builder, XER_CARRY);
                        let arithmetic = if subtract { Opcode::Isbc } else { Opcode::Iadc };
                        builder.ternary_flags(arithmetic, a, b, carry)
                    } else {
                        builder.binary_flags(arithmetic, a, b)
                    };
                    let carried = if carry {
                        Some(builder.test_flags(flags, FlagCondition::Carry))
                    } else {
                        None
                    };
                    let overflow = if instruction.oe() {
                        Some(builder.test_flags(flags, FlagCondition::Overflow))
                    } else {
                        None
                    };

                    if let Some(carried) = carried {
                        self.write_xer_flag(builder, XER_CARRY, carried);
                    }

                    if let Some(overflow) = overflow {
                        self.write_overflow(builder, overflow);
                    }

                    result
                }
            }
            opcode::ADDIC | opcode::ADDIC_DOT | opcode::SUBFIC => {
                let a = builder.get_state(general[instruction.ra() as usize]);
                let b = builder.iconst(Type::I32, instruction.simm() as u32 as u64);
                let (result, flags) = if operation == opcode::SUBFIC {
                    builder.binary_flags(Opcode::Isub, b, a)
                } else {
                    builder.binary_flags(Opcode::Iadd, a, b)
                };
                let carry = builder.test_flags(flags, FlagCondition::Carry);
                self.write_xer_flag(builder, XER_CARRY, carry);

                record = operation == opcode::ADDIC_DOT;
                result
            }
            opcode::DIVWX | opcode::DIVWUX => {
                let a = builder.get_state(general[instruction.ra() as usize]);
                let b = builder.get_state(general[instruction.rb() as usize]);
                let mut bad = builder.icmp(Condition::Eq, b, zero);
                let negative_one = builder.iconst(Type::I32, u32::MAX as u64);

                if operation == opcode::DIVWX {
                    let minimum = builder.iconst(Type::I32, i32::MIN as u32 as u64);
                    let minimum = builder.icmp(Condition::Eq, a, minimum);
                    let negative_one = builder.icmp(Condition::Eq, b, negative_one);
                    let overflow = builder.band(minimum, negative_one);
                    bad = builder.bor(bad, overflow);
                }

                let one = builder.iconst(Type::I32, 1);
                let divisor = builder.select(bad, one, b);
                let quotient = builder.binary(
                    if operation == opcode::DIVWX {
                        Opcode::Sdiv
                    } else {
                        Opcode::Udiv
                    },
                    a,
                    divisor,
                );
                let exceptional = if operation == opcode::DIVWX {
                    let negative = builder.icmp(Condition::Slt, a, zero);
                    builder.select(negative, negative_one, zero)
                } else {
                    zero
                };
                let result = builder.select(bad, exceptional, quotient);

                if instruction.oe() {
                    self.write_overflow(builder, bad);
                }

                result
            }
            opcode::MULLI | opcode::MULLWX | opcode::MULHWX | opcode::MULHWUX => {
                let a = builder.get_state(general[instruction.ra() as usize]);
                let b = if operation == opcode::MULLI {
                    builder.iconst(Type::I32, instruction.simm() as u32 as u64)
                } else {
                    builder.get_state(general[instruction.rb() as usize])
                };
                let signed = operation != opcode::MULHWUX;
                let a = if signed {
                    builder.sext(Type::I64, a)
                } else {
                    builder.zext(Type::I64, a)
                };
                let b = if signed {
                    builder.sext(Type::I64, b)
                } else {
                    builder.zext(Type::I64, b)
                };
                let product = builder.imul(a, b);
                let value = if matches!(operation, opcode::MULHWX | opcode::MULHWUX) {
                    let shift = builder.iconst(Type::I64, 32);
                    builder.lshr(product, shift)
                } else {
                    product
                };
                let result = builder.trunc(Type::I32, value);

                if operation == opcode::MULLWX && instruction.oe() {
                    let extended = builder.sext(Type::I64, result);
                    let overflow = builder.icmp(Condition::Ne, product, extended);
                    self.write_overflow(builder, overflow);
                }

                record &= operation != opcode::MULLI;
                result
            }
            opcode::ANDX
            | opcode::ORX
            | opcode::XORX
            | opcode::NANDX
            | opcode::NORX
            | opcode::ANDCX
            | opcode::ORCX
            | opcode::EQVX => {
                destination = instruction.ra();
                let a = builder.get_state(general[instruction.rs() as usize]);
                let b = builder.get_state(general[instruction.rb() as usize]);
                let b = if matches!(operation, opcode::ANDCX | opcode::ORCX) {
                    builder.bnot(b)
                } else {
                    b
                };
                let result = match operation {
                    opcode::ANDX | opcode::ANDCX | opcode::NANDX => builder.band(a, b),
                    opcode::ORX | opcode::ORCX | opcode::NORX => builder.bor(a, b),
                    _ => builder.bxor(a, b),
                };

                if matches!(operation, opcode::NANDX | opcode::NORX | opcode::EQVX) {
                    builder.bnot(result)
                } else {
                    result
                }
            }
            opcode::RLWINMX | opcode::RLWIMIX | opcode::RLWNMX => {
                destination = instruction.ra();
                let source = builder.get_state(general[instruction.rs() as usize]);
                let amount = if operation == opcode::RLWNMX {
                    let amount = builder.get_state(general[instruction.rb() as usize]);
                    builder.isub(zero, amount)
                } else {
                    builder.iconst(Type::I32, u64::from((32 - instruction.sh() as u32) & 31))
                };
                let rotated = builder.rotr(source, amount);
                let mask = rotate::mask(instruction.mb() as u32, instruction.me() as u32);
                let mask_value = builder.iconst(Type::I32, mask as u64);
                let rotated = builder.band(rotated, mask_value);

                if operation == opcode::RLWIMIX {
                    let old = builder.get_state(general[destination as usize]);
                    let mask = builder.iconst(Type::I32, !mask as u64);
                    let old = builder.band(old, mask);
                    builder.bor(old, rotated)
                } else {
                    rotated
                }
            }
            opcode::SLWX | opcode::SRWX | opcode::SRAWX | opcode::SRAWIX => {
                destination = instruction.ra();
                let source = builder.get_state(general[instruction.rs() as usize]);
                let count = if operation == opcode::SRAWIX {
                    builder.iconst(Type::I32, instruction.sh() as u64)
                } else {
                    builder.get_state(general[instruction.rb() as usize])
                };
                let mask = builder.iconst(Type::I32, 63);
                let count = builder.band(count, mask);
                let width = builder.iconst(Type::I32, 32);
                let large = builder.icmp(Condition::Uge, count, width);
                let shifted = match operation {
                    opcode::SLWX => builder.shl(source, count),
                    opcode::SRWX => builder.lshr(source, count),
                    _ => builder.ashr(source, count),
                };

                if matches!(operation, opcode::SRAWX | opcode::SRAWIX) {
                    let sign_shift = builder.iconst(Type::I32, 31);
                    let sign = builder.ashr(source, sign_shift);
                    let restored = builder.shl(shifted, count);
                    let lost = builder.icmp(Condition::Ne, restored, source);
                    let lost = builder.bor(lost, large);
                    let negative = builder.icmp(Condition::Slt, source, zero);
                    let carry = builder.band(negative, lost);
                    self.write_xer_flag(builder, XER_CARRY, carry);
                    builder.select(large, sign, shifted)
                } else {
                    builder.select(large, zero, shifted)
                }
            }
            opcode::CNTLZWX | opcode::EXTSBX | opcode::EXTSHX => {
                destination = instruction.ra();
                let source = builder.get_state(general[instruction.rs() as usize]);

                match operation {
                    opcode::CNTLZWX => builder.clz(source),
                    opcode::EXTSBX => builder.sign_extend_inreg(source, 8),
                    _ => builder.sign_extend_inreg(source, 16),
                }
            }
            opcode::CMP | opcode::CMPI | opcode::CMPL | opcode::CMPLI => {
                let a = builder.get_state(general[instruction.ra() as usize]);
                let b = match operation {
                    opcode::CMPI => builder.iconst(Type::I32, instruction.simm() as u32 as u64),
                    opcode::CMPLI => builder.iconst(Type::I32, instruction.uimm() as u64),
                    _ => builder.get_state(general[instruction.rb() as usize]),
                };

                self.compare(
                    builder,
                    instruction.crfd(),
                    a,
                    b,
                    matches!(operation, opcode::CMP | opcode::CMPI),
                );
                return true;
            }
            opcode::MFCR => {
                record = false;
                builder.get_state(self.registers.condition)
            }
            opcode::MTCRF => {
                let mask = field_mask(instruction.crm());
                let source = builder.get_state(general[instruction.rs() as usize]);
                let mask_value = builder.iconst(Type::I32, mask as u64);
                let source = builder.band(source, mask_value);
                let old = builder.get_state(self.registers.condition);
                let mask = builder.iconst(Type::I32, !mask as u64);
                let old = builder.band(old, mask);
                let result = builder.bor(old, source);
                builder.set_state(self.registers.condition, result);

                return true;
            }
            opcode::MCRF => {
                let cr = builder.get_state(self.registers.condition);
                let source = (7 - instruction.crfs() as u32) * CONDITION_FIELD_BITS;
                let shift = builder.iconst(Type::I32, source as u64);
                let shifted = builder.lshr(cr, shift);
                let mask = builder.iconst(Type::I32, CONDITION_FIELD_MASK as u64);
                let field = builder.band(shifted, mask);
                self.write_condition_field(builder, instruction.crfd(), field);

                return true;
            }
            opcode::MCRXR => {
                let xer = builder.get_state(self.registers.xer);
                let shift = builder.iconst(Type::I32, CONDITION_TOP_FIELD_SHIFT as u64);
                let field = builder.lshr(xer, shift);
                let mask = builder.iconst(Type::I32, (XER_CONDITION_FLAGS >> CONDITION_TOP_FIELD_SHIFT) as u64);
                let field = builder.band(field, mask);
                self.write_condition_field(builder, instruction.crfd(), field);

                let mask = builder.iconst(Type::I32, !XER_CONDITION_FLAGS as u64);
                let xer = builder.band(xer, mask);
                builder.set_state(self.registers.xer, xer);

                return true;
            }
            opcode::CRXOR
            | opcode::CROR
            | opcode::CRAND
            | opcode::CREQV
            | opcode::CRNOR
            | opcode::CRNAND
            | opcode::CRANDC
            | opcode::CRORC => {
                let cr = builder.get_state(self.registers.condition);
                let a = self.condition_bit(builder, instruction.crba(), true);
                let b = self.condition_bit(builder, instruction.crbb(), true);
                let one = builder.bconst(true);
                let b = if matches!(operation, opcode::CRANDC | opcode::CRORC) {
                    builder.bxor(b, one)
                } else {
                    b
                };
                let result = match operation {
                    opcode::CRAND | opcode::CRANDC | opcode::CRNAND => builder.band(a, b),
                    opcode::CROR | opcode::CRORC | opcode::CRNOR => builder.bor(a, b),
                    _ => builder.bxor(a, b),
                };
                let predicate = if matches!(operation, opcode::CREQV | opcode::CRNOR | opcode::CRNAND) {
                    builder.bxor(result, one)
                } else {
                    result
                };

                let shift = 31 - instruction.crbd();
                let flag = builder.iconst(Type::I32, (1u32 << shift) as u64);
                let positioned = builder.select(predicate, flag, zero);
                let result = builder.insert_bits(cr, positioned, 1u64 << shift);
                builder.set_state(self.registers.condition, result);

                return true;
            }
            _ => return false,
        };

        builder.set_state(general[destination as usize], result);

        if record {
            self.compare(builder, 0, result, zero, true);
        }

        true
    }
}
