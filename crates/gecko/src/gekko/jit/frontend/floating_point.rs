use jit_gir::{Condition, FloatCondition, FunctionBuilder, Opcode, Type, Value};

use crate::gekko::condition::field_mask;
use crate::gekko::floating_point::{
    ESTIMATE_INDEX_SHIFT, EXPONENT_MASK, EXPONENT_UNIT, EstimateEntry, FRACTION_MASK, QUIET_NAN_BIT,
    RECIPROCAL_ESTIMATES, RECIPROCAL_EXPONENT_BIAS, RECIPROCAL_MANTISSA_SHIFT, RECIPROCAL_MAXIMUM_EXPONENT,
    RECIPROCAL_MINIMUM_EXPONENT, RECIPROCAL_SEGMENT_SIZE, SIGN_MASK, SQUARE_ROOT_ESTIMATES, SQUARE_ROOT_EXPONENT_BIAS,
    SQUARE_ROOT_EXPONENT_CENTER, SQUARE_ROOT_MANTISSA_SHIFT, SQUARE_ROOT_SEGMENT_SIZE,
};
use crate::gekko::fpscr::Fpscr;
use crate::gekko::instruction::{Instruction, opcode};
use crate::gekko::interpreter::{FRC_KEEP_MASK, FRC_ROUND_BIT};
use crate::gekko::irq::IRQ_FP_UNAVAILABLE;
use crate::gekko::msr::Msr;
use crate::system::SystemId;

use super::{CONDITION_FIELD_BITS, CONDITION_FIELD_MASK, CONDITION_TOP_FIELD_SHIFT, GekkoFrontend};

const FLOAT_SIGN: u64 = 1 << 63;
const FPSCR_INVALID_CAUSES: u32 = Fpscr::zeroed()
    .with_vxsnan(true)
    .with_vxisi(true)
    .with_vxidi(true)
    .with_vxzdz(true)
    .with_vximz(true)
    .with_vxvc(true)
    .with_vxsoft(true)
    .with_vxsqrt(true)
    .with_vxcvi(true)
    .raw();
const FPSCR_EXCEPTION_CAUSES: u32 = FPSCR_INVALID_CAUSES
    | Fpscr::zeroed()
        .with_ox(true)
        .with_ux(true)
        .with_zx(true)
        .with_xx(true)
        .raw();
const FPSCR_SUMMARY: u32 = Fpscr::zeroed().with_fx(true).raw();
const FPSCR_ENABLED_EXCEPTION: u32 = Fpscr::zeroed().with_fex(true).raw();
const FPSCR_INVALID: u32 = Fpscr::zeroed().with_vx(true).raw();
const FPSCR_ENABLE_MASK: u32 = Fpscr::zeroed()
    .with_ve(true)
    .with_oe(true)
    .with_ue(true)
    .with_ze(true)
    .with_xe(true)
    .raw();
const FPSCR_EXCEPTION_ENABLE_SHIFT: u32 = 22;
const FPSCR_READ_PREFIX: u64 = 0xFFF8_0000_0000_0000;
const MSR_FLOAT_AVAILABLE: u32 = Msr::zeroed().with_fp(true).raw();

fn round_single(builder: &mut FunctionBuilder, value: Value) -> Value {
    let single = builder.float_unary(Opcode::Fconvert, Type::F32, value);
    builder.float_unary(Opcode::Fconvert, Type::F64, single)
}

fn negate(builder: &mut FunctionBuilder, value: Value, preserve_nan: bool) -> Value {
    let bits = builder.float_unary(Opcode::Bitcast, Type::I64, value);
    let sign = builder.iconst(Type::I64, FLOAT_SIGN);
    let flipped = builder.bxor(bits, sign);
    let negated = builder.float_unary(Opcode::Bitcast, Type::F64, flipped);

    if preserve_nan {
        let nan = builder.fcmp(FloatCondition::Unordered, value, value);
        builder.select(nan, value, negated)
    } else {
        negated
    }
}

