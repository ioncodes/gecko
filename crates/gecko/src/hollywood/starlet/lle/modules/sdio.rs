mod microcode;
mod wifi;

use std::collections::BTreeMap;

use crate::hollywood::starlet::lle::bus::Memory;
use crate::hollywood::starlet::lle::scheduler::Scheduler;
use crate::system::SystemId;
use wifi::{Transfer, Wifi};

const DMA_ADDRESS: u32 = 0x00;
const BLOCK_SIZE_COUNT: u32 = 0x04;
const ARGUMENT: u32 = 0x08;
const TRANSFER_COMMAND: u32 = 0x0C;
const RESPONSE: u32 = 0x10;
const BUFFER_DATA: u32 = 0x20;
const PRESENT_STATE: u32 = 0x24;
const HOST_POWER_CONTROL: u32 = 0x28;
const CLOCK_TIMEOUT_RESET: u32 = 0x2C;
const INTERRUPT_STATUS: u32 = 0x30;
const STATUS_ENABLE: u32 = 0x34;
const SIGNAL_ENABLE: u32 = 0x38;
const CAPABILITIES: u32 = 0x40;
const SLOT_VERSION: u32 = 0xFC;

const TIMEOUT_CLOCK_FREQUENCY: u8 = 48;
const VOLTAGE_3V3: u8 = 7;

const HOST_POWER_CONTROL_WRITABLE: u32 =
    HostPowerControl::POWER_MASK | HostPowerControl::VOLTAGE_MASK | HostPowerControl::FOUR_BIT_BUS_MASK;

const CLOCK_CONTROL_WRITABLE: u32 = ClockControl::INTERNAL_ENABLE_MASK
    | ClockControl::INTERNAL_STABLE_MASK
    | ClockControl::CARD_ENABLE_MASK
    | ClockControl::DIVIDER_MASK
    | ClockControl::TIMEOUT_MASK
    | ClockControl::RESET_ALL_MASK
    | ClockControl::RESET_COMMAND_MASK
    | ClockControl::RESET_DATA_MASK;

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct TransferCommand {
    #[bits(0)]
    pub dma: bool,
    #[bits(24..=29)]
    pub index: u8,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct PresentState {
    #[bits(16)]
    pub card_inserted: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct Capabilities {
    #[bits(0..=5)]
    pub timeout_clock: u8,
    #[bits(22)]
    pub sdma: bool,
    #[bits(24)]
    pub voltage_3v3: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug, Default)]
struct HostPowerControl {
    #[bits(1)]
    pub four_bit_bus: bool,
    #[bits(8)]
    pub power: bool,
    #[bits(9..=11)]
    pub voltage: u8,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug, Default)]
struct ClockControl {
    #[bits(0)]
    pub internal_enable: bool,
    #[bits(1)]
    pub internal_stable: bool,
    #[bits(2)]
    pub card_enable: bool,
    #[bits(8..=15)]
    pub divider: u8,
    #[bits(16..=19)]
    pub timeout: u8,
    #[bits(24)]
    pub reset_all: bool,
    #[bits(25)]
    pub reset_command: bool,
    #[bits(26)]
    pub reset_data: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug, Default)]
struct InterruptStatus {
    #[bits(0)]
    pub command_complete: bool,
    #[bits(1)]
    pub transfer_complete: bool,
    #[bits(4)]
    pub buffer_write_ready: bool,
    #[bits(5)]
    pub buffer_read_ready: bool,
    #[bits(8)]
    pub card_interrupt: bool,
}

#[derive(Default)]
pub(crate) struct Sdio {
    unhandled_registers: BTreeMap<u32, u32>,
    dma_address: u32,
    argument: u32,
    response: u32,
    block_size_count: u32,

    interrupt_status: InterruptStatus,
    status_enable: InterruptStatus,
    signal_enable: InterruptStatus,
    control: HostPowerControl,
    clock: ClockControl,
    transfer: Option<Transfer>,

    wifi: Wifi,
}

impl Sdio {
    pub(crate) fn poll_network(&mut self, scheduler: &mut Scheduler) {
        self.wifi.poll_network(scheduler);
    }

    pub(crate) fn beacon(&mut self, scheduler: &mut Scheduler) {
        self.wifi.beacon(scheduler);
    }

    pub(crate) fn read(&mut self, offset: u32) -> u32 {
        if let Some(&value) = self.unhandled_registers.get(&offset) {
            tracing::error!(offset = format!("{offset:#04X}"), "unhandled SDIO register read");
            return value;
        }

        match offset {
            DMA_ADDRESS => self.dma_address,
            BLOCK_SIZE_COUNT => self.block_size_count,
            ARGUMENT => self.argument,
            RESPONSE => self.response,
            BUFFER_DATA => self.read_buffer(),
            PRESENT_STATE => PresentState::zeroed().with_card_inserted(true).raw(),
            HOST_POWER_CONTROL => self.control.raw(),
            CLOCK_TIMEOUT_RESET => self.clock.raw(),
            INTERRUPT_STATUS => self.interrupt_status().raw(),
            STATUS_ENABLE => self.status_enable.raw(),
            SIGNAL_ENABLE => self.signal_enable.raw(),
            SLOT_VERSION => 0,
            CAPABILITIES => Capabilities::zeroed()
                .with_timeout_clock(TIMEOUT_CLOCK_FREQUENCY)
                .with_sdma(true)
                .with_voltage_3v3(true)
                .raw(),
            _ => {
                tracing::error!(offset = format!("{offset:#04X}"), "unhandled SDIO register read");
                0
            }
        }
    }

