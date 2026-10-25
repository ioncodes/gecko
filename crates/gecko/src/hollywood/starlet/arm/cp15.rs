const ICACHE_ENABLE: u32 = 1 << 12;
const HIGH_VECTORS: u32 = 1 << 13;

pub(super) struct Cp15 {
    control: u32,
}

impl Cp15 {
    pub(super) fn new() -> Self {
        Self {
            control: 0x0005_2078 | (1 << 7),
        }
    }

    pub(super) fn vector_base(&self) -> u32 {
        if self.control & HIGH_VECTORS != 0 {
            0xFFFF_0000
        } else {
            0
        }
    }

    pub(super) fn read(&self, opc1: u8, crn: u8, crm: u8, opc2: u8) -> Option<u32> {
        match (opc1, crn, crm, opc2) {
            (0, 1, 0, 0) => Some(self.control),
            _ => None,
        }
    }

    pub(super) fn write(&mut self, opc1: u8, crn: u8, crm: u8, opc2: u8, value: u32) -> bool {
        match (opc1, crn, crm, opc2) {
            (0, 1, 0, 0) => {
                assert_eq!(
                    (value ^ self.control) & !(ICACHE_ENABLE | HIGH_VECTORS),
                    0,
                    "unsupported CP15 control change: {:#010X} -> {value:#010X}",
                    self.control
                );
                self.control = value;
            }
            (0, 7, 5 | 6 | 7, 0) => {}
            _ => return false,
        }

        true
    }
}