impl<const SYSTEM: SystemId> GekkoFrontend<SYSTEM> {
    fn round_multiplier(&mut self, builder: &mut FunctionBuilder, value: Value) -> Value {
        let bits = builder.float_unary(Opcode::Bitcast, Type::I64, value);
        let mask = builder.iconst(Type::I64, FRC_KEEP_MASK);
        let kept = builder.band(bits, mask);
        let round = builder.iconst(Type::I64, FRC_ROUND_BIT);
        let round = builder.band(bits, round);
        let rounded = builder.iadd(kept, round);
        builder.float_unary(Opcode::Bitcast, Type::F64, rounded)
    }

    fn multiplier(
        &mut self,
        builder: &mut FunctionBuilder,
        operation: usize,
        c: [Value; 2],
        lane: usize,
        rounds: bool,
    ) -> Value {
        let multiplier_lane = match operation {
            opcode::PS_MULS0 | opcode::PS_MADDS0 => 0,
            opcode::PS_MULS1 | opcode::PS_MADDS1 => 1,
            _ => lane,
        };

        if rounds {
            self.round_multiplier(builder, c[multiplier_lane])
        } else {
            c[multiplier_lane]
        }
    }

    pub(super) fn guard_floating_point(&mut self, builder: &mut FunctionBuilder) {
        if self.floating_guard {
            return;
        }

        let msr = builder.get_state(self.registers.msr);
        let mask = builder.iconst(Type::I32, MSR_FLOAT_AVAILABLE as u64);
        let enabled = builder.band(msr, mask);
        let zero = builder.iconst(Type::I32, 0);
        let disabled = builder.icmp(Condition::Eq, enabled, zero);

        self.exception(builder, disabled, IRQ_FP_UNAVAILABLE);
        self.floating_guard = true;
    }

    fn update_fpscr_summary(&self, builder: &mut FunctionBuilder) {
        let fpscr = builder.get_state(self.registers.fpscr);
        let invalid = builder.test_bits(fpscr, FPSCR_INVALID_CAUSES as u64);
        let zero = builder.iconst(Type::I32, 0);
        let mask = builder.iconst(Type::I32, !FPSCR_INVALID as u64);
        let cleared = builder.band(fpscr, mask);
        let invalid_bit = builder.iconst(Type::I32, FPSCR_INVALID as u64);
        let invalid_bit = builder.select(invalid, invalid_bit, zero);
        let fpscr = builder.bor(cleared, invalid_bit);

        let shift = builder.iconst(Type::I32, FPSCR_EXCEPTION_ENABLE_SHIFT as u64);
        let exceptions = builder.lshr(fpscr, shift);
        let paired = builder.band(exceptions, fpscr);
        let enabled = builder.test_bits(paired, FPSCR_ENABLE_MASK as u64);
        let enabled_bit = builder.iconst(Type::I32, FPSCR_ENABLED_EXCEPTION as u64);
        let enabled_bit = builder.select(enabled, enabled_bit, zero);
        let mask = builder.iconst(Type::I32, !FPSCR_ENABLED_EXCEPTION as u64);
        let cleared = builder.band(fpscr, mask);
        let result = builder.bor(cleared, enabled_bit);
        builder.set_state(self.registers.fpscr, result);
    }

    fn compare_float(&self, builder: &mut FunctionBuilder, field: u8, a: Value, b: Value) {
        let lt = builder.fcmp(FloatCondition::Lt, a, b);
        let gt = builder.fcmp(FloatCondition::Gt, a, b);
        let eq = builder.fcmp(FloatCondition::Eq, a, b);
        let unordered = builder.fcmp(FloatCondition::Unordered, a, b);
        self.write_condition_predicates(builder, field, [lt, gt, eq, unordered]);
    }

