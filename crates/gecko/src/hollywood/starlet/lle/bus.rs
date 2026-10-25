use super::aes::Aes;
use super::internal_memory::{InternalMemory, Mapping};
use super::memory_controller::{self, MemoryController};
use super::nand::Nand;
use super::regs::{
    AES_BASE, AES_END, Boot0, EfuseAddr, Gpio1Out, HW_BASE, HW_BOOT0, HW_EFUSEADDR, HW_EFUSEDATA, HW_END, HW_GPIO1OUT,
    HW_SIZE, HW_SPARE0, HW_SRNPROT, HW_TIMER, NAND_BASE, NAND_END, SHA_BASE, SHA_END, Spare0, SramProtection,
};
use super::sha::Sha;
use crate::hollywood::starlet::arm;
use crate::mmio::Mmio;
use crate::mmio::constants::{MEM2_BASE, MEM2_END, RAM_BASE as MEM1_BASE, RAM_END as MEM1_END};
use crate::mmio::traits::read_be_subword;
use crate::system::SystemId;

const TIMER_DIVIDER: u64 = 128;

const SYS_WRITEC: u32 = 0x03;
const SYS_WRITE0: u32 = 0x04;
const SEMIHOSTING_STRING_LIMIT: u32 = 0x1000;

pub(super) struct Hardware {
    internal_memory: InternalMemory,
    otp: [u32; 32],

    regs: Box<[u32; HW_SIZE as usize / 4]>,
    nand: Nand,
    aes: Aes,
    sha: Sha,
    memory_controller: MemoryController,

    steps: u64,
    previous_debug: u8,
    console: String,
}

impl Hardware {
    pub(super) fn new(boot_rom: &'static [u8], otp: &[u8; 128], nand_path: &str) -> Self {
        let (otp_words, _) = otp.as_chunks();

        Self {
            internal_memory: InternalMemory::new(boot_rom),
            otp: std::array::from_fn(|i| u32::from_be_bytes(otp_words[i])),

            regs: Box::new([0; HW_SIZE as usize / 4]),
            nand: Nand::open(nand_path),
            aes: Aes::new(),
            sha: Sha::new(),
            memory_controller: MemoryController::default(),

            steps: 0,
            previous_debug: 0,
            console: String::new(),
        }
    }

    #[inline(always)]
    pub(super) fn tick(&mut self) {
        self.steps += 1;
    }

    fn mapping(&self) -> Mapping {
        Mapping {
            protection: SramProtection::from_raw(self.regs[HW_SRNPROT as usize / 4]),
            boot: Boot0::from_raw(self.regs[HW_BOOT0 as usize / 4]),
        }
    }

    fn read_reg(&self, offset: u32) -> u32 {
        match offset {
            HW_TIMER => (self.steps / TIMER_DIVIDER) as u32,
            HW_BOOT0 => {
                // We don't know WTF this bullshit is, maybe some HMASTER thing but just a guess
                let control = Spare0::from_raw(self.regs[HW_SPARE0 as usize / 4]);
                let mut boot0 = Boot0::from_raw(self.regs[HW_BOOT0 as usize / 4]);
                let status = if control.bit16() {
                    0
                } else if control.bit25() {
                    9
                } else {
                    0
                };
                boot0.set_status(status);
                boot0.raw()
            }
            _ => self.regs[offset as usize / 4],
        }
    }

    fn write_reg(&mut self, offset: u32, value: u32) {
        match offset {
            HW_GPIO1OUT => {
                let code = Gpio1Out::from_raw(value).debug();
                let current = Gpio1Out::from_raw(self.regs[offset as usize / 4]).debug();
                if code != current {
                    if code == self.previous_debug {
                        tracing::trace!("DebugPort({code:#04X})");
                    } else {
                        tracing::info!("DebugPort({code:#04X})");
                    }
                    self.previous_debug = current;
                }
            }
            HW_EFUSEADDR => {
                let addr = EfuseAddr::from_raw(value);
                if addr.read() {
                    tracing::info!("OTP_Read(word={})", addr.word());
                    self.regs[HW_EFUSEDATA as usize / 4] = self.otp[addr.word() as usize];
                }
            }
            _ => {}
        }

        self.regs[offset as usize / 4] = value;
    }
}

