pub mod tokenizer;

#[allow(non_snake_case)]
mod generated {
    chipi_macros::isa!("../../submodules/chipi-spec/gc-wii/gekko.chipi");
    chipi_macros::isa!("../../submodules/chipi-spec/gc-wii/dsp.chipi");
    chipi_macros::isa!("../../submodules/chipi-spec/gc-wii/starlet_arm.chipi");
    chipi_macros::isa!("../../submodules/chipi-spec/gc-wii/starlet_thumb.chipi");
}

pub use generated::{ARM as starlet_arm, GcDsp as dsp, Gekko as gekko, Thumb as starlet_thumb};

pub fn decode_gekko(word: u32) -> Option<gekko::Instruction> {
    let instr = gekko::Instruction(word);
    (instr.opcode() != gekko::opcode::INVALID).then_some(instr)
}

pub fn decode_dsp(w0: u16, w1: u16) -> Option<(dsp::Instruction, u16)> {
    let (instr, len) = dsp::decode(((w0 as u32) << 16) | w1 as u32);
    (instr.opcode() != dsp::opcode::INVALID).then_some((instr, len as u16 / 2))
}
