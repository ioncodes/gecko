use std::collections::BTreeMap;

use super::aes::Aes;
use super::internal_memory::{InternalMemory, LOW_WINDOW_BASE, LOW_WINDOW_END, Mapping};
use super::memory_controller::{self, MemoryController};
use super::modules::{DiscInterface, Ehci, SdCard, Sdio, Usb};
use super::nand::Nand;
use super::regs::{
    AES_BASE, AES_END, ArmInterrupts, Boot0, DI_COVER, DI_STATUS, DI_TRANSFER_END, DI_TRANSFER_START, DiFlags,
    EHCI_BASE, EHCI_END, EXI_BOOT_BASE, EXI_BOOT_END, EXI_BOOT_SIZE, EfuseAddr, ExiControl, Gpio1In, Gpio1Out,
    HW_AHBPROT, HW_ALARM, HW_ARMIRQFLAG, HW_ARMIRQMASK, HW_BASE, HW_BOOT0, HW_DIFLAGS, HW_EFUSEADDR, HW_EFUSEDATA,
    HW_END, HW_EXICTRL, HW_GPIO1BINTFLAG, HW_GPIO1IN, HW_GPIO1INTFLAG, HW_GPIO1OUT, HW_IPC_ARMCTRL, HW_IPC_ARMMSG,
    HW_IPC_PPCCTRL, HW_IPC_PPCMSG, HW_PLLSYS, HW_PLLSYSEXT, HW_PPCIRQFLAG, HW_PPCIRQMASK, HW_RESETS, HW_SIZE,
    HW_SPARE0, HW_SRNPROT, HW_TIMER, HW_USB_RESET, HW_VERSION, NAND_BASE, NAND_END, Resets, SD_CARD_BASE, SD_CARD_END,
    SDIO_BASE, SDIO_END, SHA_BASE, SHA_END, Spare0, SramProtection, USB_RESET_ALL, USB0_BASE, USB0_END, USB1_BASE,
    USB1_END,
};
use super::scheduler::{Event, Scheduler};
use super::seeprom::Seeprom;
use super::sha::Sha;
use crate::flipper::exi::ExternalInterface;
use crate::hollywood::ipc::Ipc;
use crate::hollywood::irq::Irq;
use crate::hollywood::regs::{ArmCtrl, ArmMsg, Cause, Mask, PpcCtrl, PpcMsg};
use crate::hollywood::starlet::arm;
use crate::mmio::Mmio;
use crate::mmio::constants::{
    EXI_ALIAS_BASE, EXI_ALIAS_END, MEM2_BASE, MEM2_END, RAM_BASE as MEM1_BASE, RAM_END as MEM1_END,
};
use crate::mmio::traits::read_be_subword;
use crate::system::SystemId;

const TIMER_DIVIDER: u64 = 128;
const TIMER_PERIOD: u64 = 1 << u32::BITS;

pub(super) struct Hardware {
    boot_code: [u8; EXI_BOOT_SIZE],
    pub(super) broadway_boot: Option<[u8; EXI_BOOT_SIZE]>,
    pub(super) internal_memory: InternalMemory,
    otp: [u32; 32],
    seeprom: Seeprom,
    unhandled_registers: BTreeMap<u32, u32>,

    regs: Box<[u32; HW_SIZE as usize / 4]>,
    interrupt_status: ArmInterrupts,
    pub(super) nand: Nand,
    aes: Aes,
    sha: Sha,
    memory_controller: MemoryController,
    usb: [Usb; 2],
    pub(super) ehci: Ehci,
    pub(super) usb_reset_pending: bool,
    pub(super) sdio: Sdio,
    pub(super) sd_card: SdCard,
    pub(super) disc_interface: DiscInterface,

    scheduler: Scheduler,
    previous_debug: u8,
    console: String,
}

