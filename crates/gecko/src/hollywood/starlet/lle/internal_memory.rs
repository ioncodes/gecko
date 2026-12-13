use std::ops::Range;

use crate::mmio::Memory;
#[cfg(all(feature = "jit", any(target_arch = "x86_64", target_arch = "aarch64")))]
use crate::mmio::fastmem::AddressSpace;

const BANK_A_SIZE: usize = 0x1_0000;
const BANK_B_SIZE: usize = 0x8000;
const SRAM_SIZE: usize = BANK_A_SIZE + BANK_B_SIZE;
const BOOT_ROM_SIZE: usize = 0x2000;
const BOOT_ROM_LAST_WORD: u32 = 0xABAB_0101;
const WINDOW_SIZE: usize = 0x2_0000;

pub(super) const LOW_WINDOW_BASE: u32 = 0x0D40_0000;
pub(super) const LOW_WINDOW_END: u32 = LOW_WINDOW_BASE + WINDOW_SIZE as u32 - 1;
const MIRROR_BASE: u32 = 0xFFF0_0000;
const MIRROR_END: u32 = HIGH_WINDOW_BASE - 1;
const HIGH_WINDOW_BASE: u32 = 0xFFFE_0000;

#[derive(Copy, Clone, PartialEq, Eq)]
enum Backing {
    Rom,
    Sram,
}

struct Region {
    backing: Backing,
    offset: usize,
    remaining: usize,
}

#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) struct Mapping {
    pub swapped: bool,
    pub rom_visible: bool,
}

impl Mapping {
    #[inline]
    fn region(self, address: u32) -> Option<Region> {
        let high = match address {
            LOW_WINDOW_BASE..=LOW_WINDOW_END | MIRROR_BASE..=MIRROR_END => false,
            HIGH_WINDOW_BASE..=u32::MAX => true,
            _ => return None,
        };

        let offset = address as usize & (WINDOW_SIZE - 1);
        let upper_half = offset >= BANK_A_SIZE;

        if self.rom_visible && (high && upper_half) != self.swapped {
            let offset = offset & (BOOT_ROM_SIZE - 1);
            return Some(Region {
                backing: Backing::Rom,
                offset,
                remaining: BOOT_ROM_SIZE - offset,
            });
        }

        let offset = if self.swapped { offset ^ BANK_A_SIZE } else { offset };
        let end = if offset < BANK_A_SIZE { BANK_A_SIZE } else { SRAM_SIZE };
        if offset >= end {
            return None;
        }

        Some(Region {
            backing: Backing::Sram,
            offset,
            remaining: end - offset,
        })
    }

    fn transfer(
        self,
        address: u32,
        len: usize,
        mut visit: impl FnMut(Backing, Range<usize>, Range<usize>) -> bool,
    ) -> bool {
        let mut position = 0;

        while position < len {
            let Some(current) = address.checked_add(position as u32) else {
                return false;
            };
            let Some(region) = self.region(current) else {
                return false;
            };

            let count = region.remaining.min(len - position);
            let backing_range = region.offset..region.offset + count;
            let buffer_range = position..position + count;

            if !visit(region.backing, backing_range, buffer_range) {
                return false;
            }

            position += count;
        }

        true
    }
}

pub(super) struct InternalMemory {
    boot_rom: Box<[u8]>,
    sram: Memory,
}

impl InternalMemory {
    pub(super) fn new(mut boot_rom: Vec<u8>) -> Self {
        if boot_rom.len() != BOOT_ROM_SIZE {
            tracing::warn!(
                "boot0 appears to be an incomplete dump. It is {} bytes, resizing it to {BOOT_ROM_SIZE} bytes",
                boot_rom.len()
            );

            let fill_last_word = boot_rom.len() <= BOOT_ROM_SIZE - 4;
            boot_rom.resize(BOOT_ROM_SIZE, 0);
            if fill_last_word {
                boot_rom[BOOT_ROM_SIZE - 4..].copy_from_slice(&BOOT_ROM_LAST_WORD.to_be_bytes());
            }
        }

        #[cfg(feature = "jit")]
        let sram = Memory::new(SRAM_SIZE);

        #[cfg(not(feature = "jit"))]
        let sram = vec![0; SRAM_SIZE];

        Self {
            boot_rom: boot_rom.into_boxed_slice(),
            sram,
        }
    }

    #[cfg(all(feature = "jit", any(target_arch = "x86_64", target_arch = "aarch64")))]
    pub(super) fn map_fastmem(&self, space: &mut AddressSpace, mapping: Mapping) -> std::io::Result<()> {
        for window in [LOW_WINDOW_BASE, HIGH_WINDOW_BASE] {
            for half in [0, BANK_A_SIZE as u32] {
                let ea = window + half;

                if let Some(region) = mapping.region(ea)
                    && region.backing == Backing::Sram
                {
                    let range = region.offset..region.offset + region.remaining;
                    space.map(ea, &self.sram, range, region::Protection::READ_WRITE)?;
                }
            }
        }

        Ok(())
    }

    // DMA uses the fixed bank layout regardless of the CPU's SRAM and ROM mapping.
    fn dma_range(address: u32, len: usize) -> Option<Range<usize>> {
        let start = address.checked_sub(LOW_WINDOW_BASE)? as usize;
        let end = start.checked_add(len)?;

        Some(start..end)
    }

    pub(super) fn dma_read(&self, address: u32, output: &mut [u8]) -> bool {
        let Some(source) = Self::dma_range(address, output.len()).and_then(|range| self.sram.get(range)) else {
            return false;
        };

        output.copy_from_slice(source);
        true
    }

    pub(super) fn dma_write(&mut self, address: u32, input: &[u8]) -> bool {
        let Some(destination) = Self::dma_range(address, input.len()).and_then(|range| self.sram.get_mut(range)) else {
            return false;
        };

        destination.copy_from_slice(input);
        true
    }

    #[inline]
    pub(super) fn read_array<const N: usize>(&self, mapping: Mapping, address: u32) -> Option<[u8; N]> {
        let region = mapping.region(address)?;
        if N <= region.remaining {
            return self.backing(region.backing)[region.offset..].first_chunk().copied();
        }

        let mut data = [0; N];
        self.read(mapping, address, &mut data).then_some(data)
    }

    pub(super) fn read(&self, mapping: Mapping, address: u32, output: &mut [u8]) -> bool {
        mapping.transfer(address, output.len(), |backing, source, buffer| {
            output[buffer].copy_from_slice(&self.backing(backing)[source]);
            true
        })
    }

    fn backing(&self, backing: Backing) -> &[u8] {
        match backing {
            Backing::Rom => &self.boot_rom,
            Backing::Sram => &self.sram,
        }
    }

    pub(super) fn write(&mut self, mapping: Mapping, address: u32, input: &[u8]) -> bool {
        if !mapping.transfer(address, input.len(), |backing, _, _| backing == Backing::Sram) {
            return false;
        }

        mapping.transfer(address, input.len(), |_, destination, buffer| {
            self.sram[destination].copy_from_slice(&input[buffer]);
            true
        })
    }
}