    pub(crate) fn write<const SYSTEM: SystemId>(&mut self, offset: u32, value: u32, memory: &mut Memory<SYSTEM>) {
        self.unhandled_registers.remove(&offset);

        match offset {
            DMA_ADDRESS => self.dma_address = value,
            BLOCK_SIZE_COUNT => self.block_size_count = value,
            ARGUMENT => self.argument = value,
            TRANSFER_COMMAND => self.send_command(TransferCommand::from_raw(value), memory),
            BUFFER_DATA => self.write_buffer(value),
            HOST_POWER_CONTROL if value & !HOST_POWER_CONTROL_WRITABLE == 0 => self.set_power(value),
            CLOCK_TIMEOUT_RESET if value & !CLOCK_CONTROL_WRITABLE == 0 => self.set_clock(value),
            INTERRUPT_STATUS => {
                self.interrupt_status = InterruptStatus::from_raw(self.interrupt_status.raw() & !value);
            }
            STATUS_ENABLE => self.status_enable = InterruptStatus::from_raw(value),
            SIGNAL_ENABLE if value & !InterruptStatus::CARD_INTERRUPT_MASK == 0 => {
                self.signal_enable = InterruptStatus::from_raw(value);
            }
            _ => {
                tracing::error!(
                    offset = format!("{offset:#04X}"),
                    value = format!("{value:08X}"),
                    "unhandled SDIO register write"
                );
                self.unhandled_registers.insert(offset, value);
            }
        }
    }

    pub(crate) fn irq_pending(&self) -> bool {
        self.signal_enable.card_interrupt() && self.interrupt_status().card_interrupt()
    }

    fn interrupt_status(&self) -> InterruptStatus {
        let card_interrupt = self.status_enable.card_interrupt() && self.wifi.interrupt_pending();
        self.interrupt_status.with_card_interrupt(card_interrupt)
    }

    fn send_command<const SYSTEM: SystemId>(&mut self, command: TransferCommand, memory: &mut Memory<SYSTEM>) {
        self.response = 0;
        self.transfer = None;
        self.interrupt_status = InterruptStatus::default();

        if !self.control.power() {
            tracing::debug!(command = command.index(), "SDIO command to unpowered card");
            return;
        }

        let Some(response) = self.wifi.command(command.index(), self.argument) else {
            tracing::error!(
                command = command.index(),
                argument = format!("{:08X}", self.argument),
                "unsupported SDIO command"
            );
            return;
        };

        self.response = response.status;
        self.interrupt_status.set_command_complete(true);

        let Some(transfer) = response.transfer else {
            return;
        };

        match transfer {
            Transfer::Read(mut data) if command.dma() => {
                memory.write(self.dma_address, data.make_contiguous());
                self.interrupt_status.set_transfer_complete(true);
            }
            Transfer::Write(_) if command.dma() => {
                tracing::error!(
                    argument = format!("{:08X}", self.argument),
                    "unsupported SDIO DMA write"
                );
            }
            Transfer::WriteFifo { queue, remaining } if command.dma() => {
                let data = memory.read(self.dma_address, remaining);
                let (words, _) = data.as_chunks();

                for &word in words {
                    self.wifi.write_fifo(queue, u32::from_le_bytes(word));
                }

                self.interrupt_status.set_transfer_complete(true);
            }
            Transfer::Read(_) => {
                self.interrupt_status.set_buffer_read_ready(true);
                self.transfer = Some(transfer);
            }
            Transfer::Write(_) | Transfer::WriteFifo { .. } => {
                self.interrupt_status.set_buffer_write_ready(true);
                self.transfer = Some(transfer);
            }
        }
    }

    fn read_buffer(&mut self) -> u32 {
        if let Some(Transfer::Write(argument)) = &self.transfer
            && argument.count() == 2
        {
            return 0;
        }

        let Some(Transfer::Read(data)) = &mut self.transfer else {
            tracing::error!("SDIO buffer read without a pending read transfer");
            return 0;
        };

        let mut word = [0; 4];
        word.fill_with(|| data.pop_front().unwrap_or(0));

        if data.is_empty() {
            self.transfer = None;
            self.interrupt_status.set_buffer_read_ready(false);
            self.interrupt_status.set_transfer_complete(true);
        }

        u32::from_le_bytes(word)
    }

    fn write_buffer(&mut self, value: u32) {
        match &mut self.transfer {
            Some(Transfer::WriteFifo { queue, remaining }) => {
                self.wifi.write_fifo(*queue, value);
                *remaining -= size_of::<u32>();

                if *remaining != 0 {
                    return;
                }
            }
            Some(Transfer::Write(argument)) => self.wifi.write_extended(*argument, value),
            _ => {
                tracing::error!(
                    value = format!("{value:08X}"),
                    "SDIO buffer write without a pending write transfer"
                );
                return;
            }
        }

        self.transfer = None;
        self.interrupt_status.set_buffer_write_ready(false);
        self.interrupt_status.set_transfer_complete(true);
    }

    fn set_power(&mut self, value: u32) {
        let control = HostPowerControl::from_raw(value);
        if control.power() && control.voltage() != VOLTAGE_3V3 {
            tracing::error!(voltage = control.voltage(), "unsupported SDIO bus voltage");
            self.unhandled_registers.insert(HOST_POWER_CONTROL, value);
            return;
        }

        self.control = control;
    }

    fn set_clock(&mut self, value: u32) {
        let clock = ClockControl::from_raw(value);

        if clock.reset_all() {
            let wifi = std::mem::take(&mut self.wifi);
            *self = Self {
                wifi,
                ..Self::default()
            };
            return;
        }

        if clock.reset_command() || clock.reset_data() {
            tracing::error!(value = format!("{value:08X}"), "unsupported partial SDIO reset");
            self.unhandled_registers.insert(CLOCK_TIMEOUT_RESET, value);
            return;
        }

        self.clock = clock.with_internal_stable(clock.internal_enable());
    }
}
