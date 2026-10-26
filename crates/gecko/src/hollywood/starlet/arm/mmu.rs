mod page_table;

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
    pub(super) fn translate(&mut self, bus: &mut impl Bus, address: u32) -> u32 {
        if !self.cp15.control.mmu() {
            return address;
        }

        let virtual_address = Address::from_raw(address);
        let page = virtual_address.page();
        let index = page as usize % CACHE_ENTRIES;
        let cached = self.cp15.translations.entries[index];
        if cached.virtual_page == page {
            return Address::zeroed()
                .with_page(cached.physical_page)
                .with_page_offset(virtual_address.page_offset())
                .raw();
        }

        let physical = self.walk_page_table(bus, address);
        self.cp15.translations.entries[index] = Translation {
            virtual_page: page,
            physical_page: Address::from_raw(physical).page(),
        };
        physical
    }

    fn walk_page_table(&self, bus: &mut impl Bus, address: u32) -> u32 {
        let virtual_address = Address::from_raw(address);
        let entry = EntryAddress::zeroed()
            .with_translation_table(self.cp15.translation_table_base.table())
            .with_section(virtual_address.section());
        let first = FirstLevelDescriptor::from_raw(bus.read32(entry.raw()));

        match first.kind() {
            FirstLevelKind::Section => Address::zeroed()
                .with_section(first.section())
                .with_section_offset(virtual_address.section_offset())
                .raw(),
            FirstLevelKind::Coarse => {
                let entry = EntryAddress::zeroed()
                    .with_coarse_table(first.coarse_table())
                    .with_coarse_index(virtual_address.coarse_index());
                let second = SecondLevelDescriptor::from_raw(bus.read32(entry.raw()));
                assert!(
                    matches!(second.kind(), SecondLevelKind::Small),
                    "unsupported 2nd level descriptor {:#010X} for {address:#010X}",
                    second.raw()
                );

                Address::zeroed()
                    .with_page(second.page())
                    .with_page_offset(virtual_address.page_offset())
                    .raw()
            }
            _ => panic!(
                "unsupported 1st level descriptor {:#010X} for {address:#010X}",
                first.raw()
            ),
        }
    }
}
