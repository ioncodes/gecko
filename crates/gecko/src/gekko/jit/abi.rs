use core::mem::offset_of;

use crate::flipper::pi::ProcessorInterface;
use crate::gekko::condition::ConditionRegister;
use crate::gekko::msr::Msr;
use crate::gekko::spr::{Spr, Xer};
use crate::gekko::{FprFile, Gekko};
use crate::mmio::Mmio;
use crate::scheduler::Scheduler;
use crate::system::{System, SystemId};

const ALIASING_WINDOW: usize = 4096;

pub const fn assert_state_window<const SYSTEM: SystemId>() {
    let ends = [
        gekko_offset::<SYSTEM>() + size_of::<Gekko>(),
        cycles_offset::<SYSTEM>() + size_of::<u64>(),
        next_deadline_offset::<SYSTEM>() + size_of::<u64>(),
        timebase_offset_offset::<SYSTEM>() + size_of::<i64>(),
        pi_intsr_offset::<SYSTEM>() + size_of::<u32>(),
        pi_intmr_offset::<SYSTEM>() + size_of::<u32>(),
        fastmem_lut_ptr_offset::<SYSTEM>() + size_of::<usize>(),
        code_refcount_ptr_offset::<SYSTEM>() + size_of::<usize>(),
        jit_dirty_offset::<SYSTEM>() + size_of::<u8>(),
    ];
    let mut index = 0;

    while index < ends.len() {
        assert!(
            ends[index] <= ALIASING_WINDOW,
            "Gekko JIT state must stay within the first 4 KiB of System to avoid 4K aliasing"
        );
        index += 1;
    }
}

const _: () = {
    if core::mem::size_of::<ConditionRegister>() != 4 {
        panic!("ConditionRegister is no longer 4 bytes; JIT CR access needs to be revisited");
    }
    if core::mem::align_of::<ConditionRegister>() != 4 {
        panic!("ConditionRegister alignment changed; JIT CR access needs to be revisited");
    }
    if core::mem::size_of::<Xer>() != 4 {
        panic!("Xer is no longer 4 bytes; JIT XER access needs to be revisited");
    }
    if core::mem::size_of::<Msr>() != 4 {
        panic!("Msr is no longer 4 bytes; JIT MSR access needs to be revisited");
    }
    if core::mem::size_of::<FprFile>() != 32 * 16 {
        panic!("FprFile is no longer 32 16-byte pairs; JIT FPR stride needs to be revisited");
    }
    if core::mem::align_of::<FprFile>() != 16 {
        panic!("FprFile alignment changed; JIT FPR access needs to be revisited");
    }
};

#[inline(always)]
pub const fn gekko_offset<const SYSTEM: SystemId>() -> usize {
    offset_of!(System<SYSTEM>, gekko)
}

#[inline(always)]
pub const fn scheduler_offset<const SYSTEM: SystemId>() -> usize {
    offset_of!(System<SYSTEM>, scheduler)
}

#[inline(always)]
pub const fn pc_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, pc)
}

#[inline(always)]
pub const fn cia_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, cia)
}

#[inline(always)]
pub const fn nia_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, nia)
}

#[inline(always)]
pub const fn gpr_base_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, gprs)
}

#[inline(always)]
pub const fn fpr_base_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, fprs)
}

#[inline(always)]
pub const fn pi_intsr_offset<const SYSTEM: SystemId>() -> usize {
    offset_of!(System<SYSTEM>, pi) + offset_of!(ProcessorInterface, intsr)
}

#[inline(always)]
pub const fn pi_intmr_offset<const SYSTEM: SystemId>() -> usize {
    offset_of!(System<SYSTEM>, pi) + offset_of!(ProcessorInterface, intmr)
}

#[inline(always)]
pub const fn dec_interrupt_pending_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, dec) + crate::gekko::dec::interrupt_pending_offset()
}

#[inline(always)]
pub const fn dec_start_cycle_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, dec) + crate::gekko::dec::start_cycle_offset()
}

#[inline(always)]
pub const fn dec_start_value_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, dec) + crate::gekko::dec::start_value_offset()
}

#[inline(always)]
pub const fn cycles_offset<const SYSTEM: SystemId>() -> usize {
    scheduler_offset::<SYSTEM>() + offset_of!(Scheduler<SYSTEM>, cycles)
}

#[inline(always)]
pub const fn next_deadline_offset<const SYSTEM: SystemId>() -> usize {
    scheduler_offset::<SYSTEM>() + offset_of!(Scheduler<SYSTEM>, next_deadline)
}

#[inline(always)]
pub const fn cr_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, cr)
}

#[inline(always)]
pub const fn xer_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, spr) + offset_of!(Spr, xer)
}

#[inline(always)]
pub const fn fpscr_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, fpscr)
}

#[inline(always)]
pub const fn fastmem_lut_ptr_offset<const SYSTEM: SystemId>() -> usize {
    offset_of!(System<SYSTEM>, mmio) + offset_of!(Mmio<SYSTEM>, fastmem_lut_ptr)
}

#[inline(always)]
pub const fn code_refcount_ptr_offset<const SYSTEM: SystemId>() -> usize {
    offset_of!(System<SYSTEM>, mmio) + offset_of!(Mmio<SYSTEM>, code_refcount_ptr)
}

#[inline(always)]
pub const fn memory_write_generation_offset<const SYSTEM: SystemId>() -> usize {
    offset_of!(System<SYSTEM>, mmio) + offset_of!(Mmio<SYSTEM>, memory_write_generation)
}

#[inline(always)]
pub const fn jit_dirty_offset<const SYSTEM: SystemId>() -> usize {
    offset_of!(System<SYSTEM>, mmio) + offset_of!(Mmio<SYSTEM>, jit_dirty)
}

