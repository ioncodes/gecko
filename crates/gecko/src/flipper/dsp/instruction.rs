#[allow(non_snake_case)]
mod generated {
    chipi_macros::isa!("../../submodules/chipi-spec/gc-wii/dsp.chipi");
}

pub use generated::GcDsp::*;

impl Instruction {
    #[inline(always)]
    pub fn from_words(w0: u16, w1: u16) -> Self {
        Self(((w0 as u32) << 16) | w1 as u32)
    }

    #[inline(always)]
    pub fn size(self) -> u16 {
        inst_len_bits(self.0) / 16
    }

    #[inline(always)]
    pub fn ext_opcode(&self) -> Option<u8> {
        let nibble = (self.0 >> 28) & 0xF;
        if nibble >= 3 {
            Some(if nibble == 3 { self.ext7() } else { self.ext8() })
        } else {
            None
        }
    }
}

#[derive(Clone, Copy)]
pub struct GcDspExt(pub u8);

#[rustfmt::skip]
impl GcDspExt {
    #[inline] pub fn d_2_2(&self) -> u8 { (self.0 >> 5) & 0x1 }
    #[inline] pub fn d_2_3(&self) -> u8 { (self.0 >> 4) & 0x3 }
    #[inline] pub fn d_2_4(&self) -> u8 { (self.0 >> 3) & 0x7 }
    #[inline] pub fn d_4_5(&self) -> u8 { (self.0 >> 2) & 0x3 }
    #[inline] pub fn d_6_7(&self) -> u8 { self.0 & 0x3 }
    #[inline] pub fn r_3_3(&self) -> u8 { (self.0 >> 4) & 0x1 }
    #[inline] pub fn r_6_7(&self) -> u8 { self.0 & 0x3 }
    #[inline] pub fn s_2_2(&self) -> u8 { (self.0 >> 5) & 0x1 }
    #[inline] pub fn s_3_4(&self) -> u8 { (self.0 >> 3) & 0x3 }
    #[inline] pub fn s_6_7(&self) -> u8 { self.0 & 0x3 }
    #[inline] pub fn s_7_7(&self) -> u8 { self.0 & 0x1 }
}

pub type ExtHandler<Ctx> = fn(&mut Ctx, GcDspExt);

pub mod ext_opcode {
    pub const DR: usize = 0;
    pub const IR: usize = 1;
    pub const NR: usize = 2;
    pub const S: usize = 3;
    pub const SN: usize = 4;
    pub const L: usize = 5;
    pub const LN: usize = 6;
    pub const LS: usize = 7;
    pub const SL: usize = 8;
    pub const LSN: usize = 9;
    pub const SLN: usize = 10;
    pub const LSM: usize = 11;
    pub const SLM: usize = 12;
    pub const LSNM: usize = 13;
    pub const SLNM: usize = 14;
    pub const LD_00: usize = 15;
    pub const LDN_01: usize = 16;
    pub const LDM_10: usize = 17;
    pub const LDNM_11: usize = 18;
    pub const LDAX: usize = 19;
    pub const LDAXN: usize = 20;
    pub const LDAXM: usize = 21;
    pub const LDAXNM: usize = 22;
}

#[macro_export]
macro_rules! ext_table {
    ($handler:ty, $system:ident, $($handlers:ident)::+) => {{
        use $crate::flipper::dsp::instruction::ext_opcode as op;
        let mut table = [$($handlers)::+::ext_nop::<$system> as $handler; 256];
        let mut ext = 0;
        while ext < 256 {
            let h = ext & 0x0F;
            table[ext] = match ext {
                0x00..=0x03 => $($handlers)::+::ext_nop::<$system>,
                0x04..=0x07 => $($handlers)::+::ext_addr::<{ op::DR }, $system>,
                0x08..=0x0B => $($handlers)::+::ext_addr::<{ op::IR }, $system>,
                0x0C..=0x0F => $($handlers)::+::ext_addr::<{ op::NR }, $system>,
                0x10..=0x1F => $($handlers)::+::ext_mv::<$system>,
                0x20..=0x3F if h & 0x4 == 0 => $($handlers)::+::ext_store::<{ op::S }, $system>,
                0x20..=0x3F => $($handlers)::+::ext_store::<{ op::SN }, $system>,
                0x40..=0x7F if h & 0x4 == 0 => $($handlers)::+::ext_load::<{ op::L }, $system>,
                0x40..=0x7F => $($handlers)::+::ext_load::<{ op::LN }, $system>,
                0x80..=0xBF => match h >> 1 {
                    0 => $($handlers)::+::ext_load_store::<{ op::LS }, $system>,
                    1 => $($handlers)::+::ext_load_store::<{ op::SL }, $system>,
                    2 => $($handlers)::+::ext_load_store::<{ op::LSN }, $system>,
                    3 => $($handlers)::+::ext_load_store::<{ op::SLN }, $system>,
                    4 => $($handlers)::+::ext_load_store::<{ op::LSM }, $system>,
                    5 => $($handlers)::+::ext_load_store::<{ op::SLM }, $system>,
                    6 => $($handlers)::+::ext_load_store::<{ op::LSNM }, $system>,
                    _ => $($handlers)::+::ext_load_store::<{ op::SLNM }, $system>,
                },
                _ => match (h >> 2, h & 0x3 == 0x3) {
                    (0, false) => $($handlers)::+::ext_ld::<{ op::LD_00 }, $system>,
                    (1, false) => $($handlers)::+::ext_ld::<{ op::LDN_01 }, $system>,
                    (2, false) => $($handlers)::+::ext_ld::<{ op::LDM_10 }, $system>,
                    (_, false) => $($handlers)::+::ext_ld::<{ op::LDNM_11 }, $system>,
                    (0, true) => $($handlers)::+::ext_ldax::<{ op::LDAX }, $system>,
                    (1, true) => $($handlers)::+::ext_ldax::<{ op::LDAXN }, $system>,
                    (2, true) => $($handlers)::+::ext_ldax::<{ op::LDAXM }, $system>,
                    (_, true) => $($handlers)::+::ext_ldax::<{ op::LDAXNM }, $system>,
                },
            };
            ext += 1;
        }
        &{ table }
    }};
}
