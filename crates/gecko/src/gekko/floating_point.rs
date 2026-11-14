// Copyright 2018 Dolphin Emulator Project
// SPDX-License-Identifier: GPL-2.0-or-later
// Ported from Source/Core/Common/FloatUtils.cpp.

pub(crate) const SIGN_MASK: u64 = 0x8000_0000_0000_0000;
pub(crate) const EXPONENT_MASK: u64 = 0x7FF0_0000_0000_0000;
pub(crate) const FRACTION_MASK: u64 = 0x000F_FFFF_FFFF_FFFF;
pub(crate) const QUIET_NAN_BIT: u64 = 0x0008_0000_0000_0000;
pub(crate) const EXPONENT_UNIT: i64 = 1 << 52;
pub(crate) const ESTIMATE_INDEX_SHIFT: u32 = 37;
pub(crate) const RECIPROCAL_SEGMENT_SIZE: usize = 1024;
pub(crate) const RECIPROCAL_MANTISSA_SHIFT: u32 = 29;
pub(crate) const RECIPROCAL_EXPONENT_BIAS: u64 = 0x7FD;
pub(crate) const RECIPROCAL_MINIMUM_EXPONENT: u64 = 895;
pub(crate) const RECIPROCAL_MAXIMUM_EXPONENT: u64 = 1149;
pub(crate) const SQUARE_ROOT_SEGMENT_SIZE: usize = 2048;
pub(crate) const SQUARE_ROOT_MANTISSA_SHIFT: u32 = 26;
pub(crate) const SQUARE_ROOT_EXPONENT_BIAS: i64 = 0x3FF;
pub(crate) const SQUARE_ROOT_EXPONENT_CENTER: i64 = 0x3FE;

#[repr(C)]
pub(crate) struct EstimateEntry {
    pub(crate) base: i64,
    pub(crate) decrement: i64,
}

pub(crate) static SQUARE_ROOT_ESTIMATES: [EstimateEntry; 32] = [
    EstimateEntry {
        base: 0x1A7E800,
        decrement: -0x568,
    },
    EstimateEntry {
        base: 0x17CB800,
        decrement: -0x4F3,
    },
    EstimateEntry {
        base: 0x1552800,
        decrement: -0x48D,
    },
    EstimateEntry {
        base: 0x130C000,
        decrement: -0x435,
    },
    EstimateEntry {
        base: 0x10F2000,
        decrement: -0x3E7,
    },
    EstimateEntry {
        base: 0x0EFF000,
        decrement: -0x3A2,
    },
    EstimateEntry {
        base: 0x0D2E000,
        decrement: -0x365,
    },
    EstimateEntry {
        base: 0x0B7C000,
        decrement: -0x32E,
    },
    EstimateEntry {
        base: 0x09E5000,
        decrement: -0x2FC,
    },
    EstimateEntry {
        base: 0x0867000,
        decrement: -0x2D0,
    },
    EstimateEntry {
        base: 0x06FF000,
        decrement: -0x2A8,
    },
    EstimateEntry {
        base: 0x05AB800,
        decrement: -0x283,
    },
    EstimateEntry {
        base: 0x046A000,
        decrement: -0x261,
    },
    EstimateEntry {
        base: 0x0339800,
        decrement: -0x243,
    },
    EstimateEntry {
        base: 0x0218800,
        decrement: -0x226,
    },
    EstimateEntry {
        base: 0x0105800,
        decrement: -0x20B,
    },
    EstimateEntry {
        base: 0x3FFA000,
        decrement: -0x7A4,
    },
    EstimateEntry {
        base: 0x3C29000,
        decrement: -0x700,
    },
    EstimateEntry {
        base: 0x38AA000,
        decrement: -0x670,
    },
    EstimateEntry {
        base: 0x3572000,
        decrement: -0x5F2,
    },
    EstimateEntry {
        base: 0x3279000,
        decrement: -0x584,
    },
    EstimateEntry {
        base: 0x2FB7000,
        decrement: -0x524,
    },
    EstimateEntry {
        base: 0x2D26000,
        decrement: -0x4CC,
    },
    EstimateEntry {
        base: 0x2AC0000,
        decrement: -0x47E,
    },
    EstimateEntry {
        base: 0x2881000,
        decrement: -0x43A,
    },
    EstimateEntry {
        base: 0x2665000,
        decrement: -0x3FA,
    },
    EstimateEntry {
        base: 0x2468000,
        decrement: -0x3C2,
    },
    EstimateEntry {
        base: 0x2287000,
        decrement: -0x38E,
    },
    EstimateEntry {
        base: 0x20C1000,
        decrement: -0x35E,
    },
    EstimateEntry {
        base: 0x1F12000,
        decrement: -0x332,
    },
    EstimateEntry {
        base: 0x1D79000,
        decrement: -0x30A,
    },
    EstimateEntry {
        base: 0x1BF4000,
        decrement: -0x2E6,
    },
];