impl Hardware {
    pub(super) fn new(boot_rom: Vec<u8>, otp: &[u8; 128], seeprom: Seeprom, nand: Nand) -> Self {
        let (otp_words, _) = otp.as_chunks();

        let mut hardware = Self {
            boot_code: [0; EXI_BOOT_SIZE],
            broadway_boot: None,
            internal_memory: InternalMemory::new(boot_rom),
            otp: std::array::from_fn(|i| u32::from_be_bytes(otp_words[i])),
            seeprom,
            unhandled_registers: BTreeMap::new(),

            regs: Box::new([0; HW_SIZE as usize / 4]),
            interrupt_status: ArmInterrupts::zeroed(),
            nand,
            aes: Aes::new(),
            sha: Sha::new(),
            memory_controller: MemoryController::default(),
            usb: Default::default(),
            ehci: Ehci::default(),
            usb_reset_pending: false,
            sdio: Sdio::default(),
            sd_card: SdCard::default(),
            disc_interface: DiscInterface::default(),

            scheduler: Scheduler::default(),
            previous_debug: 0,
            console: String::new(),
        };

        hardware.regs[HW_AHBPROT as usize / 4] = u32::MAX;
        hardware.regs[HW_PLLSYS as usize / 4] = 0x0040_11C0;
        hardware.regs[HW_PLLSYSEXT as usize / 4] = 0x1800_0018;
        hardware.regs[HW_VERSION as usize / 4] = 0x0000_0011;
        hardware.schedule_alarm(0);
        hardware.scheduler.schedule_in(0, Event::Beacon);
        hardware.scheduler.schedule_in(0, Event::NetworkPoll);

        hardware
    }

    #[inline(always)]
    pub(super) fn advance(&mut self, mut steps: u64) {
        while steps != 0 {
            let chunk = steps.min(self.scheduler.steps_until_next().max(1));

            self.scheduler.advance(chunk);
            steps -= chunk;

            if self.sd_card.irq_pending() {
                self.interrupt_status.set_sd_card(true);
            }

            if self.scheduler.due() {
                self.dispatch_events();
            }
        }
    }

    #[inline(never)]
    fn dispatch_events(&mut self) {
        while let Some(event) = self.scheduler.poll() {
            match event {
                Event::TimerAlarm => {
                    self.interrupt_status.set_timer(true);
                    self.schedule_alarm(self.reg(HW_ALARM));
                }
                Event::NandCompletion => {
                    if self.nand.complete() {
                        self.interrupt_status.set_nand(true);
                    }
                }
                Event::Beacon => {
                    self.sdio.beacon(&mut self.scheduler);
                    self.update_sdio_interrupt();
                }
                Event::NetworkPoll => {
                    self.sdio.poll_network(&mut self.scheduler);
                    self.update_sdio_interrupt();
                }
            }
        }
    }

    fn timer(&self) -> u32 {
        (self.scheduler.now() / TIMER_DIVIDER) as u32
    }

    fn schedule_alarm(&mut self, alarm: u32) {
        let ticks = match alarm.wrapping_sub(self.timer()) {
            0 => TIMER_PERIOD,
            ticks => u64::from(ticks),
        };

        self.scheduler.cancel(Event::TimerAlarm);
        self.scheduler.schedule_in(self.steps_until(ticks), Event::TimerAlarm);
    }

    pub(super) fn skip_idle(&mut self, budget: u64, loop_steps: u64) -> u64 {
        let skipped = budget.min(self.scheduler.steps_until_next()) / loop_steps * loop_steps;

        self.scheduler.advance(skipped);
        self.dispatch_events();

        skipped
    }

    pub(super) fn skip_delay(&mut self, budget: u64, start: u32, deadline: u32) -> u64 {
        let now = self.timer();
        if now <= start || now >= deadline {
            return 0;
        }

        let until_deadline = self.steps_until(u64::from(deadline - now));
        self.skip_idle(budget.min(until_deadline), 1)
    }

    fn steps_until(&self, ticks: u64) -> u64 {
        ticks * TIMER_DIVIDER - self.scheduler.now() % TIMER_DIVIDER
    }

    #[inline]
    pub(super) fn irq_pending(&self) -> bool {
        self.interrupt_status.raw() & self.reg(HW_ARMIRQMASK) != 0
    }

    pub(super) fn update_ipc_interrupt(&mut self, ipc: &Ipc) {
        if ipc.arm_irq_pending() {
            self.interrupt_status.set_ipc(true);
        }
    }

    pub(super) fn update_disc_interrupt(&mut self) {
        if self.disc_interface.interrupt_pending() {
            self.interrupt_status.set_disc_interface(true);
        }
    }

    fn update_sdio_interrupt(&mut self) {
        if self.sdio.irq_pending() {
            self.interrupt_status.set_sdio(true);
        }
    }