#[inline(always)]
pub const fn lr_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, spr) + offset_of!(Spr, lr)
}

#[inline(always)]
pub const fn ctr_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, spr) + offset_of!(Spr, ctr)
}

#[inline(always)]
pub const fn msr_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, msr)
}

#[inline(always)]
pub const fn timebase_offset_offset<const SYSTEM: SystemId>() -> usize {
    scheduler_offset::<SYSTEM>() + offset_of!(Scheduler<SYSTEM>, timebase_offset)
}

#[inline(always)]
pub const fn reserve_addr_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, reserve_addr)
}

#[inline(always)]
pub const fn jit_exception_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, jit_exception)
}

#[inline(always)]
pub const fn gqr_load_ids_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, gqr_load_ids)
}

#[inline(always)]
pub const fn gqr_store_ids_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, gqr_store_ids)
}

#[inline(always)]
pub const fn sr_base_offset<const SYSTEM: SystemId>() -> usize {
    gekko_offset::<SYSTEM>() + offset_of!(Gekko, sr)
}

#[inline(always)]
pub fn spr_field_offset<const SYSTEM: SystemId>(spr_num: u16) -> Option<usize> {
    let spr_off = gekko_offset::<SYSTEM>() + offset_of!(Gekko, spr);
    let inner = match spr_num {
        1 => offset_of!(Spr, xer),
        8 => offset_of!(Spr, lr),
        9 => offset_of!(Spr, ctr),
        18 => offset_of!(Spr, dsisr),
        19 => offset_of!(Spr, dar),
        22 => offset_of!(Spr, dec),
        25 => offset_of!(Spr, sdr1),
        26 => offset_of!(Spr, srr0),
        27 => offset_of!(Spr, srr1),
        272 => offset_of!(Spr, sprg0),
        273 => offset_of!(Spr, sprg1),
        274 => offset_of!(Spr, sprg2),
        275 => offset_of!(Spr, sprg3),
        282 => offset_of!(Spr, ear),
        287 => offset_of!(Spr, pvr),
        528 => offset_of!(Spr, ibat0u),
        529 => offset_of!(Spr, ibat0l),
        530 => offset_of!(Spr, ibat1u),
        531 => offset_of!(Spr, ibat1l),
        532 => offset_of!(Spr, ibat2u),
        533 => offset_of!(Spr, ibat2l),
        534 => offset_of!(Spr, ibat3u),
        535 => offset_of!(Spr, ibat3l),
        536 => offset_of!(Spr, dbat0u),
        537 => offset_of!(Spr, dbat0l),
        538 => offset_of!(Spr, dbat1u),
        539 => offset_of!(Spr, dbat1l),
        540 => offset_of!(Spr, dbat2u),
        541 => offset_of!(Spr, dbat2l),
        542 => offset_of!(Spr, dbat3u),
        543 => offset_of!(Spr, dbat3l),

        560 => offset_of!(Spr, ibat4u),
        561 => offset_of!(Spr, ibat4l),
        562 => offset_of!(Spr, ibat5u),
        563 => offset_of!(Spr, ibat5l),
        564 => offset_of!(Spr, ibat6u),
        565 => offset_of!(Spr, ibat6l),
        566 => offset_of!(Spr, ibat7u),
        567 => offset_of!(Spr, ibat7l),
        568 => offset_of!(Spr, dbat4u),
        569 => offset_of!(Spr, dbat4l),
        570 => offset_of!(Spr, dbat5u),
        571 => offset_of!(Spr, dbat5l),
        572 => offset_of!(Spr, dbat6u),
        573 => offset_of!(Spr, dbat6l),
        574 => offset_of!(Spr, dbat7u),
        575 => offset_of!(Spr, dbat7l),
        912 => offset_of!(Spr, gqr0),
        913 => offset_of!(Spr, gqr1),
        914 => offset_of!(Spr, gqr2),
        915 => offset_of!(Spr, gqr3),
        916 => offset_of!(Spr, gqr4),
        917 => offset_of!(Spr, gqr5),
        918 => offset_of!(Spr, gqr6),
        919 => offset_of!(Spr, gqr7),
        920 => offset_of!(Spr, hid2),
        921 => offset_of!(Spr, wpar),
        922 => offset_of!(Spr, dmau),
        923 => offset_of!(Spr, dmal),
        936 => offset_of!(Spr, ummcr0),
        937 => offset_of!(Spr, upmc1),
        938 => offset_of!(Spr, upmc2),
        939 => offset_of!(Spr, usia),
        940 => offset_of!(Spr, ummcr1),
        941 => offset_of!(Spr, upmc3),
        942 => offset_of!(Spr, upmc4),
        943 => offset_of!(Spr, usda),
        952 => offset_of!(Spr, mmcr0),
        953 => offset_of!(Spr, pmc1),
        954 => offset_of!(Spr, pmc2),
        955 => offset_of!(Spr, sia),
        956 => offset_of!(Spr, mmcr1),
        957 => offset_of!(Spr, pmc3),
        958 => offset_of!(Spr, pmc4),
        959 => offset_of!(Spr, sda),
        1008 => offset_of!(Spr, hid0),
        1009 => offset_of!(Spr, hid1),
        1010 => offset_of!(Spr, iabr),
        1011 => offset_of!(Spr, hid4),
        1013 => offset_of!(Spr, dabr),
        1017 => offset_of!(Spr, l2cr),
        1019 => offset_of!(Spr, ictc),
        1020 => offset_of!(Spr, thrm1),
        1021 => offset_of!(Spr, thrm2),
        1022 => offset_of!(Spr, thrm3),
        _ => return None,
    };
    Some(spr_off + inner)
}