    fn floating_status(&self, builder: &mut FunctionBuilder, instruction: Instruction, source: Value) -> bool {
        let operation = instruction.opcode();
        let current = builder.get_state(self.registers.fpscr);
        let next = match operation {
            opcode::MTFSB0X => {
                let bit = 1u32 << (31 - instruction.crbd());
                let mask = builder.iconst(Type::I32, !bit as u64);
                builder.band(current, mask)
            }
            opcode::MTFSB1X => {
                let bit = 1u32 << (31 - instruction.crbd());
                let mask = builder.iconst(Type::I32, bit as u64);
                let mut next = builder.bor(current, mask);

                if bit & FPSCR_EXCEPTION_CAUSES != 0 {
                    let previous = builder.band(current, mask);
                    let zero = builder.iconst(Type::I32, 0);
                    let newly_set = builder.icmp(Condition::Eq, previous, zero);
                    let summary = builder.iconst(Type::I32, FPSCR_SUMMARY as u64);
                    let summary = builder.select(newly_set, summary, zero);
                    next = builder.bor(next, summary);
                }

                next
            }
            opcode::MTFSFIX => {
                let shift = (7 - instruction.crfd() as u32) * CONDITION_FIELD_BITS;
                let mask = builder.iconst(Type::I32, !(CONDITION_FIELD_MASK << shift) as u64);
                let cleared = builder.band(current, mask);
                let field = builder.iconst(Type::I32, ((instruction.imm() as u32) << shift) as u64);
                builder.bor(cleared, field)
            }
            opcode::MTFSFX => {
                let mask = field_mask(instruction.fm());
                let source = builder.float_unary(Opcode::Bitcast, Type::I64, source);
                let source = builder.trunc(Type::I32, source);
                let keep = builder.iconst(Type::I32, !mask as u64);
                let current = builder.band(current, keep);
                let mask = builder.iconst(Type::I32, mask as u64);
                let source = builder.band(source, mask);
                builder.bor(current, source)
            }
            opcode::MCRFS => {
                let shift = (7 - instruction.crfs() as u32) * CONDITION_FIELD_BITS;
                let amount = builder.iconst(Type::I32, shift as u64);
                let field = builder.lshr(current, amount);
                let mask = builder.iconst(Type::I32, CONDITION_FIELD_MASK as u64);
                let field = builder.band(field, mask);
                self.write_condition_field(builder, instruction.crfd(), field);

                let clear = (CONDITION_FIELD_MASK << shift) & (FPSCR_SUMMARY | FPSCR_EXCEPTION_CAUSES);
                let mask = builder.iconst(Type::I32, !clear as u64);
                builder.band(current, mask)
            }
            _ => return false,
        };

        builder.set_state(self.registers.fpscr, next);
        self.update_fpscr_summary(builder);

        true
    }

