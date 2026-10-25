#[chapa::bitenum]
pub(super) enum FirstLevelKind {
    #[fallback]
    Invalid = 0,

    Coarse = 1,
    Section = 2,
    Fine = 3,
}

#[chapa::bitenum]
pub(super) enum SecondLevelKind {
    #[fallback]
    Invalid = 0,
    
    Large = 1,
    Small = 2,
    Tiny = 3,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
pub(super) struct FirstLevelDescriptor {
    #[bits(0..=1)]
    pub kind: FirstLevelKind,
    
    #[bits(20..=31, overlay = "section")]
    pub section: u16,

    #[bits(10..=31, overlay = "coarse")]
    pub coarse_table: u32,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
pub(super) struct SecondLevelDescriptor {
    #[bits(0..=1)]
    pub kind: SecondLevelKind,

    #[bits(12..=31)]
    pub page: u32,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
pub(super) struct Address {
    #[bits(20..=31, overlay = "section")]
    pub section: u16,

    #[bits(0..=19, overlay = "section")]
    pub section_offset: u32,
    
    #[bits(12..=31, overlay = "page")]
    pub page: u32,
    
    #[bits(0..=11, overlay = "page")]
    pub page_offset: u16,
    
    #[bits(12..=19, overlay = "coarse")]
    pub coarse_index: u8,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
pub(super) struct EntryAddress {
    #[bits(14..=31, overlay = "first_level")]
    pub translation_table: u32,
    
    #[bits(2..=13, overlay = "first_level")]
    pub section: u16,
    
    #[bits(10..=31, overlay = "coarse")]
    pub coarse_table: u32,
    
    #[bits(2..=9, overlay = "coarse")]
    pub coarse_index: u8,
}
