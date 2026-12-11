pub mod condition;
pub mod cycles;
pub mod dec;
pub(crate) mod floating_point;
pub mod fpscr;
#[allow(dead_code, unused_variables, non_upper_case_globals, clippy::all)]
pub mod instruction;
pub mod interpreter;
pub mod irq;
#[cfg(feature = "jit")]
pub mod jit;
pub mod msr;
pub mod spr;
pub mod sr;

use crate::gekko::condition::ConditionRegister;

pub struct Lut<const SYSTEM: crate::system::SystemId>;

impl<const SYSTEM: crate::system::SystemId> Lut<SYSTEM> {
    pub const TABLE: &[instruction::Handler<crate::system::System<SYSTEM>>; instruction::OPCODE_COUNT] = crate::handler_table!(
        crate::gekko::instruction, instruction::Handler<crate::system::System<SYSTEM>>, SYSTEM, crate::gekko::interpreter;
        groups {
        branch { BX BCX BCLRX BCCTRX }
        alu { ORI ORIS ADDX ADDI ADDIS XORI XORIS ANDI_DOT ANDIS_DOT SUBFX NEGX ADDCX SUBFCX ADDEX SUBFEX ADDZEX SUBFZEX ADDMEX SUBFMEX MULLWX DIVWUX DIVWX MULHWUX MULHWX SUBFIC ADDIC ADDIC_DOT MULLI }
        rotate { RLWINMX RLWIMIX RLWNMX }
        msr { MTMSR MFMSR RFI }
        spr { MTSPR MFSPR }
        segment { MTSR MFSR }
        store_load { STW STWU STH STHU LWZ LWZU LBZ LBZU STB STBU LHZ LHZU LHA LHAU LMW STMW LWZX LBZX LHZX LHAX STWX STBX STHX LWZUX LBZUX LHZUX LHAUX STWUX STBUX STHUX LWBRX LHBRX STWBRX STHBRX }
        store_load_fp { LFD LFDU STFD STFDU LFS LFSU STFS STFSU LFSX LFSUX LFDX LFDUX STFSX STFSUX STFDX STFDUX STFIWX }
        store_load_psq { PSQ_L PSQ_LU PSQ_ST PSQ_STU PSQ_LX PSQ_LUX PSQ_STX PSQ_STUX }
        compare { CMP CMPI CMPLI CMPL }
        nop { ISYNC SYNC EIEIO DCBF DCBI DCBST DCBT DCBTST DCBA ICBI TLBIE TLBIA TLBSYNC TLBLD TLBLI }
        dcbz { DCBZ DCBZ_L }
        logical { ANDX ORX XORX NANDX NORX ANDCX ORCX EQVX SLWX SRWX SRAWX SRAWIX CNTLZWX EXTSHX EXTSBX }
        cr_ops { MTCRF MFCR CRXOR CROR CRAND CREQV CRNOR CRNAND CRANDC CRORC MCRF }
        fp_ops { MTFSFX MFFSX MTFSB0X MTFSB1X MTFSFIX MCRFS FMRX FNEGX FABSX FNABSX FRSPX FCTIWX FCTIWZX FCMPU FCMPO FADDX FSUBX FMULX FDIVX FMADDX FMSUBX FNMADDX FNMSUBX FADDSX FSUBSX FMULSX FDIVSX FMADDSX FMSUBSX FNMADDSX FNMSUBSX FSQRTSX FRESX FSQRTX FSELX FRSQRTEX }
        ps_ops { PS_CMPU0 PS_CMPO0 PS_CMPU1 PS_CMPO1 PS_RES PS_RSQRTE PS_NEG PS_MR PS_NABS PS_ABS PS_MERGE00 PS_MERGE01 PS_MERGE10 PS_MERGE11 PS_SUM0 PS_SUM1 PS_MULS0 PS_MULS1 PS_MADDS0 PS_MADDS1 PS_DIV PS_SUB PS_ADD PS_SEL PS_MUL PS_MSUB PS_MADD PS_NMSUB PS_NMADD }
        }
        singles {
        eciwx: ECIWX
        ecowx: ECOWX
        lswi: LSWI
        lswx: LSWX
        lwarx: LWARX
        mcrxr: MCRXR
        mfsrin: MFSRIN
        mftb: MFTB
        mtsrin: MTSRIN
        sc: SC
        stswi: STSWI
        stswx: STSWX
        stwcx_dot: STWCX_DOT
        tw: TW
        twi: TWI
        }
    );
}

pub const IPL_RESET_VECTOR: u32 = 0xFFF0_0100;

#[repr(C, align(16))]
#[derive(Clone, Copy)]
pub struct FprFile(pub [[f64; 2]; 32]);

#[derive(Clone, Copy)]
pub struct Gekko {
    pub gprs: [u32; 32],
    pub fprs: FprFile,
    pub pc: u32,
    pub cr: ConditionRegister,
    pub fpscr: fpscr::Fpscr,
    pub dec: dec::Decrementer,
    pub spr: spr::Spr,
    pub msr: msr::Msr,
    pub sr: [sr::Sr; 16], // Segment Registers
    // These are used during instruction execution to track the current
    // and next PC values. In essence, by writing to `next_pc`, instructions
    // can change the flow of execution (e.g. for branches and jumps).
    pub cia: u32, // Current Instruction Address
    pub nia: u32, // Next Instruction Address
    pub reserve_addr: u32,
    pub jit_exception: u32,
    pub gqr_load_ids: u64,
    pub gqr_store_ids: u64,
}