    pub(super) fn floating_point(&mut self, builder: &mut FunctionBuilder, instruction: Instruction, pc: u32) -> bool {
        let operation = instruction.opcode();
        let paired = instruction.primary_opcode() == 4;

        if !(paired && operation != opcode::DCBZ_L || matches!(instruction.primary_opcode(), 59 | 63)) {
            return false;
        }

        self.guard_floating_point(builder);

        let registers = &self.registers.floating;
        let a: [Value; 2] = std::array::from_fn(|lane| builder.get_state(registers[instruction.ra() as usize][lane]));
        let b: [Value; 2] = std::array::from_fn(|lane| builder.get_state(registers[instruction.rb() as usize][lane]));
        let c: [Value; 2] = std::array::from_fn(|lane| builder.get_state(registers[instruction.fc() as usize][lane]));
        let destination = registers[instruction.rd() as usize];
        let single = instruction.primary_opcode() == 59 || operation == opcode::FRSPX;
        let comparison = matches!(
            operation,
            opcode::FCMPU | opcode::FCMPO | opcode::PS_CMPU0 | opcode::PS_CMPO0 | opcode::PS_CMPU1 | opcode::PS_CMPO1
        );

        if comparison {
            let lane = matches!(operation, opcode::PS_CMPU1 | opcode::PS_CMPO1) as usize;
            self.compare_float(builder, instruction.crfd(), a[lane], b[lane]);
        } else if !self.floating_status(builder, instruction, b[0]) {
            let lanes = if paired { 2 } else { 1 };
            let mut results = [None; 2];

            for lane in 0..lanes {
                let value = match operation {
                    opcode::FADDX | opcode::FADDSX | opcode::PS_ADD => {
                        builder.float_binary(Opcode::Fadd, a[lane], b[lane])
                    }
                    opcode::FSUBX | opcode::FSUBSX | opcode::PS_SUB => {
                        builder.float_binary(Opcode::Fsub, a[lane], b[lane])
                    }
                    opcode::FDIVX | opcode::FDIVSX | opcode::PS_DIV => {
                        builder.float_binary(Opcode::Fdiv, a[lane], b[lane])
                    }
                    opcode::FMULX | opcode::FMULSX | opcode::PS_MUL | opcode::PS_MULS0 | opcode::PS_MULS1 => {
                        let multiplier = self.multiplier(builder, operation, c, lane, paired || single);

                        if matches!(operation, opcode::PS_MULS0 | opcode::PS_MULS1) {
                            builder.float_binary(Opcode::Fmul, multiplier, a[lane])
                        } else {
                            builder.float_binary(Opcode::Fmul, a[lane], multiplier)
                        }
                    }
                    opcode::FMADDX
                    | opcode::FMADDSX
                    | opcode::FMSUBX
                    | opcode::FMSUBSX
                    | opcode::FNMADDX
                    | opcode::FNMADDSX
                    | opcode::FNMSUBX
                    | opcode::FNMSUBSX
                    | opcode::PS_MADD
                    | opcode::PS_MSUB
                    | opcode::PS_NMADD
                    | opcode::PS_NMSUB
                    | opcode::PS_MADDS0
                    | opcode::PS_MADDS1 => {
                        let multiplier = self.multiplier(builder, operation, c, lane, paired || single);
                        let subtract = matches!(
                            operation,
                            opcode::FMSUBX
                                | opcode::FMSUBSX
                                | opcode::FNMSUBX
                                | opcode::FNMSUBSX
                                | opcode::PS_MSUB
                                | opcode::PS_NMSUB
                        );
                        builder.multiply_add(
                            if subtract { Opcode::Fms } else { Opcode::Fma },
                            a[lane],
                            multiplier,
                            b[lane],
                        )
                    }
                    opcode::FSQRTX | opcode::FSQRTSX => builder.float_unary(Opcode::Fsqrt, Type::F64, b[lane]),
                    opcode::FRESX | opcode::PS_RES | opcode::FRSQRTEX | opcode::PS_RSQRTE => {
                        let bits = builder.float_unary(Opcode::Bitcast, Type::I64, b[lane]);
                        let result = if matches!(operation, opcode::FRESX | opcode::PS_RES) {
                            reciprocal_estimate(builder, bits)
                        } else {
                            reciprocal_square_root_estimate(builder, bits)
                        };
                        builder.float_unary(Opcode::Bitcast, Type::F64, result)
                    }
                    opcode::FSELX | opcode::PS_SEL => {
                        let zero = builder.iconst(Type::I64, 0);
                        let zero = builder.float_unary(Opcode::Bitcast, Type::F64, zero);
                        let nonnegative = builder.fcmp(FloatCondition::Ge, a[lane], zero);
                        builder.select(nonnegative, c[lane], b[lane])
                    }
                    opcode::FMRX | opcode::PS_MR | opcode::FRSPX => b[lane],
                    opcode::FNEGX | opcode::PS_NEG => negate(builder, b[lane], false),
                    opcode::FABSX | opcode::FNABSX | opcode::PS_ABS | opcode::PS_NABS => {
                        let bits = builder.float_unary(Opcode::Bitcast, Type::I64, b[lane]);
                        let bits = if matches!(operation, opcode::FNABSX | opcode::PS_NABS) {
                            let sign = builder.iconst(Type::I64, FLOAT_SIGN);
                            builder.bor(bits, sign)
                        } else {
                            let magnitude = builder.iconst(Type::I64, !FLOAT_SIGN);
                            builder.band(bits, magnitude)
                        };
                        builder.float_unary(Opcode::Bitcast, Type::F64, bits)
                    }
                    opcode::PS_SUM0 | opcode::PS_SUM1 => {
                        let sum_lane = (operation == opcode::PS_SUM1) as usize;

                        if lane == sum_lane {
                            builder.float_binary(Opcode::Fadd, a[0], b[1])
                        } else {
                            c[lane]
                        }
                    }
                    opcode::PS_MERGE00 | opcode::PS_MERGE01 | opcode::PS_MERGE10 | opcode::PS_MERGE11 => {
                        let (a_lane, b_lane) = match operation {
                            opcode::PS_MERGE00 => (0, 0),
                            opcode::PS_MERGE01 => (0, 1),
                            opcode::PS_MERGE10 => (1, 0),
                            _ => (1, 1),
                        };

                        if lane == 0 { a[a_lane] } else { b[b_lane] }
                    }
                    opcode::FCTIWX | opcode::FCTIWZX => {
                        let integer = builder.float_unary(Opcode::FtoSintSat, Type::I32, b[lane]);
                        let bits = builder.zext(Type::I64, integer);
                        builder.float_unary(Opcode::Bitcast, Type::F64, bits)
                    }
                    opcode::MFFSX => {
                        let fpscr = builder.get_state(self.registers.fpscr);
                        let fpscr = builder.zext(Type::I64, fpscr);
                        let prefix = builder.iconst(Type::I64, FPSCR_READ_PREFIX);
                        let bits = builder.bor(fpscr, prefix);
                        builder.float_unary(Opcode::Bitcast, Type::F64, bits)
                    }
                    _ => unimplemented!(
                        "PowerPC jitastic floating point instruction {:#010X} at {pc:#010X}",
                        instruction.0
                    ),
                };
                let round_pair = matches!(
                    operation,
                    opcode::PS_ADD
                        | opcode::PS_RSQRTE
                        | opcode::PS_SUB
                        | opcode::PS_MUL
                        | opcode::PS_DIV
                        | opcode::PS_MADD
                        | opcode::PS_MSUB
                        | opcode::PS_NMADD
                        | opcode::PS_NMSUB
                        | opcode::PS_MULS0
                        | opcode::PS_MULS1
                        | opcode::PS_MADDS0
                        | opcode::PS_MADDS1
                ) || (operation == opcode::PS_SUM0 && lane == 0)
                    || (operation == opcode::PS_SUM1 && lane == 1);
                let rounded = if (single && operation != opcode::FRESX) || round_pair {
                    round_single(builder, value)
                } else {
                    value
                };
                let negative = matches!(
                    operation,
                    opcode::FNMADDX
                        | opcode::FNMADDSX
                        | opcode::FNMSUBX
                        | opcode::FNMSUBSX
                        | opcode::PS_NMADD
                        | opcode::PS_NMSUB
                );
                let result = if negative {
                    negate(builder, rounded, true)
                } else {
                    rounded
                };

                results[lane] = Some(result);
            }

            if single {
                results[1] = results[0];
            }

            for (slot, result) in destination.into_iter().zip(results) {
                if let Some(value) = result {
                    builder.set_state(slot, value);
                }
            }
        }

        if instruction.rc() {
            let fpscr = builder.get_state(self.registers.fpscr);
            let shift = builder.iconst(Type::I32, CONDITION_TOP_FIELD_SHIFT as u64);
            let field = builder.lshr(fpscr, shift);

            self.write_condition_field(builder, 1, field);
        }

        true
    }
}

