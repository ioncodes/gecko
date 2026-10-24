use crate::hollywood::starlet::arm;

const BOOT_ROM_SIZE: usize = 0x1000;
const SRAM_SIZE: usize = 0x2_0000;

pub(super) struct Bus {
    boot_rom: &'static [u8],
    sram: Box<[u8]>,
}

impl Bus {
    pub(super) fn new(boot_rom: &'static [u8]) -> Self {
        Self {
            boot_rom,
            sram: vec![0; SRAM_SIZE].into_boxed_slice(),
        }
    }

    fn read<const N: usize>(&mut self, address: u32) -> [u8; N] {
        let memory = match address {
            0xFFFF_0000..=0xFFFF_FFFF => &self.boot_rom[address as usize & (BOOT_ROM_SIZE - 1)..],
            0x0D40_0000..=0x0D41_FFFF => &self.sram[(address - 0x0D40_0000) as usize..],
            0xFFF0_0000..=0xFFF1_FFFF => &self.sram[(address - 0xFFF0_0000) as usize..],
            _ => {
                tracing::error!(
                    address = format!("{address:08X}"),
                    width = N * 8,
                    "unmapped Starlet read"
                );
                return [0; N];
            }
        };
        memory[..N].try_into().unwrap()
    }

    fn write<const N: usize>(&mut self, address: u32, value: [u8; N]) {
        let memory = match address {
            0x0D40_0000..=0x0D41_FFFF => &mut self.sram[(address - 0x0D40_0000) as usize..],
            0xFFF0_0000..=0xFFF1_FFFF => &mut self.sram[(address - 0xFFF0_0000) as usize..],
            _ => {
                tracing::error!(
                    address = format!("{address:08X}"),
                    value = format!("{:0width$X}", u32::from_be_bytes(pad(value)), width = N * 2),
                    "unmapped Starlet write"
                );
                return;
            }
        };
        memory[..N].copy_from_slice(&value);
    }
}

fn pad<const N: usize>(value: [u8; N]) -> [u8; 4] {
    let mut word = [0; 4];
    word[4 - N..].copy_from_slice(&value);
    word
}

impl arm::Bus for Bus {
    fn read8(&mut self, address: u32) -> u8 {
        self.read::<1>(address)[0]
    }

    fn read16(&mut self, address: u32) -> u16 {
        u16::from_be_bytes(self.read(address))
    }

    fn read32(&mut self, address: u32) -> u32 {
        u32::from_be_bytes(self.read(address))
    }

    fn write8(&mut self, address: u32, value: u8) {
        self.write(address, [value]);
    }

    fn write16(&mut self, address: u32, value: u16) {
        self.write(address, value.to_be_bytes());
    }

    fn write32(&mut self, address: u32, value: u32) {
        self.write(address, value.to_be_bytes());
    }

    fn fetch16(&mut self, address: u32) -> u16 {
        self.read16(address)
    }

    fn fetch32(&mut self, address: u32) -> u32 {
        self.read32(address)
    }
}
