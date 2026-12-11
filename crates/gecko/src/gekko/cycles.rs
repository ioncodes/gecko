use crate::gekko::instruction::opcode;

pub const DEFAULT_CYCLES: i64 = 1;

#[inline]
pub const fn cycles_for_op(op: usize) -> i64 {
    match op {
        opcode::MULLI => 3,
        opcode::MULLWX | opcode::MULHWX | opcode::MULHWUX => 5,
        opcode::DIVWX | opcode::DIVWUX => 40,
        opcode::FDIVSX => 17,
        opcode::FDIVX => 31,
        opcode::PS_DIV => 17,
        opcode::PS_RSQRTE => 2,
        opcode::LMW | opcode::STMW => 11,
        opcode::ICBI => 4,
        opcode::DCBF | opcode::DCBI | opcode::DCBST | opcode::DCBZ | opcode::DCBZ_L => 5,
        opcode::DCBT | opcode::DCBTST => 2,
        opcode::SYNC => 3,
        opcode::MTSPR => 2,
        opcode::MFSR | opcode::MFSRIN => 3,
        opcode::MTFSB0X | opcode::MTFSB1X | opcode::MTFSFIX | opcode::MTFSFX => 3,
        opcode::TW => 2,
        opcode::RFI | opcode::SC => 2,
        _ => DEFAULT_CYCLES,
    }
}
