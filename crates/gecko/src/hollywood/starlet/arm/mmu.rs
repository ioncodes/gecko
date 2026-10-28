mod page_table;

use super::cp15::FaultStatus;
use super::{Bus, Cpu};
use page_table::{Address, EntryAddress, FirstLevelDescriptor, FirstLevelKind, SecondLevelDescriptor, SecondLevelKind};

const CACHE_ENTRIES: usize = 256;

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
}

impl TranslationCache {
    pub(super) fn new() -> Self {
        Self {
            entries: [INVALID_TRANSLATION; CACHE_ENTRIES],
        }
    }

    pub(super) fn clear(&mut self) {
        self.entries.fill(INVALID_TRANSLATION);
    }
}

impl Cpu {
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