impl Gekko {
    /// Sentinel used by `lwarx` / `stwcx.`
    pub const NO_RESERVATION: u32 = 0xFF69_1337;

    pub fn new(initial_pc: u32) -> Self {
        let mut spr = spr::Spr::default();
        spr.dec = u32::MAX;

        Gekko {
            gprs: [0; 32],
            fprs: FprFile([[0.0, 1.0]; 32]),
            pc: initial_pc,
            cia: initial_pc,
            nia: initial_pc.wrapping_add(4),
            cr: ConditionRegister::zeroed(),
            dec: dec::Decrementer::default(),
            spr,
            msr: msr::Msr::default(),
            fpscr: fpscr::Fpscr::default(),
            sr: [sr::Sr::default(); 16],
            reserve_addr: Self::NO_RESERVATION,
            jit_exception: 0,
            gqr_load_ids: 0,
            gqr_store_ids: 0,
        }
    }

    #[inline(always)]
    pub fn read_gpr(&self, index: u8) -> u32 {
        debug_assert!(index < 32);
        unsafe { *self.gprs.get_unchecked(index as usize) }
    }

    #[inline(always)]
    pub fn write_gpr(&mut self, index: u8, value: u32) {
        debug_assert!(index < 32);
        unsafe { *self.gprs.get_unchecked_mut(index as usize) = value }
    }

    #[inline(always)]
    pub fn read_fpr(&self, index: u8) -> f64 {
        debug_assert!(index < 32);
        unsafe { self.fprs.0.get_unchecked(index as usize)[0] }
    }

    #[inline(always)]
    pub fn write_fpr(&mut self, index: u8, value: f64) {
        debug_assert!(index < 32);
        unsafe { self.fprs.0.get_unchecked_mut(index as usize)[0] = value }
    }

    #[inline(always)]
    pub fn read_ps1(&self, index: u8) -> f64 {
        debug_assert!(index < 32);
        unsafe { self.fprs.0.get_unchecked(index as usize)[1] }
    }

    #[inline(always)]
    pub fn write_ps1(&mut self, index: u8, value: f64) {
        debug_assert!(index < 32);
        unsafe { self.fprs.0.get_unchecked_mut(index as usize)[1] = value }
    }

    pub fn fpr_array(&self) -> [f64; 32] {
        core::array::from_fn(|i| self.fprs.0[i][0])
    }

    pub fn ps1_array(&self) -> [f64; 32] {
        core::array::from_fn(|i| self.fprs.0[i][1])
    }

    #[inline(always)]
    pub fn update_cr0(&mut self, val: u32) {
        let so = self.spr.xer.summary_overflow(); // SO is copied from XER[SO]
        self.cr.set_cr0(
            condition::ConditionField::zeroed()
                .with_lt((val as i32) < 0)
                .with_gt((val as i32) > 0)
                .with_eq(val == 0)
                .with_so(so),
        );
    }

    /// Update CR1 with FPSCR[0:3] (used by Rc=1 FP instructions)
    #[inline(always)]
    pub fn update_cr1(&mut self) {
        let cr1 = condition::ConditionField::from((self.fpscr.raw() >> 28) as u8);
        self.cr.set_field(1, cr1);
    }

    /// Recompute FPSCR[VX] and FPSCR[FEX] from the underlying bits.
    ///
    /// VX  = OR of all VXxxx bits.
    /// FEX = (VX & VE) | (OX & OE) | (UX & UE) | (ZX & ZE) | (XX & XE).
    #[inline(always)]
    pub fn recompute_fpscr_summary(&mut self) {
        let vx = self.fpscr.vxsnan()
            || self.fpscr.vxisi()
            || self.fpscr.vxidi()
            || self.fpscr.vxzdz()
            || self.fpscr.vximz()
            || self.fpscr.vxvc()
            || self.fpscr.vxsoft()
            || self.fpscr.vxsqrt()
            || self.fpscr.vxcvi();
        self.fpscr = self.fpscr.with_vx(vx);

        let fex = (self.fpscr.vx() && self.fpscr.ve())
            || (self.fpscr.ox() && self.fpscr.oe())
            || (self.fpscr.ux() && self.fpscr.ue())
            || (self.fpscr.zx() && self.fpscr.ze())
            || (self.fpscr.xx() && self.fpscr.xe());
        self.fpscr = self.fpscr.with_fex(fex);
    }

    /// Read GPR with the PowerPC "rA|0" convention: returns 0 when index is 0
    #[inline(always)]
    pub fn read_gpr_or_zero(&self, index: u8) -> u32 {
        debug_assert!(index < 32);
        if index == 0 {
            0
        } else {
            unsafe { *self.gprs.get_unchecked(index as usize) }
        }
    }
}

#[inline(always)]
pub fn dispatch<const SYSTEM: crate::system::SystemId>(
    ctx: &mut crate::system::System<SYSTEM>,
    instr: instruction::Instruction,
) {
    instruction::dispatch(Lut::<SYSTEM>::TABLE, ctx, instr);
}