fn ram<const SYSTEM: SystemId>(mmio: &mut Mmio<SYSTEM>, address: u32, len: usize) -> Option<&mut [u8]> {
    let last = u32::try_from(len.checked_sub(1)?).ok()?;
    let end = address.checked_add(last)?;

    match (address, end) {
        (MEM1_BASE..=MEM1_END, MEM1_BASE..=MEM1_END) | (MEM2_BASE..=MEM2_END, MEM2_BASE..=MEM2_END) => {
            Some(mmio.phys_slice_mut(address, len))
        }
        _ => None,
    }
}

pub(super) struct Memory<'a, const SYSTEM: SystemId> {
    internal_memory: &'a mut InternalMemory,
    mapping: Mapping,
    mmio: &'a mut Mmio<SYSTEM>,
}

impl<const SYSTEM: SystemId> Memory<'_, SYSTEM> {
    fn load(&mut self, address: u32, output: &mut [u8]) -> bool {
        if let Some(memory) = ram(self.mmio, address, output.len()) {
            output.copy_from_slice(memory);
            return true;
        }

        self.internal_memory.read(self.mapping, address, output)
    }

    fn store(&mut self, address: u32, input: &[u8]) -> bool {
        let Some(memory) = ram(self.mmio, address, input.len()) else {
            return self.internal_memory.write(self.mapping, address, input);
        };

        memory.copy_from_slice(input);

        #[cfg(feature = "jit")]
        self.mmio.queue_icbi_for_range(address, input.len() as u32);

        true
    }

    pub(super) fn read(&mut self, address: u32, len: usize) -> Vec<u8> {
        let mut data = vec![0; len];
        if self.load(address, &mut data) {
            return data;
        }

        tracing::error!(
            address = format!("{address:08X}"),
            len,
            "Starlet DMA read from unmapped memory"
        );
        vec![0; len]
    }

    pub(super) fn write(&mut self, address: u32, data: &[u8]) {
        if !self.store(address, data) {
            tracing::error!(
                address = format!("{address:08X}"),
                len = data.len(),
                "Starlet DMA write to unmapped memory"
            );
        }
    }
}

pub(super) struct Bus<'a, const SYSTEM: SystemId> {
    pub(super) hw: &'a mut Hardware,
    pub(super) mmio: &'a mut Mmio<SYSTEM>,
}

