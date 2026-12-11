use jit_gir::{Condition, FunctionBuilder, Type, Value};

use super::StarletFrontend;
use crate::hollywood::starlet::arm::Psr;
use crate::hollywood::starlet::arm::shift::Shift;

const AMOUNT_MASK: u32 = 0xFF;
const LAST_BIT: u32 = u32::BITS - 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ShiftKind {
    Lsl,
    Lsr,
    Asr,
    Ror,
}

impl ShiftKind {
    pub(super) fn decode(kind: u8) -> Self {
        match kind {
            0 => Self::Lsl,
            1 => Self::Lsr,
            2 => Self::Asr,
            3 => Self::Ror,
            _ => unreachable!("shift kinds are two bits"),
        }
    }
}

impl StarletFrontend {
    pub(super) fn shift_immediate(
        &self,
        builder: &mut FunctionBuilder,
        value: Value,
        shift: Shift,
    ) -> (Value, Option<Value>) {
        let (result, carry_bit) = match shift {
            Shift::Lsl(0) => return (value, None),
            Shift::Lsl(amount @ 1..=LAST_BIT) => {
                let amount_value = builder.iconst(Type::I32, amount.into());
                (builder.shl(value, amount_value), u32::BITS - amount)
            }
            Shift::Lsr(u32::BITS) => (builder.iconst(Type::I32, 0), LAST_BIT),
            Shift::Lsr(amount @ 1..=LAST_BIT) => {
                let amount_value = builder.iconst(Type::I32, amount.into());
                (builder.lshr(value, amount_value), amount - 1)
            }
            Shift::Asr(amount @ 1..=u32::BITS) => {
                let amount_value = builder.iconst(Type::I32, amount.min(LAST_BIT).into());
                (builder.ashr(value, amount_value), amount - 1)
            }
            Shift::Ror(amount @ 1..=LAST_BIT) => {
                let amount_value = builder.iconst(Type::I32, amount.into());
                (builder.rotr(value, amount_value), amount - 1)
            }
            Shift::Rrx => {
                let cpsr = builder.get_state(self.cpsr);
                let mask = builder.iconst(Type::I32, Psr::CARRY_MASK.into());
                let distance = builder.iconst(Type::I32, (Psr::NEGATIVE_SHIFT - Psr::CARRY_SHIFT).into());
                let one = builder.iconst(Type::I32, 1);
                let carry = builder.band(cpsr, mask);
                let carry = builder.shl(carry, distance);
                let shifted = builder.lshr(value, one);
                (builder.bor(carry, shifted), 0)
            }
            _ => unreachable!("immediate shift amount out of range"),
        };

        (result, Some(builder.test_bits(value, 1 << carry_bit)))
    }

    pub(super) fn shift_register(
        &self,
        builder: &mut FunctionBuilder,
        value: Value,
        amount: Value,
        kind: ShiftKind,
    ) -> (Value, Value) {
        let zero = builder.iconst(Type::I32, 0);
        let one = builder.iconst(Type::I32, 1);
        let width = builder.iconst(Type::I32, u32::BITS.into());
        let last = builder.iconst(Type::I32, LAST_BIT.into());
        let mask = builder.iconst(Type::I32, AMOUNT_MASK.into());
        let amount = builder.band(amount, mask);
        let unshifted = builder.icmp(Condition::Eq, amount, zero);
        let saturated = builder.icmp(Condition::Uge, amount, width);
        let beyond = builder.icmp(Condition::Ugt, amount, width);
        let cleared = builder.bconst(false);

        let (result, carry) = match kind {
            ShiftKind::Lsl => {
                let shifted = builder.shl(value, amount);
                let result = builder.select(saturated, zero, shifted);
                let index = builder.isub(width, amount);
                let carry = builder.lshr(value, index);
                let carry = builder.test_bits(carry, 1);

                (result, builder.select(beyond, cleared, carry))
            }
            ShiftKind::Lsr => {
                let shifted = builder.lshr(value, amount);
                let result = builder.select(saturated, zero, shifted);
                let index = builder.isub(amount, one);
                let carry = builder.lshr(value, index);
                let carry = builder.test_bits(carry, 1);

                (result, builder.select(beyond, cleared, carry))
            }
            ShiftKind::Asr => {
                let count = builder.select(saturated, last, amount);
                let result = builder.ashr(value, count);
                let index = builder.isub(amount, one);
                let index = builder.select(saturated, last, index);
                let carry = builder.lshr(value, index);

                (result, builder.test_bits(carry, 1))
            }
            ShiftKind::Ror => {
                let result = builder.rotr(value, amount);

                (result, builder.test_bits(result, 1 << LAST_BIT))
            }
        };

        let cpsr = builder.get_state(self.cpsr);
        let carry_in = builder.test_bits(cpsr, Psr::CARRY_MASK.into());
        let result = builder.select(unshifted, value, result);
        let carry = builder.select(unshifted, carry_in, carry);

        (result, carry)
    }
}