pub(crate) static RECIPROCAL_ESTIMATES: [EstimateEntry; 32] = [
    EstimateEntry {
        base: 0x7FF800,
        decrement: 0x3E1,
    },
    EstimateEntry {
        base: 0x783800,
        decrement: 0x3A7,
    },
    EstimateEntry {
        base: 0x70EA00,
        decrement: 0x371,
    },
    EstimateEntry {
        base: 0x6A0800,
        decrement: 0x340,
    },
    EstimateEntry {
        base: 0x638800,
        decrement: 0x313,
    },
    EstimateEntry {
        base: 0x5D6200,
        decrement: 0x2EA,
    },
    EstimateEntry {
        base: 0x579000,
        decrement: 0x2C4,
    },
    EstimateEntry {
        base: 0x520800,
        decrement: 0x2A0,
    },
    EstimateEntry {
        base: 0x4CC800,
        decrement: 0x27F,
    },
    EstimateEntry {
        base: 0x47CA00,
        decrement: 0x261,
    },
    EstimateEntry {
        base: 0x430800,
        decrement: 0x245,
    },
    EstimateEntry {
        base: 0x3E8000,
        decrement: 0x22A,
    },
    EstimateEntry {
        base: 0x3A2C00,
        decrement: 0x212,
    },
    EstimateEntry {
        base: 0x360800,
        decrement: 0x1FB,
    },
    EstimateEntry {
        base: 0x321400,
        decrement: 0x1E5,
    },
    EstimateEntry {
        base: 0x2E4A00,
        decrement: 0x1D1,
    },
    EstimateEntry {
        base: 0x2AA800,
        decrement: 0x1BE,
    },
    EstimateEntry {
        base: 0x272C00,
        decrement: 0x1AC,
    },
    EstimateEntry {
        base: 0x23D600,
        decrement: 0x19B,
    },
    EstimateEntry {
        base: 0x209E00,
        decrement: 0x18B,
    },
    EstimateEntry {
        base: 0x1D8800,
        decrement: 0x17C,
    },
    EstimateEntry {
        base: 0x1A9000,
        decrement: 0x16E,
    },
    EstimateEntry {
        base: 0x17AE00,
        decrement: 0x15B,
    },
    EstimateEntry {
        base: 0x14F800,
        decrement: 0x15B,
    },
    EstimateEntry {
        base: 0x124400,
        decrement: 0x143,
    },
    EstimateEntry {
        base: 0x0FBE00,
        decrement: 0x143,
    },
    EstimateEntry {
        base: 0x0D3800,
        decrement: 0x12D,
    },
    EstimateEntry {
        base: 0x0ADE00,
        decrement: 0x12D,
    },
    EstimateEntry {
        base: 0x088400,
        decrement: 0x11A,
    },
    EstimateEntry {
        base: 0x065000,
        decrement: 0x11A,
    },
    EstimateEntry {
        base: 0x041C00,
        decrement: 0x108,
    },
    EstimateEntry {
        base: 0x020C00,
        decrement: 0x106,
    },
];

pub(crate) fn reciprocal_estimate(bits: u64) -> u64 {
    let fraction = bits & FRACTION_MASK;
    let sign = bits & SIGN_MASK;
    let exponent = bits & EXPONENT_MASK;

    if fraction == 0 && exponent == 0 {
        return sign | EXPONENT_MASK;
    }
    if exponent == EXPONENT_MASK {
        return if fraction == 0 { sign } else { bits | QUIET_NAN_BIT };
    }
    if exponent < RECIPROCAL_MINIMUM_EXPONENT * EXPONENT_UNIT as u64 {
        return (f32::MAX as f64).to_bits() | sign;
    }
    if exponent >= RECIPROCAL_MAXIMUM_EXPONENT * EXPONENT_UNIT as u64 {
        return sign;
    }

    let exponent = RECIPROCAL_EXPONENT_BIAS * EXPONENT_UNIT as u64 - exponent;
    let index = (fraction >> ESTIMATE_INDEX_SHIFT) as usize;
    let entry = &RECIPROCAL_ESTIMATES[index / RECIPROCAL_SEGMENT_SIZE];
    let estimate = entry.base - (entry.decrement * (index % RECIPROCAL_SEGMENT_SIZE) as i64 + 1) / 2;
    sign | exponent | ((estimate as u64) << RECIPROCAL_MANTISSA_SHIFT)
}

pub(crate) fn reciprocal_square_root_estimate(bits: u64) -> u64 {
    let mut fraction = bits & FRACTION_MASK;
    let sign = bits & SIGN_MASK;
    let mut exponent = (bits & EXPONENT_MASK) as i64;

    if fraction == 0 && exponent == 0 {
        return sign | EXPONENT_MASK;
    }
    if exponent == EXPONENT_MASK as i64 {
        if fraction != 0 {
            return bits | QUIET_NAN_BIT;
        }
        return if sign == 0 { 0 } else { EXPONENT_MASK | QUIET_NAN_BIT };
    }
    if sign != 0 {
        return EXPONENT_MASK | QUIET_NAN_BIT;
    }
    if exponent == 0 {
        loop {
            exponent -= EXPONENT_UNIT;
            fraction <<= 1;
            if fraction & EXPONENT_UNIT as u64 != 0 {
                break;
            }
        }
        fraction &= FRACTION_MASK;
        exponent += EXPONENT_UNIT;
    }

    let exponent_parity = exponent & EXPONENT_UNIT;
    let exponent = (SQUARE_ROOT_EXPONENT_BIAS * EXPONENT_UNIT
        - (exponent - SQUARE_ROOT_EXPONENT_CENTER * EXPONENT_UNIT) / 2)
        & EXPONENT_MASK as i64;
    let index = ((exponent_parity as u64 | fraction) >> ESTIMATE_INDEX_SHIFT) as usize;
    let entry = &SQUARE_ROOT_ESTIMATES[index / SQUARE_ROOT_SEGMENT_SIZE];
    let estimate = entry.base + entry.decrement * (index % SQUARE_ROOT_SEGMENT_SIZE) as i64;
    exponent as u64 | ((estimate as u64) << SQUARE_ROOT_MANTISSA_SHIFT)
}
