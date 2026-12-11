// Dumped from the console I got off of Ricardo
const ECID_UPPER: u32 = 0x0000C34E;
const ECID_MIDDLE: u32 = 0x235D54A2;
const ECID_LOWER: u32 = 0x70E530C3;

#[chapa::bitfield(u32, width = 32, order = msb0)]
#[derive(Clone, Copy, Default)]
pub struct Srr0 {
    #[bits(0..=29)]
    pub value: u32, // low 2 bits are always 0
}

#[chapa::bitfield(u32, width = 32, order = msb0)]
#[derive(Clone, Copy, Default)]
pub struct DmaUpper {
    #[bits(0..=26)]
    pub ram_addr: u32,

    #[bits(27..=31)]
    pub length_hi: u8,
}

#[chapa::bitfield(u32, width = 32, order = msb0)]
#[derive(Clone, Copy, Default)]
pub struct DmaLower {
    #[bits(0..=26)]
    pub lcache_addr: u32,

    #[bits(27)]
    pub load: bool,

    #[bits(28..=29)]
    pub length_lo: u8,

    #[bits(30)]
    pub trigger: bool,
}

#[chapa::bitfield(u32, width = 32, order = msb0)]
#[derive(Clone, Copy, Default)]
pub struct Xer {
    #[bits(0, alias = "so")]
    pub summary_overflow: bool,
    #[bits(1, alias = "ov")]
    pub overflow: bool,
    #[bits(2, alias = "ca")]
    pub carry: bool,
    #[bits(25..=31)]
    pub byte_count: u8,
}

#[chapa::bitfield(u32, width = 32, order = msb0)]
#[derive(Clone, Copy, Default)]
pub struct Hid0 {
    #[bits(16)]
    pub instruction_cache_enable: bool,
    #[bits(17)]
    pub data_cache_enable: bool,
    #[bits(19)]
    pub data_cache_lock: bool,
    #[bits(20)]
    pub instruction_cache_invalidate: bool,
    #[bits(21)]
    pub data_cache_invalidate: bool,
}

#[chapa::bitfield(u32, width = 32, order = msb0)]
#[derive(Clone, Copy, Default)]
pub struct BatUpper {
    #[bits(0..=14)]
    pub effective_page: u32,
    #[bits(19..=29)]
    pub block_length: u32,
    #[bits(30)]
    pub supervisor_valid: bool,
    #[bits(31)]
    pub user_valid: bool,
}

#[chapa::bitfield(u32, width = 32, order = msb0)]
#[derive(Clone, Copy, Default)]
pub struct BatLower {
    #[bits(25)]
    pub write_through: bool,
    #[bits(26)]
    pub cache_inhibited: bool,
}

#[derive(Clone, Copy, Default)]
pub struct Spr {
    pub xer: Xer,
    pub lr: u32,
    pub ctr: u32,
    pub dsisr: u32,
    pub dar: u32,
    pub dec: u32,
    pub sdr1: u32,
    pub srr0: Srr0,
    pub srr1: u32,
    pub sprg0: u32,
    pub sprg1: u32,
    pub sprg2: u32,
    pub sprg3: u32,
    pub ear: u32,
    pub tbl: u32,
    pub tbu: u32,
    pub pvr: u32,
    pub ibat0u: u32,
    pub ibat0l: u32,
    pub ibat1u: u32,
    pub ibat1l: u32,
    pub ibat2u: u32,
    pub ibat2l: u32,
    pub ibat3u: u32,
    pub ibat3l: u32,
    pub dbat0u: u32,
    pub dbat0l: u32,
    pub dbat1u: u32,
    pub dbat1l: u32,
    pub dbat2u: u32,
    pub dbat2l: u32,
    pub dbat3u: u32,
    pub dbat3l: u32,
    // Extended BATs, Wii only
    pub ibat4u: u32,
    pub ibat4l: u32,
    pub ibat5u: u32,
    pub ibat5l: u32,
    pub ibat6u: u32,
    pub ibat6l: u32,
    pub ibat7u: u32,
    pub ibat7l: u32,
    pub dbat4u: u32,
    pub dbat4l: u32,
    pub dbat5u: u32,
    pub dbat5l: u32,
    pub dbat6u: u32,
    pub dbat6l: u32,
    pub dbat7u: u32,
    pub dbat7l: u32,
    pub dabr: u32,
    pub gqr0: u32,
    pub gqr1: u32,
    pub gqr2: u32,
    pub gqr3: u32,
    pub gqr4: u32,
    pub gqr5: u32,
    pub gqr6: u32,
    pub gqr7: u32,
    pub hid0: u32,
    pub hid1: u32,
    pub hid2: u32,
    pub hid4: u32,
    pub iabr: u32,
    pub wpar: u32,
    pub dmau: DmaUpper,
    pub dmal: DmaLower,
    pub ummcr0: u32,
    pub upmc1: u32,
    pub upmc2: u32,
    pub usia: u32,
    pub ummcr1: u32,
    pub upmc3: u32,
    pub upmc4: u32,
    pub usda: u32,
    pub mmcr0: u32,
    pub pmc1: u32,
    pub pmc2: u32,
    pub sia: u32,
    pub mmcr1: u32,
    pub pmc3: u32,
    pub pmc4: u32,
    pub sda: u32,
    pub l2cr: u32,
    pub ictc: u32,
    pub thrm1: u32,
    pub thrm2: u32,
    pub thrm3: u32,
}