fn estimate_entry(
    builder: &mut FunctionBuilder,
    table: &'static [EstimateEntry; 32],
    index: Value,
    segment_size: usize,
) -> (Value, Value, Value) {
    let segment_shift = builder.iconst(Type::I64, segment_size.trailing_zeros() as u64);
    let segment = builder.lshr(index, segment_shift);
    let entry_shift = builder.iconst(Type::I64, size_of::<EstimateEntry>().trailing_zeros() as u64);
    let offset = builder.shl(segment, entry_shift);
    let table = builder.iconst(Type::I64, table.as_ptr() as u64);
    let entry = builder.iadd(table, offset);
    let base = builder.load_host(Type::I64, 8, entry);
    let decrement_offset = builder.iconst(Type::I64, std::mem::offset_of!(EstimateEntry, decrement) as u64);
    let decrement = builder.iadd(entry, decrement_offset);
    let decrement = builder.load_host(Type::I64, 8, decrement);

    let position_mask = builder.iconst(Type::I64, segment_size as u64 - 1);
    let position = builder.band(index, position_mask);
    (base, decrement, position)
}

fn reciprocal_estimate(builder: &mut FunctionBuilder, bits: Value) -> Value {
    let sign_mask = builder.iconst(Type::I64, SIGN_MASK);
    let sign = builder.band(bits, sign_mask);
    let exponent_mask = builder.iconst(Type::I64, EXPONENT_MASK);
    let exponent = builder.band(bits, exponent_mask);
    let fraction_mask = builder.iconst(Type::I64, FRACTION_MASK);
    let fraction = builder.band(bits, fraction_mask);

    let index_shift = builder.iconst(Type::I64, ESTIMATE_INDEX_SHIFT as u64);
    let index = builder.lshr(fraction, index_shift);
    let (base, decrement, position) = estimate_entry(builder, &RECIPROCAL_ESTIMATES, index, RECIPROCAL_SEGMENT_SIZE);
    let step = builder.imul(decrement, position);
    let one = builder.iconst(Type::I64, 1);
    let step = builder.iadd(step, one);
    let step = builder.lshr(step, one);
    let estimate = builder.isub(base, step);
    let mantissa_shift = builder.iconst(Type::I64, RECIPROCAL_MANTISSA_SHIFT as u64);
    let mantissa = builder.shl(estimate, mantissa_shift);
    let bias = builder.iconst(Type::I64, RECIPROCAL_EXPONENT_BIAS * EXPONENT_UNIT as u64);
    let result_exponent = builder.isub(bias, exponent);
    let result = builder.bor(sign, result_exponent);
    let result = builder.bor(result, mantissa);

    let maximum = builder.iconst(Type::I64, RECIPROCAL_MAXIMUM_EXPONENT * EXPONENT_UNIT as u64);
    let underflows = builder.icmp(Condition::Uge, exponent, maximum);
    let result = builder.select(underflows, sign, result);

    let minimum = builder.iconst(Type::I64, RECIPROCAL_MINIMUM_EXPONENT * EXPONENT_UNIT as u64);
    let overflows = builder.icmp(Condition::Ult, exponent, minimum);
    let largest = builder.iconst(Type::I64, (f32::MAX as f64).to_bits());
    let largest = builder.bor(largest, sign);
    let result = builder.select(overflows, largest, result);

    let zero = builder.iconst(Type::I64, 0);
    let fraction_zero = builder.icmp(Condition::Eq, fraction, zero);
    let quiet_bit = builder.iconst(Type::I64, QUIET_NAN_BIT);
    let quiet = builder.bor(bits, quiet_bit);
    let infinite_or_nan = builder.select(fraction_zero, sign, quiet);
    let special = builder.icmp(Condition::Eq, exponent, exponent_mask);
    let result = builder.select(special, infinite_or_nan, result);

    let exponent_zero = builder.icmp(Condition::Eq, exponent, zero);
    let input_zero = builder.band(exponent_zero, fraction_zero);
    let infinity = builder.bor(sign, exponent_mask);
    builder.select(input_zero, infinity, result)
}