    pub(super) fn broadway_reset_held(&self) -> bool {
        !Resets::from_raw(self.reg(HW_RESETS)).broadway_reset_released()
    }

    pub(super) fn read_broadway_word(&self, address: u32) -> Option<u32> {
        if (LOW_WINDOW_BASE..=LOW_WINDOW_END).contains(&address) {
            assert!(
                SramProtection::from_raw(self.reg(HW_SRNPROT)).broadway_access(),
                "Broadway SRAM read with access disabled at {address:#010X}"
            );

            return self
                .internal_memory
                .read_array(self.mapping(), address)
                .map(u32::from_be_bytes);
        }

        match address.checked_sub(HW_BASE)? {
            offset @ (HW_AHBPROT | HW_EFUSEADDR | HW_EFUSEDATA) => Some(self.read_reg(offset)),
            _ => None,
        }
    }

    pub(super) fn write_broadway_word(&mut self, address: u32, value: u32) -> bool {
        match address.checked_sub(HW_BASE) {
            Some(HW_EFUSEADDR) => {
                self.write_reg(HW_EFUSEADDR, value);
                true
            }
            _ => false,
        }
    }

    #[inline]
    pub(super) fn mapping(&self) -> Mapping {
        Mapping {
            swapped: SramProtection::from_raw(self.reg(HW_SRNPROT)).bank_swap(),
            rom_visible: !Boot0::from_raw(self.reg(HW_BOOT0)).rom_disabled(),
        }
    }

    #[inline]
    fn reg(&self, offset: u32) -> u32 {
        self.regs[offset as usize / 4]
    }

    fn read_reg(&self, offset: u32) -> u32 {
        match offset {
            HW_TIMER => self.timer(),
            HW_ARMIRQFLAG => self.interrupt_status.raw(),
            HW_GPIO1IN => Gpio1In::from_raw(self.reg(offset))
                .with_seeprom_data(self.seeprom.output())
                .raw(),
            HW_BOOT0 => {
                // We don't know WTF this bullshit is, maybe some HMASTER thing but just a guess
                let control = Spare0::from_raw(self.reg(HW_SPARE0));
                let mut boot0 = Boot0::from_raw(self.reg(HW_BOOT0));
                let status = if control.bit16() {
                    0
                } else if control.bit25() {
                    9
                } else {
                    0
                };
                boot0.set_status(status);
                boot0.raw()
            }
            _ => self.reg(offset),
        }
    }

    fn write_reg(&mut self, offset: u32, value: u32) {
        match offset {
            HW_USB_RESET if value == USB_RESET_ALL => {
                self.usb = Default::default();
                self.ehci.reset();
                self.usb_reset_pending = true;
            }
            HW_RESETS => {
                let next = Resets::from_raw(value);
                if self.broadway_reset_held()
                    && next.broadway_reset_released()
                    && next.broadway_reset5_released()
                    && DiFlags::from_raw(self.reg(HW_DIFLAGS)).boot_code()
                    && !ExiControl::from_raw(self.reg(HW_EXICTRL)).enabled()
                {
                    self.broadway_boot = Some(self.boot_code);
                }
            }
            HW_ARMIRQFLAG => {
                self.interrupt_status &= !value;
                return;
            }
            HW_ALARM => self.schedule_alarm(value),
            HW_GPIO1BINTFLAG | HW_GPIO1INTFLAG => {
                self.regs[offset as usize / 4] &= !value;
                return;
            }
            HW_GPIO1OUT => {
                let next = Gpio1Out::from_raw(value);
                self.seeprom.write(next);

                let code = next.debug();
                let current = Gpio1Out::from_raw(self.reg(offset)).debug();
                if code != current {
                    if code == self.previous_debug {
                        tracing::trace!("DebugPort({code:#04X})");
                    } else {
                        tracing::info!("DebugPort({code:#04X})");
                    }
                    self.previous_debug = current;
                }
            }
            HW_EFUSEADDR => {
                let addr = EfuseAddr::from_raw(value);
                if addr.read() {
                    tracing::info!("OTP_Read(word={})", addr.word());
                    self.regs[HW_EFUSEDATA as usize / 4] = self.otp[addr.word() as usize];
                }
            }
            _ => {}
        }

        self.regs[offset as usize / 4] = value;
    }
}