impl<const SYSTEM: SystemId> Bus<'_, SYSTEM> {
    fn memory_access(&mut self) -> Memory<'_, SYSTEM> {
        Memory {
            mapping: self.hw.mapping(),
            internal_memory: &mut self.hw.internal_memory,
            mmio: &mut *self.mmio,
        }
    }

    fn memory<const N: usize>(&mut self, address: u32) -> Option<[u8; N]> {
        let mut data = [0; N];
        self.memory_access().load(address, &mut data).then_some(data)
    }

    fn read<const N: usize>(&mut self, address: u32) -> [u8; N] {
        if let Some(value) = self.memory(address) {
            return value;
        }

        let word = self.read_mmio::<N>(address).to_be_bytes();
        word[4 - N..].try_into().unwrap()
    }

    fn write<const N: usize>(&mut self, address: u32, value: [u8; N]) {
        if self.memory_access().store(address, &value) {
            return;
        }

        let value = u32::from_be_bytes(pad(value));

        if memory_controller::contains(address) {
            if !self.hw.memory_controller.write(address, N, value) {
                tracing::error!(
                    address = format!("{address:08X}"),
                    width = N * 8,
                    value = format!("{value:0width$X}", width = N * 2),
                    "unhandled Starlet memory-controller write"
                );
            }
        } else if N == 4 {
            self.write_mmio(address, value);
        } else {
            tracing::error!(
                address = format!("{address:08X}"),
                width = N * 8,
                value = format!("{value:0width$X}", width = N * 2),
                "unhandled narrow Starlet MMIO write"
            );
        }
    }

    pub(super) fn mapped(&mut self, address: u32) -> bool {
        self.memory::<1>(address).is_some()
    }

    fn read_mmio<const N: usize>(&mut self, address: u32) -> u32 {
        if memory_controller::contains(address) {
            return self.hw.memory_controller.read(address, N).unwrap_or_else(|| {
                tracing::error!(
                    address = format!("{address:08X}"),
                    width = N * 8,
                    "unhandled Starlet memory-controller read"
                );

                0
            });
        }

        let aligned = address & !3;
        let word = match aligned {
            NAND_BASE..=NAND_END => self.hw.nand.read(aligned - NAND_BASE),
            AES_BASE..=AES_END => self.hw.aes.read(aligned - AES_BASE),
            SHA_BASE..=SHA_END => self.hw.sha.read(aligned - SHA_BASE),
            HW_BASE..=HW_END => self.hw.read_reg(aligned - HW_BASE),
            _ => {
                tracing::error!(
                    address = format!("{address:08X}"),
                    width = N * 8,
                    "unmapped Starlet read"
                );
                0
            }
        };

        read_be_subword(word, address & 3, N as u32)
    }

    fn write_mmio(&mut self, address: u32, value: u32) {
        let mapping = self.hw.mapping();
        let Hardware {
            internal_memory,
            nand,
            aes,
            sha,
            ..
        } = &mut *self.hw;

        let mut memory = Memory {
            internal_memory,
            mapping,
            mmio: &mut *self.mmio,
        };

        match address {
            NAND_BASE..=NAND_END => nand.write(address - NAND_BASE, value, &mut memory),
            AES_BASE..=AES_END => aes.write(address - AES_BASE, value, &mut memory),
            SHA_BASE..=SHA_END => sha.write(address - SHA_BASE, value, &mut memory),
            HW_BASE..=HW_END => self.hw.write_reg(address - HW_BASE, value),
            _ => {
                tracing::error!(
                    address = format!("{address:08X}"),
                    width = 32,
                    value = format!("{value:08X}"),
                    "unmapped Starlet write"
                );
            }
        }
    }

    fn console_write(&mut self, text: &[u8]) {
        for &byte in text {
            if byte == b'\n' {
                tracing::info!("Semihosting(\"{}\")", self.hw.console.escape_debug());
                self.hw.console.clear();
            } else {
                self.hw.console.push(byte as char);
            }
        }
    }
}

fn pad<const N: usize>(value: [u8; N]) -> [u8; 4] {
    let mut word = [0; 4];
    word[4 - N..].copy_from_slice(&value);
    word
}

impl<const SYSTEM: SystemId> arm::Bus for Bus<'_, SYSTEM> {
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
        u16::from_be_bytes(self.memory(address).unwrap_or_default())
    }

    fn fetch32(&mut self, address: u32) -> u32 {
        u32::from_be_bytes(self.memory(address).unwrap_or_default())
    }

    fn semihosting(&mut self, operation: u32, parameter: u32) -> Option<u32> {
        match operation {
            SYS_WRITEC => {
                let byte = self.read8(parameter);
                self.console_write(&[byte]);
            }
            SYS_WRITE0 => {
                let text: Vec<u8> = (0..SEMIHOSTING_STRING_LIMIT)
                    .map(|i| self.read8(parameter.wrapping_add(i)))
                    .take_while(|&byte| byte != 0)
                    .collect();
                self.console_write(&text);
            }
            _ => {
                tracing::error!(
                    operation = format!("{operation:#04X}"),
                    parameter = format!("{parameter:08X}"),
                    "unhandled Starlet semihosting call"
                );
                return None;
            }
        }

        Some(0)
    }
}