fn reciprocal_square_root_estimate(builder: &mut FunctionBuilder, bits: Value) -> Value {
    let sign_mask = builder.iconst(Type::I64, SIGN_MASK);
    let sign = builder.band(bits, sign_mask);
    let exponent_mask = builder.iconst(Type::I64, EXPONENT_MASK);
    let exponent = builder.band(bits, exponent_mask);
    let fraction_mask = builder.iconst(Type::I64, FRACTION_MASK);
    let fraction = builder.band(bits, fraction_mask);
    let zero = builder.iconst(Type::I64, 0);
    let one = builder.iconst(Type::I64, 1);
    let exponent_zero = builder.icmp(Condition::Eq, exponent, zero);
    let fraction_zero = builder.icmp(Condition::Eq, fraction, zero);

    let leading = builder.clz(fraction);
    let implicit_bit_zeros = builder.iconst(Type::I64, EXPONENT_UNIT.leading_zeros() as u64);
    let shift = builder.isub(leading, implicit_bit_zeros);
    let normalized_fraction = builder.shl(fraction, shift);
    let normalized_fraction = builder.band(normalized_fraction, fraction_mask);
    let exponent_shift = builder.iconst(Type::I64, EXPONENT_UNIT.trailing_zeros() as u64);
    let normalized_exponent = builder.isub(one, shift);
    let normalized_exponent = builder.shl(normalized_exponent, exponent_shift);
    let normal_fraction = builder.select(exponent_zero, normalized_fraction, fraction);
    let normal_exponent = builder.select(exponent_zero, normalized_exponent, exponent);

    let unit = builder.iconst(Type::I64, EXPONENT_UNIT as u64);
    let parity = builder.band(normal_exponent, unit);
    let center = builder.iconst(Type::I64, (SQUARE_ROOT_EXPONENT_CENTER * EXPONENT_UNIT) as u64);
    let distance = builder.isub(normal_exponent, center);
    let distance = builder.ashr(distance, one);
    let bias = builder.iconst(Type::I64, (SQUARE_ROOT_EXPONENT_BIAS * EXPONENT_UNIT) as u64);
    let result_exponent = builder.isub(bias, distance);
    let result_exponent = builder.band(result_exponent, exponent_mask);

    let index = builder.bor(parity, normal_fraction);
    let index_shift = builder.iconst(Type::I64, ESTIMATE_INDEX_SHIFT as u64);
    let index = builder.lshr(index, index_shift);
    let (base, decrement, position) = estimate_entry(builder, &SQUARE_ROOT_ESTIMATES, index, SQUARE_ROOT_SEGMENT_SIZE);
    let step = builder.imul(decrement, position);
    let estimate = builder.iadd(base, step);
    let mantissa_shift = builder.iconst(Type::I64, SQUARE_ROOT_MANTISSA_SHIFT as u64);
    let mantissa = builder.shl(estimate, mantissa_shift);
    let result = builder.bor(result_exponent, mantissa);

    let nan = builder.iconst(Type::I64, EXPONENT_MASK | QUIET_NAN_BIT);
    let negative = builder.icmp(Condition::Ne, sign, zero);
    let result = builder.select(negative, nan, result);

    let quiet_bit = builder.iconst(Type::I64, QUIET_NAN_BIT);
    let quiet = builder.bor(bits, quiet_bit);
    let infinity_result = builder.select(negative, nan, zero);
    let infinite_or_nan = builder.select(fraction_zero, infinity_result, quiet);
    let special = builder.icmp(Condition::Eq, exponent, exponent_mask);
    let result = builder.select(special, infinite_or_nan, result);

    let input_zero = builder.band(exponent_zero, fraction_zero);
    let infinity = builder.bor(sign, exponent_mask);
    builder.select(input_zero, infinity, result)
}