impl Spr {
    pub const fn is_dbat(spr_num: u32) -> bool {
        matches!(spr_num, 536..=543 | 568..=575)
    }

    pub fn read_gqr(&self, index: u8) -> u32 {
        match index {
            0 => self.gqr0,
            1 => self.gqr1,
            2 => self.gqr2,
            3 => self.gqr3,
            4 => self.gqr4,
            5 => self.gqr5,
            6 => self.gqr6,
            7 => self.gqr7,
            _ => unreachable!(),
        }
    }

    pub fn read(&self, spr_num: u32) -> u32 {
        match spr_num {
            1 => self.xer.raw(),
            8 => self.lr,
            9 => self.ctr,
            18 => self.dsisr,
            19 => self.dar,
            22 => self.dec,
            25 => self.sdr1,
            26 => self.srr0.raw(),
            27 => self.srr1,
            272 => self.sprg0,
            273 => self.sprg1,
            274 => self.sprg2,
            275 => self.sprg3,
            268 => self.tbl,
            269 => self.tbu,
            282 => self.ear,
            287 => self.pvr,
            528 => self.ibat0u,
            529 => self.ibat0l,
            530 => self.ibat1u,
            531 => self.ibat1l,
            532 => self.ibat2u,
            533 => self.ibat2l,
            534 => self.ibat3u,
            535 => self.ibat3l,
            536 => self.dbat0u,
            537 => self.dbat0l,
            538 => self.dbat1u,
            539 => self.dbat1l,
            540 => self.dbat2u,
            541 => self.dbat2l,
            542 => self.dbat3u,
            543 => self.dbat3l,
            560 => self.ibat4u,
            561 => self.ibat4l,
            562 => self.ibat5u,
            563 => self.ibat5l,
            564 => self.ibat6u,
            565 => self.ibat6l,
            566 => self.ibat7u,
            567 => self.ibat7l,
            568 => self.dbat4u,
            569 => self.dbat4l,
            570 => self.dbat5u,
            571 => self.dbat5l,
            572 => self.dbat6u,
            573 => self.dbat6l,
            574 => self.dbat7u,
            575 => self.dbat7l,
            912 => self.gqr0,
            913 => self.gqr1,
            914 => self.gqr2,
            915 => self.gqr3,
            916 => self.gqr4,
            917 => self.gqr5,
            918 => self.gqr6,
            919 => self.gqr7,
            920 => self.hid2,
            921 => self.wpar,
            922 => self.dmau.raw(),
            923 => self.dmal.raw(),
            924 => ECID_UPPER,
            925 => ECID_MIDDLE,
            926 => ECID_LOWER,
            936 => self.ummcr0,
            937 => self.upmc1,
            938 => self.upmc2,
            939 => self.usia,
            940 => self.ummcr1,
            941 => self.upmc3,
            942 => self.upmc4,
            943 => self.usda,
            952 => self.mmcr0,
            953 => self.pmc1,
            954 => self.pmc2,
            955 => self.sia,
            956 => self.mmcr1,
            957 => self.pmc3,
            958 => self.pmc4,
            959 => self.sda,
            1008 => self.hid0,
            1009 => self.hid1,
            1010 => self.iabr,
            1011 => self.hid4,
            1013 => self.dabr,
            1017 => self.l2cr,
            1019 => self.ictc,
            1020 => self.thrm1,
            1021 => self.thrm2,
            1022 => self.thrm3,
            _ => panic!("unknown SPR {spr_num}"),
        }
    }

