use std::collections::BTreeMap;

const BASE: u32 = 0x0D8B_4000;
const END: u32 = BASE + 0x400 - 1;
const SYNC: u32 = 0x0D8B_0008;

const INDEX: u32 = 0x74;
const DATA: u32 = 0x76;
const INNER_INDEX: u16 = 0x163;
const INNER_DATA: u16 = 0x162;
const FLUSH_REQUEST: u32 = 0x228;
const FLUSH_ACK: u32 = 0x22A;

#[derive(Default)]
pub(super) struct MemoryController {
    sync: u32,
    flush_request: u16,

    direct: [u16; 8],
    config_26: u16,

    index: u16,
    inner_index: u16,
    indirect: BTreeMap<u16, u16>,
    inner: BTreeMap<u16, u16>,
}

pub(super) fn contains(address: u32) -> bool {
    address == SYNC || (BASE..=END).contains(&address)
}

impl MemoryController {
    pub(super) fn read(&self, address: u32, width: usize) -> Option<u32> {
        match (address, width) {
            (SYNC, 4) => Some(self.sync),
            (BASE..=END, 2) => self.read16(address - BASE).map(u32::from),
            _ => None,
        }
    }

    pub(super) fn write(&mut self, address: u32, width: usize, value: u32) -> bool {
        match (address, width) {
            (SYNC, 4) => self.sync = value,
            (BASE..=END, 2) => return self.write16(address - BASE, value as u16),
            _ => return false,
        }

        true
    }

    fn read16(&self, offset: u32) -> Option<u16> {
        match offset {
            0x00..=0x0E if offset & 1 == 0 => Some(self.direct[offset as usize / 2]),
            0x26 => Some(self.config_26),
            FLUSH_REQUEST | FLUSH_ACK => Some(self.flush_request),
            INDEX => Some(self.index),
            DATA => Some(match self.index {
                INNER_INDEX => self.inner_index,
                INNER_DATA => *self.inner.get(&self.inner_index).unwrap_or(&0),
                index => *self.indirect.get(&index).unwrap_or(&0),
            }),
            _ => None,
        }
    }

    fn write16(&mut self, offset: u32, value: u16) -> bool {
        match offset {
            0x00..=0x0E if offset & 1 == 0 => self.direct[offset as usize / 2] = value,
            0x26 => self.config_26 = value,
            FLUSH_REQUEST if value & !0xF == 0 => self.flush_request = value,
            INDEX => self.index = value,
            DATA => match self.index {
                INNER_INDEX => self.inner_index = value,
                INNER_DATA => {
                    self.inner.insert(self.inner_index, value);
                }
                index => {
                    self.indirect.insert(index, value);
                }
            },
            _ => return false,
        }

        true
    }
}
