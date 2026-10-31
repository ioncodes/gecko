use super::mac::{self, Mac};
use crate::mmio::traits::{read_be_subword, write_be_subword};

const CORE_SIZE: u32 = 0x1000;
const CHIP_NUMBER: u16 = 0x4318;
const BROADCOM_VENDOR: u16 = 0x4243;

const CHIPCOMMON_CODE: u8 = 0x00;
const WIRELESS_CODE: u8 = 0x12;
const SDIO_CODE: u8 = 0x0D;

const CHIPCOMMON: u32 = 0;
const WIRELESS: u32 = 1;

const CHIP_ID: u32 = 0x000;
const TARGET_STATE_LOW: u32 = 0xF98;
const CORE_ID_LOW: u32 = 0xFF8;
const CORE_ID_HIGH: u32 = 0xFFC;

#[derive(Copy, Clone)]
struct Core {
    code: u8,
    revision: u8,
}

const CORES: [Core; 3] = [
    Core {
        code: CHIPCOMMON_CODE,
        revision: 13,
    },
    Core {
        code: WIRELESS_CODE,
        revision: 9,
    },
    Core {
        code: SDIO_CODE,
        revision: 4,
    },
];

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct ChipId {
    #[bits(0..=15)]
    pub number: u16,
    #[bits(24..=27)]
    pub cores: u8,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct CoreId {
    #[bits(0..=3)]
    pub revision: u8,
    #[bits(4..=11)]
    pub code: u8,
    #[bits(15)]
    pub broadcom_core: bool,
    #[bits(16..=31)]
    pub vendor: u16,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
struct TargetState {
    #[bits(0)]
    pub reset: bool,
}

#[derive(Default)]
pub(super) struct Backplane {
    target_state: [u32; CORES.len()],
    pub(super) mac: Mac,
}

impl Backplane {
    pub(super) fn read(&mut self, address: u32, size: u16) -> u32 {
        let (core, offset) = split(address);
        if core == WIRELESS
            && let Some(value) = self.mac.read_fifo(offset, size)
        {
            return value;
        }

        read_be_subword(self.read_word(core, offset & !3), lane(offset, size), size as u32)
    }

    pub(super) fn write(&mut self, address: u32, size: u16, value: u32) {
        let (core, offset) = split(address);
        if core == WIRELESS && size == 2 && self.mac.write_halfword(offset, value as u16) {
            return;
        }

        let word = offset & !3;
        let current = if size == 4 { 0 } else { self.read_word(core, word) };

        self.write_word(
            core,
            word,
            write_be_subword(current, lane(offset, size), size as u32, value),
        );
    }

    fn read_word(&self, core: u32, offset: u32) -> u32 {
        match (core, offset) {
            (CHIPCOMMON, CHIP_ID) => ChipId::zeroed()
                .with_number(CHIP_NUMBER)
                .with_cores(CORES.len() as u8)
                .raw(),
            (_, TARGET_STATE_LOW) if (core as usize) < CORES.len() => self.target_state[core as usize],
            (_, CORE_ID_LOW) if (core as usize) < CORES.len() => 0,
            (_, CORE_ID_HIGH) if (core as usize) < CORES.len() => {
                let Core { code, revision } = CORES[core as usize];

                CoreId::zeroed()
                    .with_code(code)
                    .with_revision(revision)
                    .with_broadcom_core(true)
                    .with_vendor(BROADCOM_VENDOR)
                    .raw()
            }
            (WIRELESS, _) => self.mac.read(offset),
            _ => {
                tracing::error!(core, offset = format!("{offset:03X}"), "unhandled Wi-Fi backplane read");
                0
            }
        }
    }

    fn write_word(&mut self, core: u32, offset: u32, value: u32) {
        match (core, offset) {
            (_, TARGET_STATE_LOW) if (core as usize) < CORES.len() => {
                self.target_state[core as usize] = value;

                if core == WIRELESS && TargetState::from_raw(value).reset() {
                    self.mac.reset();
                }
            }
            (WIRELESS, _) => self.mac.write(offset, value),
            _ => tracing::error!(
                core,
                offset = format!("{offset:03X}"),
                value = format!("{value:08X}"),
                "unhandled Wi-Fi backplane write"
            ),
        }
    }
}

pub(super) fn is_receive_fifo(address: u32) -> bool {
    matches!(split(address), (WIRELESS, offset) if mac::is_receive_fifo(offset))
}

pub(super) fn transmit_queue(address: u32) -> Option<usize> {
    match split(address) {
        (WIRELESS, offset) => mac::transmit_queue(offset),
        _ => None,
    }
}

fn split(address: u32) -> (u32, u32) {
    (address / CORE_SIZE, address % CORE_SIZE)
}

fn lane(offset: u32, size: u16) -> u32 {
    4 - offset % 4 - size as u32
}