    pub fn write(&mut self, spr_num: u32, value: u32) {
        match spr_num {
            1 => self.xer = Xer::from(value),
            8 => self.lr = value,
            9 => self.ctr = value,
            18 => self.dsisr = value,
            19 => self.dar = value,
            22 => self.dec = value,
            25 => self.sdr1 = value,
            26 => self.srr0 = Srr0::from(value),
            27 => self.srr1 = value,
            272 => self.sprg0 = value,
            273 => self.sprg1 = value,
            274 => self.sprg2 = value,
            275 => self.sprg3 = value,
            282 => self.ear = value,
            284 => self.tbl = value,
            285 => self.tbu = value,
            287 => self.pvr = value,
            528..=543 | 560..=575 => {
                tracing::warn!(spr_num, value = format!("{value:08X}"), "BAT register changed");
                match spr_num {
                    528 => self.ibat0u = value,
                    529 => self.ibat0l = value,
                    530 => self.ibat1u = value,
                    531 => self.ibat1l = value,
                    532 => self.ibat2u = value,
                    533 => self.ibat2l = value,
                    534 => self.ibat3u = value,
                    535 => self.ibat3l = value,
                    536 => self.dbat0u = value,
                    537 => self.dbat0l = value,
                    538 => self.dbat1u = value,
                    539 => self.dbat1l = value,
                    540 => self.dbat2u = value,
                    541 => self.dbat2l = value,
                    542 => self.dbat3u = value,
                    543 => self.dbat3l = value,
                    560 => self.ibat4u = value,
                    561 => self.ibat4l = value,
                    562 => self.ibat5u = value,
                    563 => self.ibat5l = value,
                    564 => self.ibat6u = value,
                    565 => self.ibat6l = value,
                    566 => self.ibat7u = value,
                    567 => self.ibat7l = value,
                    568 => self.dbat4u = value,
                    569 => self.dbat4l = value,
                    570 => self.dbat5u = value,
                    571 => self.dbat5l = value,
                    572 => self.dbat6u = value,
                    573 => self.dbat6l = value,
                    574 => self.dbat7u = value,
                    575 => self.dbat7l = value,
                    _ => unreachable!(),
                }
            }
            912 => self.gqr0 = value,
            913 => self.gqr1 = value,
            914 => self.gqr2 = value,
            915 => self.gqr3 = value,
            916 => self.gqr4 = value,
            917 => self.gqr5 = value,
            918 => self.gqr6 = value,
            919 => self.gqr7 = value,
            920 => self.hid2 = value,
            921 => self.wpar = value,
            922 => self.dmau = DmaUpper::from_raw(value),
            923 => self.dmal = DmaLower::from_raw(value),
            936 => self.ummcr0 = value,
            937 => self.upmc1 = value,
            938 => self.upmc2 = value,
            939 => self.usia = value,
            940 => self.ummcr1 = value,
            941 => self.upmc3 = value,
            942 => self.upmc4 = value,
            943 => self.usda = value,
            952 => self.mmcr0 = value,
            953 => self.pmc1 = value,
            954 => self.pmc2 = value,
            955 => self.sia = value,
            956 => self.mmcr1 = value,
            957 => self.pmc3 = value,
            958 => self.pmc4 = value,
            959 => self.sda = value,
            1008 => self.hid0 = value,
            1009 => self.hid1 = value,
            1010 => self.iabr = value,
            1011 => self.hid4 = value,
            1013 => self.dabr = value,
            1017 => self.l2cr = value,
            1019 => self.ictc = value,
            1020 => self.thrm1 = value,
            1021 => self.thrm2 = value,
            1022 => self.thrm3 = value,
            _ => panic!("unknown SPR {spr_num}"),
        }
    }
}
