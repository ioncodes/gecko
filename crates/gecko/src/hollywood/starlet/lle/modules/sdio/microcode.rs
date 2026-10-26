use super::Sdio;
use crate::hollywood::starlet::arm::Cpu;

const MICROCODE_WORD: u32 = 0x13ED_4D1C;
const MICROCODE_INSTRUCTION: u32 = 0xE596_17A4;

impl Sdio {
    pub(crate) fn dispatch(&mut self, cpu: &mut Cpu) {
        if let Some((MICROCODE_WORD, instruction)) = cpu.pipeline.pending()[0] {
            assert_eq!(instruction, MICROCODE_INSTRUCTION);
            cpu.registers[4] = cpu.registers[5] - 1;
        }
    }
}
