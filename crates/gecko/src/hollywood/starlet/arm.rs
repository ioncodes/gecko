mod bus;
mod cp15;
pub mod decoder;
pub mod interpreter;
#[cfg(all(feature = "jit", any(target_arch = "x86_64", target_arch = "aarch64")))]
pub mod jit;
mod mmu;
mod operand;
mod pipeline;
mod semihosting;
mod shift;

use std::fmt;
use std::ops::RangeInclusive;

pub use bus::Bus;
pub use pipeline::Pipeline;

pub(super) const UNDEFINED_VECTOR: u32 = 0x04;
pub(super) const SOFTWARE_INTERRUPT_VECTOR: u32 = 0x08;
pub(super) const DATA_ABORT_VECTOR: u32 = 0x10;
pub(super) const DATA_ABORT_RETURN_OFFSET: u32 = 8;
pub(super) const IRQ_VECTOR: u32 = 0x18;

pub struct Cpu {
    cp15: cp15::Cp15,
    pub registers: [u32; 16],
    pub cpsr: Psr,
    pub spsr: [Psr; 5],
    pub banks: [[u32; 16]; 5],
    pub user_bank: [u32; 16],
    pub pipeline: Pipeline,
    waiting_for_interrupt: bool,
    irq_pending: bool,
}

impl Cpu {
    pub fn new() -> Self {
        Self {
            cp15: cp15::Cp15::new(),
            pipeline: Pipeline::default(),
            waiting_for_interrupt: false,
            irq_pending: false,
            registers: [0; 16],
            cpsr: Psr::default(),
            spsr: [Psr::zeroed(); 5],
            banks: [[0; 16]; 5],
            user_bank: [0; 16],
        }
    }

    #[inline]
    pub fn step(&mut self, mmio: &mut impl Bus) {
        if self.waiting_for_interrupt {
            return;
        }

        let instruction = self.fetch_instruction(mmio);
        if let Some((addr, instruction)) = self.pipeline.advance(self.pc(), instruction) {
            self.execute(mmio, addr, instruction);
        }

        if !self.pipeline.is_empty() {
            self.registers[15] = self.registers[15].wrapping_add(self.instruction_width());
        }
    }

    #[cold]
    #[inline(never)]
    pub fn take_irq(&mut self) {
        let next_address = self.next_address();
        self.enter_exception(Mode::Irq, IRQ_VECTOR, next_address.wrapping_add(4));
    }

    pub(crate) fn fill_pipeline(&mut self, bus: &mut impl Bus) {
        while self.pipeline.pending()[0].is_none() {
            let instruction = self.fetch_instruction(bus);
            self.pipeline.advance(self.pc(), instruction);
            self.registers[15] = self.registers[15].wrapping_add(self.instruction_width());
        }
    }

    pub(crate) fn next_address(&self) -> u32 {
        let [decode, fetch] = self.pipeline.pending();
        decode.or(fetch).map_or(self.pc(), |(address, _)| address)
    }

    pub(crate) fn update_irq(&mut self, pending: bool) {
        self.irq_pending = pending;
        if !pending {
            return;
        }

        self.waiting_for_interrupt = false;
        if !self.cpsr.i() {
            self.take_irq();
        }
    }

    pub(crate) fn flush_pipeline(&mut self) {
        self.pipeline.flush();
    }

    #[inline]
    pub(crate) fn fetch_instruction(&mut self, mmio: &mut impl Bus) -> u32 {
        let address = self.translate(mmio, self.pc());
        if self.is_thumb() {
            u32::from(mmio.fetch16(address & !0b1))
        } else {
            mmio.fetch32(address & !0b11)
        }
    }

    #[inline]
    pub fn pc(&self) -> u32 {
        self.registers[15]
    }

    #[inline]
    pub fn set_pc(&mut self, value: u32) {
        self.flush_pipeline();
        self.registers[15] = value & if self.is_thumb() { !0b1 } else { !0b11 };
    }

    pub(crate) fn sp(&self) -> u32 {
        self.registers[13]
    }

    pub(crate) fn set_sp(&mut self, value: u32) {
        self.registers[13] = value;
    }

    pub(crate) fn lr(&self) -> u32 {
        self.registers[14]
    }

    pub(crate) fn set_lr(&mut self, value: u32) {
        self.registers[14] = value;
    }

    #[inline]
    pub(crate) fn set_register(&mut self, index: usize, value: u32) {
        if index == 15 {
            self.set_pc(value);
        } else {
            self.registers[index] = value;
        }
    }

    #[inline]
    pub fn is_thumb(&self) -> bool {
        self.cpsr.t()
    }

    #[inline]
    pub(crate) fn instruction_width(&self) -> u32 {
        if self.is_thumb() { 2 } else { 4 }
    }

    pub(crate) fn get_current_spsr(&self) -> Psr {
        self.cpsr
            .mode()
            .index()
            .map(|index| self.spsr[index])
            .expect("something is fucked")
    }