#[inline]
fn ram<const SYSTEM: SystemId>(mmio: &mut Mmio<SYSTEM>, address: u32, len: usize) -> Option<&mut [u8]> {
    let last = u32::try_from(len.checked_sub(1)?).ok()?;
    let end = address.checked_add(last)?;

    match (address, end) {
        (MEM1_BASE..=MEM1_END, MEM1_BASE..=MEM1_END) | (MEM2_BASE..=MEM2_END, MEM2_BASE..=MEM2_END) => {
            Some(mmio.phys_slice_mut(address, len))
        }
        _ => None,
    }
}

pub(super) struct Memory<'a, const SYSTEM: SystemId> {
    internal_memory: &'a mut InternalMemory,
    mapping: Mapping,
    mmio: &'a mut Mmio<SYSTEM>,
}

impl<const SYSTEM: SystemId> Memory<'_, SYSTEM> {
    fn load_ram(&mut self, address: u32, output: &mut [u8]) -> bool {
        let Some(memory) = ram(self.mmio, address, output.len()) else {
            return false;
        };

        output.copy_from_slice(memory);
        true
    }

    fn store_ram(&mut self, address: u32, input: &[u8]) -> bool {
        let Some(memory) = ram(self.mmio, address, input.len()) else {
            return false;
        };

        memory.copy_from_slice(input);

        #[cfg(feature = "jit")]
        self.mmio.queue_icbi_for_range(address, input.len() as u32);

        true
    }

    fn store(&mut self, address: u32, input: &[u8]) -> bool {
        self.store_ram(address, input) || self.internal_memory.write(self.mapping, address, input)
    }

    pub(super) fn read(&mut self, address: u32, len: usize) -> Vec<u8> {
        let mut data = vec![0; len];
        if self.load_ram(address, &mut data) || self.internal_memory.dma_read(address, &mut data) {
            return data;
        }

        tracing::error!(
            address = format!("{address:08X}"),
            len,
            "Starlet DMA read from unmapped memory"
        );
        vec![0; len]
    }

    pub(super) fn write(&mut self, address: u32, data: &[u8]) {
        if self.store_ram(address, data) || self.internal_memory.dma_write(address, data) {
            return;
        }

        tracing::error!(
            address = format!("{address:08X}"),
            len = data.len(),
            "Starlet DMA write to unmapped memory"
        );
    }
}

pub(super) struct Bus<'a, const SYSTEM: SystemId> {
    pub(super) sd_card: &'a mut crate::sdcard::SdCard,
    pub(super) exi: &'a mut ExternalInterface,
    pub(super) hw: &'a mut Hardware,
    pub(super) mmio: &'a mut Mmio<SYSTEM>,
    pub(super) ipc: &'a mut Ipc,
    pub(super) irq: &'a mut Irq,
}

