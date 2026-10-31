use crate::hollywood::starlet::lle::modules::sdio::microcode::PLCP_SIZE;

const HEADER_SIZE: usize = 100;
const FRAME_ID_OFFSET: usize = 0x48;

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug, Default)]
pub(super) struct TransmitControl {
    #[bits(0)]
    pub byte_0: bool,
    #[bits(1)]
    pub byte_1: bool,
    #[bits(2)]
    pub byte_2: bool,
    #[bits(3)]
    pub byte_3: bool,
    #[bits(4)]
    pub ready: bool,
    #[bits(7)]
    pub start: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
pub(super) struct TransmitStatus {
    #[bits(0)]
    pub valid: bool,
    #[bits(1)]
    pub acknowledged: bool,
    #[bits(12..=15)]
    pub attempts: u8,
    #[bits(16..=31)]
    pub frame_id: u16,
}

#[derive(Default)]
pub(super) struct Transmit {
    pub(super) control: TransmitControl,
    data: Vec<u8>,
}

impl Transmit {
    pub(super) fn set_control(&mut self, control: TransmitControl) -> Option<(u16, Vec<u8>)> {
        self.control = control.with_start(false).with_ready(false);

        if control.start() {
            self.data.clear();
        }

        if !control.ready() {
            return None;
        }

        assert!(
            self.data.len() >= HEADER_SIZE + PLCP_SIZE,
            "short Wi-Fi transmit record: {} bytes",
            self.data.len()
        );

        let frame_id = u16::from_le_bytes([self.data[FRAME_ID_OFFSET], self.data[FRAME_ID_OFFSET + 1]]);
        let frame = self.data.split_off(HEADER_SIZE + PLCP_SIZE);
        self.data.clear();

        Some((frame_id, frame))
    }

    pub(super) fn write(&mut self, value: u32) {
        let enabled = [
            self.control.byte_0(),
            self.control.byte_1(),
            self.control.byte_2(),
            self.control.byte_3(),
        ];

        for (byte, enabled) in value.to_le_bytes().into_iter().zip(enabled) {
            if enabled {
                self.data.push(byte);
            }
        }
    }
}
