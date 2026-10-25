#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
struct Control {
    #[bits(1)]
    pub alignment_check: bool,
    #[bits(12)]
    pub instruction_cache: bool,
    #[bits(13)]
    pub high_vectors: bool,
}

pub(super) struct Cp15 {
    control: Control,
    data_fault_status: u32,
    fault_address: u32,
}

impl Cp15 {
    pub(super) fn new() -> Self {
        Self {
            control: Control::from_raw(0x0005_2078 | (1 << 7)),
            data_fault_status: 0,
            fault_address: 0,
        }
    }

    pub(super) fn vector_base(&self) -> u32 {
        if self.control.high_vectors() { 0xFFFF_0000 } else { 0 }
    }

    pub(super) fn alignment_fault(&mut self, address: u32, width: u32) -> bool {
        if !self.control.alignment_check() || address & (width - 1) == 0 {
            return false;
        }

        self.data_fault_status = 1;
        self.fault_address = address;
        true
    }

    pub(super) fn read(&self, opc1: u8, crn: u8, crm: u8, opc2: u8) -> Option<u32> {
        match (opc1, crn, crm, opc2) {
            (0, 1, 0, 0) => Some(self.control.raw()),
            (0, 5, 0, 0) => Some(self.data_fault_status),
            (0, 6, 0, 0) => Some(self.fault_address),
            (0, 7, 10 | 14, 3) => Some(1 << 30),
            _ => None,
        }
    }

    pub(super) fn write(&mut self, opc1: u8, crn: u8, crm: u8, opc2: u8, value: u32) -> bool {
        match (opc1, crn, crm, opc2) {
            (0, 1, 0, 0) => {
                let writable = Control::zeroed()
                    .with_alignment_check(true)
                    .with_instruction_cache(true)
                    .with_high_vectors(true);

                assert_eq!(
                    (value ^ self.control.raw()) & !writable.raw(),
                    0,
                    "unsupported CP15 control change: {:#010X} -> {value:#010X}",
                    self.control.raw()
                );
                self.control = Control::from_raw(value);
            }
            (0, 5, 0, 0) => self.data_fault_status = value & 0xFF,
            (0, 6, 0, 0) => self.fault_address = value,
            (0, 7, 5 | 6 | 7, 0) | (0, 7, 6 | 10 | 14, 1) | (0, 7, 10, 4) => {}
            _ => return false,
        }

        true
    }
}