impl<const SYSTEM: SystemId> Bus<'_, SYSTEM> {
    pub(super) fn tick_ehci(&mut self) {
        if !self.hw.ehci.attached() {
            return;
        }
        let now = self.hw.scheduler.now();
        let (mut memory, ehci) = self.memory_access();
        ehci.tick(now, &mut memory);
        if ehci.irq_pending() {
            self.hw.interrupt_status.set_ehci(true);
        }
    }

    // Split the borrow so the controller can perform DMA through the same memory view.
    fn memory_access(&mut self) -> (Memory<'_, SYSTEM>, &mut Ehci) {
        let memory = Memory {
            mapping: self.hw.mapping(),
            internal_memory: &mut self.hw.internal_memory,
            mmio: &mut *self.mmio,
        };
        (memory, &mut self.hw.ehci)
    }

    #[inline]
    fn memory<const N: usize>(&mut self, address: u32) -> Option<[u8; N]> {
        if let Some(memory) = ram(self.mmio, address, N) {
            return memory.first_chunk().copied();
        }

        self.hw.internal_memory.read_array(self.hw.mapping(), address)
    }

    #[inline]
    fn read<const N: usize>(&mut self, address: u32) -> [u8; N] {
        if let Some(value) = self.memory(address) {
            return value;
        }

        let word = self.read_mmio::<N>(address).to_be_bytes();
        word[4 - N..].try_into().unwrap()
    }

    fn write<const N: usize>(&mut self, address: u32, value: [u8; N]) {
        let (mut memory, _) = self.memory_access();
        if memory.store(address, &value) {
            return;
        }

        let value = u32::from_be_bytes(pad(value));

        if memory_controller::contains(address) {
            if !self.hw.memory_controller.write(address, N, value) {
                tracing::error!(
                    address = format!("{address:08X}"),
                    width = N * 8,
                    value = format!("{value:0width$X}", width = N * 2),
                    "unhandled Starlet memory-controller write"
                );
            }
        } else if N == 4 {
            self.write_mmio(address, value);
        } else {
            tracing::error!(
                address = format!("{address:08X}"),
                width = N * 8,
                value = format!("{value:0width$X}", width = N * 2),
                "unhandled narrow Starlet MMIO write"
            );
        }
    }

    fn read_mmio<const N: usize>(&mut self, address: u32) -> u32 {
        if memory_controller::contains(address) {
            return self.hw.memory_controller.read(address, N).unwrap_or_else(|| {
                tracing::error!(
                    address = format!("{address:08X}"),
                    width = N * 8,
                    "unhandled Starlet memory-controller read"
                );

                0
            });
        }

        let aligned = address & !3;
        let word = match aligned {
            EXI_ALIAS_BASE..=EXI_ALIAS_END => self.exi.read_starlet(aligned - EXI_ALIAS_BASE),
            DI_STATUS => self.hw.disc_interface.read_status(),
            DI_TRANSFER_START..=DI_TRANSFER_END => self.hw.disc_interface.read_transfer(aligned - DI_STATUS),
            DI_COVER => self.hw.disc_interface.read_cover(),
            EXI_BOOT_BASE..=EXI_BOOT_END => {
                let offset = (aligned - EXI_BOOT_BASE) as usize;
                u32::from_be_bytes(self.hw.boot_code[offset..offset + 4].try_into().unwrap())
            }
            EHCI_BASE..=EHCI_END => self.hw.ehci.read(aligned - EHCI_BASE),
            USB0_BASE..=USB0_END => self.hw.usb[0].read(aligned - USB0_BASE),
            USB1_BASE..=USB1_END => self.hw.usb[1].read(aligned - USB1_BASE),
            SDIO_BASE..=SDIO_END => self.hw.sdio.read(aligned - SDIO_BASE),
            SD_CARD_BASE..=SD_CARD_END => self.hw.sd_card.read(aligned - SD_CARD_BASE, self.sd_card),
            NAND_BASE..=NAND_END => self.hw.nand.read(aligned - NAND_BASE),
            AES_BASE..=AES_END => self.hw.aes.read(aligned - AES_BASE),
            SHA_BASE..=SHA_END => self.hw.sha.read(aligned - SHA_BASE),
            HW_BASE..=HW_END => match aligned - HW_BASE {
                HW_IPC_PPCMSG => self.ipc.ppcmsg.raw(),
                HW_IPC_PPCCTRL => self.ipc.ppcctrl.raw(),
                HW_IPC_ARMMSG => self.ipc.armmsg.raw(),
                HW_IPC_ARMCTRL => self.ipc.arm_control().raw(),
                HW_PPCIRQFLAG => self.irq.cause.raw(),
                HW_PPCIRQMASK => self.irq.mask.raw(),
                offset => self.hw.read_reg(offset),
            },
            _ => {
                tracing::error!(
                    address = format!("{address:08X}"),
                    width = N * 8,
                    "unmapped Starlet read"
                );
                self.hw.unhandled_registers.get(&aligned).copied().unwrap_or(0)
            }
        };

        read_be_subword(word, address & 3, N as u32)
    }

    fn write_mmio(&mut self, address: u32, value: u32) {
        let mapping = self.hw.mapping();
        let Hardware {
            internal_memory,
            nand,
            aes,
            sha,
            usb,
            ehci,
            sdio,
            sd_card,
            interrupt_status,
            scheduler,
            ..
        } = &mut *self.hw;

        let mut memory = Memory {
            internal_memory,
            mapping,
            mmio: &mut *self.mmio,
        };

        match address {
            EXI_ALIAS_BASE..=EXI_ALIAS_END => self.exi.write_starlet::<SYSTEM>(address - EXI_ALIAS_BASE, value),
            DI_STATUS => {
                self.hw.disc_interface.write_status(value);
                self.hw.update_disc_interrupt();
            }
            DI_TRANSFER_START..=DI_TRANSFER_END => self.hw.disc_interface.write_transfer(address - DI_STATUS, value),
            DI_COVER => {
                self.hw.disc_interface.write_cover(value);
                self.hw.update_disc_interrupt();
            }
            EXI_BOOT_BASE..=EXI_BOOT_END => {
                let offset = (address - EXI_BOOT_BASE) as usize;
                self.hw.boot_code[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
            }
            EHCI_BASE..=EHCI_END => {
                ehci.write(address - EHCI_BASE, value);
                if ehci.irq_pending() {
                    interrupt_status.set_ehci(true);
                }
            }
            USB0_BASE..=USB0_END => usb[0].write(address - USB0_BASE, value),
            USB1_BASE..=USB1_END => usb[1].write(address - USB1_BASE, value),
            SDIO_BASE..=SDIO_END => {
                sdio.write(address - SDIO_BASE, value, &mut memory);
                self.hw.update_sdio_interrupt();
            }
            SD_CARD_BASE..=SD_CARD_END => sd_card.write(address - SD_CARD_BASE, value, &mut memory, self.sd_card),
            NAND_BASE..=NAND_END => nand.write(address - NAND_BASE, value, scheduler, &mut memory),
            AES_BASE..=AES_END => aes.write(address - AES_BASE, value, &mut memory, interrupt_status),
            SHA_BASE..=SHA_END => sha.write(address - SHA_BASE, value, &mut memory, interrupt_status),
            HW_BASE..=HW_END => {
                match address - HW_BASE {
                    HW_IPC_PPCMSG => self.ipc.ppcmsg = PpcMsg::from_raw(value),
                    HW_IPC_PPCCTRL => self.ipc.write_ppc_control(PpcCtrl::from_raw(value)),
                    HW_IPC_ARMMSG => self.ipc.armmsg = ArmMsg::from_raw(value),
                    HW_IPC_ARMCTRL => self.ipc.write_arm_control(ArmCtrl::from_raw(value)),
                    HW_PPCIRQFLAG => self.irq.acknowledge(Cause::from_raw(value)),
                    HW_PPCIRQMASK => self.irq.mask = Mask::from_raw(value),
                    offset => self.hw.write_reg(offset, value),
                }

                self.hw.update_ipc_interrupt(self.ipc);
                self.hw.update_disc_interrupt();
                self.hw.update_sdio_interrupt();
            }
            _ => {
                tracing::error!(
                    address = format!("{address:08X}"),
                    width = 32,
                    value = format!("{value:08X}"),
                    "unmapped Starlet write"
                );
                self.hw.unhandled_registers.insert(address, value);
            }
        }
    }

    fn console_write(&mut self, text: &[u8]) {
        for &byte in text {
            if byte == b'\n' {
                tracing::info!("Semihosting(\"{}\")", self.hw.console.escape_debug());
                self.hw.console.clear();
            } else {
                self.hw.console.push(byte as char);
            }
        }
    }
}

