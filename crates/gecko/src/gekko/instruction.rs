#[allow(non_snake_case)]
mod generated {
    chipi_macros::isa!("../../submodules/chipi-spec/gc-wii/gekko.chipi");
}

pub use generated::Gekko::*;

impl Instruction {
    #[inline(always)]
    pub fn disp(&self) -> i32 {
        self.d()
    }

    #[inline(always)]
    pub fn disp_psq(&self) -> i32 {
        self.dq()
    }

    // D-form PSQ fields (psq_l, psq_lu, psq_st, psq_stu)
    #[inline(always)]
    pub fn psq_w(&self) -> bool {
        self.wq() != 0
    }

    #[inline(always)]
    pub fn psq_i(&self) -> u8 {
        self.iq()
    }

    // X-form PSQ fields (psq_lx, psq_lux, psq_stx, psq_stux)
    #[inline(always)]
    pub fn psq_wx(&self) -> bool {
        self.w() != 0
    }

    #[inline(always)]
    pub fn psq_ix(&self) -> u8 {
        self.i()
    }

    // The SPR field in PowerPC instructions has a special encoding where
    // the two 5-bit halves are swapped. This method returns the decoded value
    #[inline(always)]
    pub fn spr_swapped(&self) -> u32 {
        let raw = self.spr() as u32;
        (raw >> 5) | ((raw & 0x1f) << 5)
    }
}