    pub(crate) fn semihosting(&mut self, bus: &mut impl Bus) -> bool {
        let [operation, parameter] = [self.registers[0], self.registers[1]];
        let output = semihosting::output(operation, parameter, |address| {
            let address = self.translate(bus, address);
            bus.read8(address)
        });
        let Some(result) = output.and_then(|bytes| bus.semihosting_write(&bytes)) else {
            return false;
        };

        self.registers[0] = result;
        true
    }

    pub(crate) fn branch_exchange(&mut self, target: u32) {
        self.cpsr.set_t(target & 1 != 0);
        self.set_pc(target);
    }

    pub(crate) fn enter_exception(&mut self, mode: Mode, vector: u32, return_address: u32) {
        let saved_cpsr = self.cpsr;
        self.switch_mode(mode);
        self.spsr[mode.index().expect("exception modes have an SPSR")] = saved_cpsr;
        self.set_lr(return_address);

        self.cpsr.set_mode(mode);
        self.cpsr.set_t(false);
        self.cpsr.set_i(true);
        self.set_pc(self.cp15.vector_base() | vector);
    }

    // SPSR_<current mode> -> CPSR
    pub(crate) fn restore_cpsr(&mut self) {
        let spsr = self.get_current_spsr();
        self.switch_mode(spsr.mode());
        self.cpsr = spsr;
    }

    pub(crate) fn switch_mode(&mut self, new: Mode) {
        let old = self.cpsr.mode();

        // registers -> banks[old], user_bank -> registers
        if let Some(index) = old.index()
            && let Some(range) = old.bank_register_range()
        {
            for i in range {
                self.banks[index][i] = self.registers[i];
                self.registers[i] = self.user_bank[i];
            }
        }

        // registers -> user_bank, banks[new] -> registers
        if let Some(index) = new.index()
            && let Some(range) = new.bank_register_range()
        {
            for i in range {
                self.user_bank[i] = self.registers[i];
                self.registers[i] = self.banks[index][i];
            }
        }
    }
}

impl fmt::Display for Cpu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, value) in self.registers.iter().enumerate() {
            let separator = if i % 4 == 3 { "\n" } else { "  " };
            write!(f, "{:>3} {value:08X}{separator}", format!("r{i}"))?;
        }

        let cpsr = self.cpsr;
        let flag = |set: bool, name: char| if set { name } else { '-' };
        write!(
            f,
            "cpsr {:08X} {}{}{}{} {}{} {} {}",
            cpsr.raw(),
            flag(cpsr.n(), 'N'),
            flag(cpsr.z(), 'Z'),
            flag(cpsr.c(), 'C'),
            flag(cpsr.v(), 'V'),
            flag(cpsr.i(), 'I'),
            flag(cpsr.f(), 'F'),
            if cpsr.t() { "Thumb" } else { "ARM" },
            cpsr.mode().name()
        )
    }
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

#[chapa::bitenum]
#[derive(Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    #[fallback]
    User = 0b10000,
    Fiq = 0b10001,
    Irq = 0b10010,
    Supervisor = 0b10011,
    Abort = 0b10111,
    Undefined = 0b11011,
    System = 0b11111,
}

impl Mode {
    pub fn is_valid(bits: u32) -> bool {
        matches!(bits & 0x1F, 0x10 | 0x11 | 0x12 | 0x13 | 0x17 | 0x1B | 0x1F)
    }

    pub fn name(&self) -> &'static str {
        match self {
            Mode::User => "User",
            Mode::Fiq => "FIQ",
            Mode::Irq => "IRQ",
            Mode::Supervisor => "Supervisor",
            Mode::Abort => "Abort",
            Mode::Undefined => "Undefined",
            Mode::System => "System",
        }
    }

    pub fn index(&self) -> Option<usize> {
        match self {
            Mode::Fiq => Some(0),
            Mode::Irq => Some(1),
            Mode::Supervisor => Some(2),
            Mode::Abort => Some(3),
            Mode::Undefined => Some(4),
            _ => None,
        }
    }

    pub fn bank_register_range(&self) -> Option<RangeInclusive<usize>> {
        match self {
            Mode::Fiq => Some(8..=14),
            Mode::Irq | Mode::Supervisor | Mode::Abort | Mode::Undefined => Some(13..=14),
            _ => None,
        }
    }

    pub fn is_banked(&self, index: usize) -> bool {
        self.bank_register_range().is_some_and(|range| range.contains(&index))
    }
}

#[chapa::bitfield(u32, order = lsb0)]
pub struct Psr {
    #[bits(31, alias = "n")]
    pub negative: bool,
    #[bits(30, alias = "z")]
    pub zero: bool,
    #[bits(29, alias = "c")]
    pub carry: bool,
    #[bits(28, alias = "v")]
    pub overflow: bool,

    #[bits(7, alias = "i")]
    pub irq_disable: bool,
    #[bits(6, alias = "f")]
    pub fiq_disable: bool,
    #[bits(5, alias = "t")]
    pub state: bool,
    #[bits(0..=4, alias = "m", default = Mode::Supervisor)]
    pub mode: Mode,
}