fn pad<const N: usize>(value: [u8; N]) -> [u8; 4] {
    let mut word = [0; 4];
    word[4 - N..].copy_from_slice(&value);
    word
}

impl<const SYSTEM: SystemId> arm::Bus for Bus<'_, SYSTEM> {
    fn read8(&mut self, address: u32) -> u8 {
        self.read::<1>(address)[0]
    }

    fn read16(&mut self, address: u32) -> u16 {
        u16::from_be_bytes(self.read(address))
    }

    fn read32(&mut self, address: u32) -> u32 {
        u32::from_be_bytes(self.read(address))
    }

    fn write8(&mut self, address: u32, value: u8) {
        self.write(address, [value]);
    }

    fn write16(&mut self, address: u32, value: u16) {
        self.write(address, value.to_be_bytes());
    }

    fn write32(&mut self, address: u32, value: u32) {
        self.write(address, value.to_be_bytes());
    }

    #[inline]
    fn fetch16(&mut self, address: u32) -> u16 {
        u16::from_be_bytes(self.memory(address).unwrap_or_default())
    }

    #[inline]
    fn fetch32(&mut self, address: u32) -> u32 {
        u32::from_be_bytes(self.memory(address).unwrap_or_default())
    }

    fn semihosting_write(&mut self, bytes: &[u8]) -> Option<u32> {
        self.console_write(bytes);
        Some(0)
    }
}
