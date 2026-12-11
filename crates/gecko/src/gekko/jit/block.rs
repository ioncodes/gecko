use crate::gekko::instruction::Instruction;

pub const MAX_BLOCK_INSTRS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TermKind {
    Branch,
    BranchCond,
    BranchToReg,
    SystemCall,
    Rfi,
    Mtmsr,
    Mtspr,
    LengthCap,
}

#[derive(Debug, Clone)]
pub struct BlockSpec {
    pub start_pc: u32,
    pub instrs: Vec<u32>,
    pub addresses: Vec<u32>,
    pub terminator: TermKind,
}

impl BlockSpec {
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.instrs.len()
    }

    #[inline(always)]
    pub fn pc_of(&self, i: usize) -> u32 {
        self.addresses[i]
    }

    pub fn pcs(&self) -> impl Iterator<Item = u32> + '_ {
        (0..self.instrs.len()).map(|index| self.pc_of(index))
    }

    pub fn cycles(&self) -> u64 {
        self.instrs
            .iter()
            .map(|&word| crate::gekko::cycles::cycles_for_op(Instruction(word).opcode()) as u64)
            .sum()
    }
}

#[inline]
fn mtspr_is_block_safe(spr: u16) -> bool {
    matches!(
        spr,
        1
        | 8
        | 9
        | 22
        | 26 | 27
        | 272..=275
        | 912..=919
        | 920
        | 1009
    )
}

#[inline]
pub fn classify_terminator(instr: Instruction) -> Option<TermKind> {
    match instr.primary_opcode() {
        16 => Some(TermKind::BranchCond),
        17 => Some(TermKind::SystemCall),
        18 => Some(TermKind::Branch),
        19 => match instr.xo10() {
            16 | 528 => Some(TermKind::BranchToReg),
            50 => Some(TermKind::Rfi),
            _ => None,
        },
        31 => match instr.xo10() {
            146 => Some(TermKind::Mtmsr),
            467 => {
                let spr_num = instr.spr_swapped() as u16;
                if mtspr_is_block_safe(spr_num) {
                    None
                } else {
                    Some(TermKind::Mtspr)
                }
            }
            _ => None,
        },
        _ => None,
    }
}
