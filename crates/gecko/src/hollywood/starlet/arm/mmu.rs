mod page_table;

#[cfg(feature = "jit")]
use std::ops::RangeInclusive;

use super::cp15::FaultStatus;
use super::{Bus, Cpu};
use page_table::{Address, EntryAddress, FirstLevelDescriptor, FirstLevelKind, SecondLevelDescriptor, SecondLevelKind};

const CACHE_ENTRIES: usize = 256;
const CODE_PAGE_SHIFT: u32 = u32::BITS;
#[cfg(feature = "jit")]
const SECTION_BYTES: usize = 1 << 20;
#[cfg(feature = "jit")]
pub(super) const PAGE_BYTES: usize = 1 << 12;
#[cfg(feature = "jit")]
const COARSE_TABLE_BYTES: usize = 256 * size_of::<u32>();

#[derive(Copy, Clone)]
struct Translation {
    virtual_page: u32,
    physical_page: u32,
}

const INVALID_TRANSLATION: Translation = Translation {
    virtual_page: u32::MAX,
    physical_page: 0,
};

pub(super) struct TranslationCache {
    entries: [Translation; CACHE_ENTRIES],
    flushes: u64,
}

impl TranslationCache {
    pub(super) fn new() -> Self {
        Self {
            entries: [INVALID_TRANSLATION; CACHE_ENTRIES],
            flushes: 0,
        }
    }

    pub(super) fn clear(&mut self) {
        self.entries.fill(INVALID_TRANSLATION);
        self.flushes += 1;
    }

    pub(super) fn flushes(&self) -> u64 {
        self.flushes
    }
}

impl Cpu {
    pub(super) fn code_page(&mut self, bus: &mut impl Bus, address: u32) -> Option<u64> {
        let physical = self.try_translate(bus, address).ok()?;
        let virtual_page = Address::from_raw(address).page() as u64;
        let physical_page = Address::from_raw(physical).page() as u64;
        Some(virtual_page << CODE_PAGE_SHIFT | physical_page)
    }

    pub(super) fn code_page_mapped(&mut self, bus: &mut impl Bus, page: u64) -> bool {
        let address = Address::zeroed().with_page((page >> CODE_PAGE_SHIFT) as u32).raw();
        self.code_page(bus, address) == Some(page)
    }

    #[inline]
    pub(crate) fn translate(&mut self, bus: &mut impl Bus, address: u32) -> u32 {
        self.try_translate(bus, address)
            .unwrap_or_else(|status| panic!("{status:?} fault for {address:#010X}"))
    }

    #[inline]
    pub(super) fn try_translate(&mut self, bus: &mut impl Bus, address: u32) -> Result<u32, FaultStatus> {
        if !self.cp15.control.mmu() {
            return Ok(address);
        }

        let virtual_address = Address::from_raw(address);
        let page = virtual_address.page();
        let index = page as usize % CACHE_ENTRIES;
        let cached = self.cp15.translations.entries[index];
        if cached.virtual_page == page {
            return Ok(Address::zeroed()
                .with_page(cached.physical_page)
                .with_page_offset(virtual_address.page_offset())
                .raw());
        }

        let physical = self.walk_page_table(bus, address)?;
        self.cp15.translations.entries[index] = Translation {
            virtual_page: page,
            physical_page: Address::from_raw(physical).page(),
        };
        Ok(physical)
    }

    #[cfg(feature = "jit")]
    pub(super) fn collect_mapping_tables<'a>(
        &self,
        range: RangeInclusive<u32>,
        tables: &mut Vec<u8>,
        slice: impl Fn(u32, usize) -> Option<&'a [u8]>,
    ) -> bool {
        if !self.cp15.control.mmu() {
            return true;
        }

        let first_section = Address::from_raw(*range.start()).section();
        let last_section = Address::from_raw(*range.end()).section();
        let first = EntryAddress::zeroed()
            .with_translation_table(self.cp15.translation_table_base.table())
            .with_section(first_section);
        let sections = (last_section - first_section) as usize + 1;
        let Some(entries) = slice(first.raw(), sections * size_of::<u32>()) else {
            return false;
        };

        tables.extend_from_slice(entries);

        for &entry in entries.as_chunks().0 {
            let descriptor = FirstLevelDescriptor::from_raw(u32::from_be_bytes(entry));
            if !matches!(descriptor.kind(), FirstLevelKind::Coarse) {
                continue;
            }

            let table = EntryAddress::zeroed().with_coarse_table(descriptor.coarse_table());
            let Some(coarse) = slice(table.raw(), COARSE_TABLE_BYTES) else {
                return false;
            };

            tables.extend_from_slice(coarse);
        }

        true
    }

    #[cfg(feature = "jit")]
    pub(super) fn verify_identity_mapping(&self, bus: &mut impl Bus, range: RangeInclusive<u32>) {
        if !self.cp15.control.mmu() {
            return;
        }

        let mut start = *range.start();

        loop {
            let entry = EntryAddress::zeroed()
                .with_translation_table(self.cp15.translation_table_base.table())
                .with_section(Address::from_raw(start).section());
            let first = FirstLevelDescriptor::from_raw(bus.read32(entry.raw()));
            let step = if matches!(first.kind(), FirstLevelKind::Coarse) {
                PAGE_BYTES
            } else {
                SECTION_BYTES
            };
            let end = (start | (SECTION_BYTES as u32 - 1)).min(*range.end());

            for address in (start..=end).step_by(step) {
                if let Ok(physical) = self.walk_page_table(bus, address)
                    && physical != address
                {
                    panic!("Starlet fastmem needs identity mapped memory, {address:#010X} maps to {physical:#010X}");
                }
            }

            if end == *range.end() {
                return;
            }

            start = end + 1;
        }
    }

    #[inline(never)]
    fn walk_page_table(&self, bus: &mut impl Bus, address: u32) -> Result<u32, FaultStatus> {
        let virtual_address = Address::from_raw(address);
        let entry = EntryAddress::zeroed()
            .with_translation_table(self.cp15.translation_table_base.table())
            .with_section(virtual_address.section());
        let first = FirstLevelDescriptor::from_raw(bus.read32(entry.raw()));

        match first.kind() {
            FirstLevelKind::Section => Ok(Address::zeroed()
                .with_section(first.section())
                .with_section_offset(virtual_address.section_offset())
                .raw()),
            FirstLevelKind::Coarse => {
                let entry = EntryAddress::zeroed()
                    .with_coarse_table(first.coarse_table())
                    .with_coarse_index(virtual_address.coarse_index());
                let second = SecondLevelDescriptor::from_raw(bus.read32(entry.raw()));
                match second.kind() {
                    SecondLevelKind::Invalid => Err(FaultStatus::PageTranslation),
                    SecondLevelKind::Small => Ok(Address::zeroed()
                        .with_page(second.page())
                        .with_page_offset(virtual_address.page_offset())
                        .raw()),
                    _ => panic!(
                        "unsupported 2nd level descriptor {:#010X} for {address:#010X}",
                        second.raw()
                    ),
                }
            }
            FirstLevelKind::Invalid => Err(FaultStatus::SectionTranslation),
            _ => panic!(
                "unsupported 1st level descriptor {:#010X} for {address:#010X}",
                first.raw()
            ),
        }
    }
}
