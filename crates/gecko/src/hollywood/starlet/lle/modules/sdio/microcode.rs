use super::Sdio;
use crate::hollywood::starlet::arm::Cpu;

const MICROCODE_WORD: u32 = 0x13ED_4D1C;
const MICROCODE_INSTRUCTION: u32 = 0xE596_17A4;

pub(super) const PLCP_SIZE: usize = 6;
const FCS_SIZE: usize = 4;
const OFDM_FRAME: u8 = 1;
const RSSI_BIAS: i8 = 4;

#[chapa::bitfield(u16, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct PhyStatus0 {
    #[bits(0..=1)]
    pub frame_type: u8,
}

#[chapa::bitfield(u16, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct PhyStatus1 {
    #[bits(0..=7)]
    pub signal: u8,
}

impl Sdio {
    #[cfg(feature = "jit")]
    pub(crate) fn dispatch_address(address: u32) -> bool {
        address == MICROCODE_WORD
    }

    pub(crate) fn dispatch(&mut self, cpu: &mut Cpu) {
        if let Some((MICROCODE_WORD, instruction)) = cpu.pipeline.pending()[0] {
            assert_eq!(instruction, MICROCODE_INSTRUCTION);
            cpu.registers[4] = cpu.registers[5] - 1;
        }
    }
}

pub(super) fn prepend_receive_header(frame: &[u8], rssi: i8) -> Vec<u8> {
    let length = (PLCP_SIZE + frame.len() + FCS_SIZE) as u16;
    let phy_status_0 = PhyStatus0::zeroed().with_frame_type(OFDM_FRAME);
    let phy_status_1 = PhyStatus1::zeroed().with_signal((rssi + RSSI_BIAS).cast_unsigned());

    let header = [length, 0, phy_status_0.raw(), phy_status_1.raw(), 0, 0, 0, 0, 0, 0];

    header
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .chain([0; PLCP_SIZE])
        .chain(frame.iter().copied())
        .chain([0; FCS_SIZE])
        .collect()
}
