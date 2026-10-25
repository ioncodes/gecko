mod page_table;

use super::{Bus, Cpu};
use page_table::{Address, EntryAddress, FirstLevelDescriptor, FirstLevelKind, SecondLevelDescriptor, SecondLevelKind};

impl Cpu {
    pub(super) fn translate(&self, bus: &mut impl Bus, address: u32) -> u32 {
        if !self.cp15.control.mmu() {
            return address;
        }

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
