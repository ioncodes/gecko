use super::decoder::arm;
use super::mmu::TranslationCache;
use super::{Cpu, Mode};

const WAIT_FOR_INTERRUPT: (u8, u8, u8, u8) = (0, 7, 0, 4);
const SYSTEM_COPROCESSOR: u8 = 15;
const CACHE_OPERATIONS: u8 = 7;
pub(super) const CACHE_CLEAN: u32 = 1 << 30;

const FAULT_STATUS_MASK: u32 = 0xFF;

#[repr(u32)]
#[derive(Copy, Clone, Debug)]
pub(super) enum FaultStatus {
    Alignment = 1,
    SectionTranslation = 5,
    PageTranslation = 7,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
pub(super) struct Control {
    #[bits(0)]
    pub mmu: bool,

    #[bits(1)]
    pub alignment_check: bool,

    #[bits(2)]
    pub data_cache: bool,

    #[bits(12)]
    pub instruction_cache: bool,

    #[bits(13)]
    pub high_vectors: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
pub(super) struct TranslationTableBase {
    #[bits(14..=31)]
    pub table: u32,
}

pub(super) struct Cp15 {
    pub(super) control: Control,
    pub(super) translation_table_base: TranslationTableBase,
    pub(super) translations: TranslationCache,
    data_fault_status: u32,
    instruction_fault_status: u32,
    fault_address: u32,
    domain_access_control: u32,
}

impl Cp15 {
    pub(super) fn new() -> Self {
        Self {
            control: Control::from_raw(0x0005_2078 | (1 << 7)),
            translation_table_base: TranslationTableBase::zeroed(),
            translations: TranslationCache::new(),
            data_fault_status: 0,
            instruction_fault_status: 0,
            fault_address: 0,
            domain_access_control: 0,
        }
    }

    pub(super) fn vector_base(&self) -> u32 {
        if self.control.high_vectors() { 0xFFFF_0000 } else { 0 }
    }

    pub(super) fn misaligned(&self, address: u32, width: u32) -> bool {
        self.control.alignment_check() && address & (width - 1) != 0
    }

    pub(super) fn data_fault(&mut self, status: FaultStatus, address: u32) {
        self.data_fault_status = status as u32;
        self.fault_address = address;
    }

    pub(super) fn read(&self, opc1: u8, crn: u8, crm: u8, opc2: u8) -> Option<u32> {
        match (opc1, crn, crm, opc2) {
            (0, 1, 0, 0) => Some(self.control.raw()),
            (0, 2, 0, 0) => Some(self.translation_table_base.raw()),
            (0, 3, 0, 0) => Some(self.domain_access_control),
            (0, 5, 0, 0) => Some(self.data_fault_status),
            (0, 5, 0, 1) => Some(self.instruction_fault_status),
            (0, 6, 0, 0) => Some(self.fault_address),
            (0, 7, 10 | 14, 3) => Some(CACHE_CLEAN),
            _ => None,
        }
    }

    pub(super) fn write(&mut self, opc1: u8, crn: u8, crm: u8, opc2: u8, value: u32) -> bool {
        match (opc1, crn, crm, opc2) {
            (0, 1, 0, 0) => {
                let writable = Control::zeroed()
                    .with_mmu(true)
                    .with_alignment_check(true)
                    .with_data_cache(true)
                    .with_instruction_cache(true)
                    .with_high_vectors(true);

                assert_eq!(
                    (value ^ self.control.raw()) & !writable.raw(),
                    0,
                    "unsupported CP15 control change: {:#010X} -> {value:#010X}",
                    self.control.raw()
                );
                self.control = Control::from_raw(value);
                self.translations.clear();
            }
            (0, 2, 0, 0) => {
                self.translation_table_base = TranslationTableBase::from_raw(value);
                self.translations.clear();
            }
            (0, 3, 0, 0) => self.domain_access_control = value,
            (0, 5, 0, 0) => self.data_fault_status = value & FAULT_STATUS_MASK,
            (0, 5, 0, 1) => self.instruction_fault_status = value & FAULT_STATUS_MASK,
            (0, 6, 0, 0) => self.fault_address = value,
            (0, 7, 5 | 6 | 7, 0) | (0, 7, 6 | 10 | 14, 1) | (0, 7, 10, 4) => {}
            (0, 8, 5 | 6 | 7, 0 | 1) => self.translations.clear(),
            _ => return false,
        }

        true
    }
}

pub(super) fn accessible(instruction: arm::Instruction, mode: Mode) -> bool {
    mode != Mode::User && instruction.coproc() == SYSTEM_COPROCESSOR
}

pub(super) fn invalidates_instruction_cache(instruction: arm::Instruction) -> bool {
    instruction.mnemonic() == arm::Mnemonic::Mcr
        && instruction.crn() == CACHE_OPERATIONS
        && matches!(instruction.crm(), 5 | 7)
}

#[cfg(feature = "jit")]
pub(super) fn data_cache_operation(instruction: arm::Instruction, mode: Mode) -> bool {
    accessible(instruction, mode)
        && instruction.opc1() == 0
        && instruction.crn() == CACHE_OPERATIONS
        && matches!(
            (instruction.crm(), instruction.opc2()),
            (6, 0 | 1) | (10, 1 | 4) | (14, 1)
        )
}

#[cfg(feature = "jit")]
pub(super) fn cache_test(instruction: arm::Instruction, mode: Mode) -> bool {
    instruction.mnemonic() == arm::Mnemonic::Mrc
        && accessible(instruction, mode)
        && matches!(
            (
                instruction.opc1(),
                instruction.crn(),
                instruction.crm(),
                instruction.opc2()
            ),
            (0, CACHE_OPERATIONS, 10 | 14, 3)
        )
}

impl Cpu {
    pub(super) fn write_coprocessor(&mut self, instruction: arm::Instruction, value: u32, address: u32) {
        let register @ (opc1, crn, crm, opc2) = (
            instruction.opc1(),
            instruction.crn(),
            instruction.crm(),
            instruction.opc2(),
        );

        if register == WAIT_FOR_INTERRUPT {
            self.waiting_for_interrupt = true;
            return;
        }

        assert!(
            self.cp15.write(opc1, crn, crm, opc2, value),
            "unsupported CP15 write {:#010X} at {address:#010X}",
            instruction.0
        );
    }

    pub(super) fn read_coprocessor(&self, instruction: arm::Instruction, address: u32) -> u32 {
        self.cp15
            .read(
                instruction.opc1(),
                instruction.crn(),
                instruction.crm(),
                instruction.opc2(),
            )
            .unwrap_or_else(|| panic!("unsupported CP15 read {:#010X} at {address:#010X}", instruction.0))
    }
}
