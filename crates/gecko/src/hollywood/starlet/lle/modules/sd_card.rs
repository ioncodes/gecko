use std::collections::BTreeMap;

use crate::hollywood::starlet::lle::bus::Memory;
use crate::sdcard::{SDHC_SIZE_UNIT, SECTOR_SIZE};
use crate::system::SystemId;

const DMA_ADDRESS: u32 = 0x00;
const BLOCK_SIZE_COUNT: u32 = 0x04;
const ARGUMENT: u32 = 0x08;
const TRANSFER_COMMAND: u32 = 0x0C;
const RESPONSE: u32 = 0x10;
const RESPONSE_END: u32 = 0x1C;
const PRESENT_STATE: u32 = 0x24;
const HOST_POWER_CONTROL: u32 = 0x28;
const CLOCK_TIMEOUT_RESET: u32 = 0x2C;
const INTERRUPT_STATUS: u32 = 0x30;
const STATUS_ENABLE: u32 = 0x34;
const SIGNAL_ENABLE: u32 = 0x38;
const CAPABILITIES: u32 = 0x40;
const SLOT_STATUS_VERSION: u32 = 0xFC;

const CMD_GO_IDLE: u8 = 0;
const CMD_ALL_SEND_CID: u8 = 2;
const CMD_SEND_RELATIVE_ADDRESS: u8 = 3;
const CMD_SWITCH_FUNCTION: u8 = 6;
const CMD_SELECT_CARD: u8 = 7;
const CMD_SEND_IF_COND: u8 = 8;
const CMD_SEND_CSD: u8 = 9;
const CMD_SEND_CID: u8 = 10;
const CMD_SET_BLOCK_LENGTH: u8 = 16;
const CMD_READ_SINGLE_BLOCK: u8 = 17;
const CMD_READ_MULTIPLE_BLOCK: u8 = 18;
const CMD_WRITE_SINGLE_BLOCK: u8 = 24;
const CMD_WRITE_MULTIPLE_BLOCK: u8 = 25;
const ACMD_SET_BUS_WIDTH: u8 = 6;
const ACMD_SEND_OP_COND: u8 = 41;
const CMD_APP_COMMAND: u8 = 55;

const CLOCK_MHZ: u8 = 48;
const RELATIVE_ADDRESS: u16 = 1;
const BUS_WIDTH_4_BIT: u32 = 2;
const CHECK_DEFAULT_SPEED: u32 = 0x00FF_FFF0;
const FUNCTION_STATUS_SIZE: u16 = 64;

const BLOCK_LENGTH_SHIFT: u8 = 9;
const CSD_SIZE_MULTIPLIER: u8 = 7;
const CSD_ACCESS_TIME: u8 = 0x26;
const CSD_HIGH_CAPACITY_ACCESS_TIME: u8 = 0x0E;
const CSD_HIGH_CAPACITY_STRUCTURE: u8 = 1;
const CSD_TRANSFER_SPEED: u8 = 0x32;
const CSD_COMMAND_CLASSES: u16 = 0x5B5;
const CSD_CRC_BITS: u32 = 8;

#[chapa::bitenum]
#[derive(PartialEq, Eq)]
enum CardState {
    Standby = 3,
    Transfer = 4,

    #[fallback]
    Other = 0,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
struct InterruptStatus {
    #[bits(0)]
    pub command_complete: bool,
    #[bits(1)]
    pub transfer_complete: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
struct SlotStatusVersion {
    #[bits(0)]
    pub slot0_interrupt: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
struct CardStatus {
    #[bits(5)]
    pub app_command: bool,
    #[bits(8)]
    pub ready: bool,
    #[bits(9..=12)]
    pub state: CardState,
    #[bits(16..=31)]
    pub relative_address: u16,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
struct OperatingConditions {
    #[bits(20)]
    pub voltage_3v2_3v3: bool,
    #[bits(21)]
    pub voltage_3v3_3v4: bool,
    #[bits(30)]
    pub high_capacity: bool,
    #[bits(31)]
    pub ready: bool,
}

#[chapa::bitfield(u128, order = lsb0)]
#[derive(Copy, Clone)]
struct CardSpecificData {
    #[bits(126..=127)]
    pub structure: u8,
    #[bits(112..=119)]
    pub access_time: u8,
    #[bits(96..=103)]
    pub transfer_speed: u8,
    #[bits(84..=95)]
    pub command_classes: u16,
    #[bits(80..=83)]
    pub read_block_length: u8,
    #[bits(62..=73, overlay = "v1")]
    pub size: u16,
    #[bits(47..=49, overlay = "v1")]
    pub size_multiplier: u8,
    #[bits(48..=69, overlay = "v2")]
    pub high_capacity_size: u32,
    #[bits(46)]
    pub erase_block: bool,
    #[bits(22..=25)]
    pub write_block_length: u8,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
struct BlockSizeCount {
    #[bits(0..=11)]
    pub size: u16,
    #[bits(16..=31)]
    pub count: u16,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Default)]
struct ClockControl {
    #[bits(0)]
    pub internal_enable: bool,
    #[bits(1)]
    pub internal_stable: bool,
    #[bits(24)]
    pub reset_all: bool,
    #[bits(25)]
    pub reset_command: bool,
    #[bits(26)]
    pub reset_data: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
struct Capabilities {
    #[bits(8..=13)]
    pub base_clock: u8,
    #[bits(22)]
    pub dma: bool,
    #[bits(24)]
    pub voltage_3v3: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
struct PresentState {
    #[bits(16)]
    pub card_inserted: bool,
    #[bits(19)]
    pub write_enabled: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
struct TransferCommand {
    #[bits(0)]
    pub dma: bool,
    #[bits(4)]
    pub read: bool,
    #[bits(24..=29)]
    pub index: u8,
}

#[derive(Default)]
struct Registers {
    dma_address: u32,
    block_size_count: u32,
    argument: u32,
    transfer_command: u32,
    host_power_control: u32,
    status_enable: u32,
    signal_enable: u32,
    unhandled: BTreeMap<u32, u32>,
}

#[derive(Default)]
pub(crate) struct SdCard {
    registers: Registers,
    clock: ClockControl,
    response: [u32; 4],
    interrupt_status: u32,
    selected: bool,
    app_command: bool,
}

impl SdCard {
    pub(crate) fn irq_pending(&self) -> bool {
        self.interrupt_status & self.registers.signal_enable != 0
    }

    pub(crate) fn read(&self, offset: u32, card: &crate::sdcard::SdCard) -> u32 {
        let registers = &self.registers;

        match offset {
            DMA_ADDRESS => registers.dma_address,
            BLOCK_SIZE_COUNT => registers.block_size_count,
            ARGUMENT => registers.argument,
            TRANSFER_COMMAND => registers.transfer_command,
            RESPONSE..=RESPONSE_END => self.response[((offset - RESPONSE) / 4) as usize],
            PRESENT_STATE => PresentState::zeroed()
                .with_card_inserted(card.is_inserted())
                .with_write_enabled(card.is_inserted())
                .raw(),
            HOST_POWER_CONTROL => registers.host_power_control,
            CLOCK_TIMEOUT_RESET => self.clock.raw(),
            INTERRUPT_STATUS => self.interrupt_status,
            STATUS_ENABLE => registers.status_enable,
            SIGNAL_ENABLE => registers.signal_enable,
            CAPABILITIES => Capabilities::zeroed()
                .with_base_clock(CLOCK_MHZ)
                .with_dma(true)
                .with_voltage_3v3(true)
                .raw(),
            SLOT_STATUS_VERSION => SlotStatusVersion::zeroed()
                .with_slot0_interrupt(self.irq_pending())
                .raw(),
            _ => {
                tracing::error!(offset = format!("{offset:#04X}"), "unhandled SD card register read");
                registers.unhandled.get(&offset).copied().unwrap_or(0)
            }
        }
    }

    pub(crate) fn write<const SYSTEM: SystemId>(
        &mut self,
        offset: u32,
        value: u32,
        memory: &mut Memory<SYSTEM>,
        card: &mut crate::sdcard::SdCard,
    ) {
        let registers = &mut self.registers;

        match offset {
            DMA_ADDRESS => registers.dma_address = value,
            BLOCK_SIZE_COUNT => registers.block_size_count = value,
            ARGUMENT => registers.argument = value,
            TRANSFER_COMMAND => {
                registers.transfer_command = value;
                self.command(TransferCommand::from_raw(value), memory, card);
            }
            HOST_POWER_CONTROL => registers.host_power_control = value,
            CLOCK_TIMEOUT_RESET => self.set_clock(ClockControl::from_raw(value)),
            INTERRUPT_STATUS => self.interrupt_status &= !value,
            STATUS_ENABLE => registers.status_enable = value,
            SIGNAL_ENABLE => registers.signal_enable = value,
            _ => {
                tracing::error!(
                    offset = format!("{offset:#04X}"),
                    value = format!("{value:08X}"),
                    "unhandled SD card register write"
                );
                registers.unhandled.insert(offset, value);
            }
        }
    }

    fn set_clock(&mut self, mut clock: ClockControl) {
        if clock.reset_all() {
            self.registers = Registers::default();
            self.interrupt_status = 0;
            self.response = [0; 4];
            clock = ClockControl::default();
        }

        clock.set_internal_stable(clock.internal_enable());
        clock.set_reset_command(false);
        clock.set_reset_data(false);
        self.clock = clock;
    }

    fn card_status(&self) -> CardStatus {
        let state = if self.selected {
            CardState::Transfer
        } else {
            CardState::Standby
        };

        CardStatus::zeroed().with_ready(true).with_state(state)
    }

    fn command<const SYSTEM: SystemId>(
        &mut self,
        command: TransferCommand,
        memory: &mut Memory<SYSTEM>,
        card: &mut crate::sdcard::SdCard,
    ) {
        let argument = self.registers.argument;
        tracing::debug!(
            index = command.index(),
            argument = format!("{argument:#010X}"),
            command = format!("{:08X}", command.raw()),
            "SD card command"
        );
        let app_command = std::mem::take(&mut self.app_command);
        let blocks = BlockSizeCount::from_raw(self.registers.block_size_count);
        let card_status = self.card_status();
        let mut status = InterruptStatus::zeroed().with_command_complete(true);

        self.response = [0; 4];

        match command.index() {
            CMD_GO_IDLE => self.selected = false,
            CMD_ALL_SEND_CID | CMD_SEND_CID => {}
            CMD_SEND_RELATIVE_ADDRESS => {
                self.response[0] = card_status.with_relative_address(RELATIVE_ADDRESS).raw();
            }
            CMD_SWITCH_FUNCTION
                if !app_command
                    && argument == CHECK_DEFAULT_SPEED
                    && command.dma()
                    && command.read()
                    && blocks.count() == 1
                    && blocks.size() == FUNCTION_STATUS_SIZE =>
            {
                // Function group 1 supports only the default bus speed.
                let mut functions = [0; FUNCTION_STATUS_SIZE as usize];
                functions[13] = 1;
                memory.write(self.registers.dma_address, &functions);

                status.set_transfer_complete(true);
                self.response[0] = card_status.raw();
            }
            CMD_SELECT_CARD => {
                self.selected = argument == CardStatus::zeroed().with_relative_address(RELATIVE_ADDRESS).raw();
                self.response[0] = self.card_status().raw();
            }
            CMD_SEND_IF_COND => self.response[0] = argument,
            CMD_SEND_CSD => self.response = self.card_specific_data(card),
            CMD_SET_BLOCK_LENGTH => {
                assert_eq!(argument, SECTOR_SIZE as u32, "SD card block length");
                self.response[0] = card_status.raw();
            }
            CMD_READ_SINGLE_BLOCK | CMD_READ_MULTIPLE_BLOCK | CMD_WRITE_SINGLE_BLOCK | CMD_WRITE_MULTIPLE_BLOCK => {
                let read = matches!(command.index(), CMD_READ_SINGLE_BLOCK | CMD_READ_MULTIPLE_BLOCK);
                assert!(command.dma() && command.read() == read, "invalid SD card DMA mode");
                assert_eq!(blocks.size() as usize, SECTOR_SIZE, "SD card DMA block size");

                let offset = if card.is_sdhc() {
                    argument as u64 * SECTOR_SIZE as u64
                } else {
                    argument as u64
                };
                let len = blocks.count() as usize * SECTOR_SIZE;

                if read {
                    memory.write(self.registers.dma_address, &card.read_blocks(offset, len));
                } else {
                    card.write_blocks(offset, &memory.read(self.registers.dma_address, len));
                }

                status.set_transfer_complete(true);
                self.response[0] = card_status.raw();
            }
            ACMD_SET_BUS_WIDTH if app_command && argument == BUS_WIDTH_4_BIT => {
                self.response[0] = card_status.raw();
            }
            ACMD_SEND_OP_COND if app_command => {
                let high_capacity = card.is_sdhc() && OperatingConditions::from_raw(argument).high_capacity();

                self.response[0] = OperatingConditions::zeroed()
                    .with_ready(!card.is_sdhc() || high_capacity)
                    .with_high_capacity(high_capacity)
                    .with_voltage_3v2_3v3(true)
                    .with_voltage_3v3_3v4(true)
                    .raw();
            }
            CMD_APP_COMMAND => {
                self.app_command = true;
                self.response[0] = card_status.with_app_command(true).raw();
            }
            index => {
                tracing::error!(
                    index,
                    argument = format!("{argument:#010X}"),
                    "unsupported SD card command"
                );
                return;
            }
        }

        self.interrupt_status |= status.raw() & self.registers.status_enable;
    }

    fn card_specific_data(&self, card: &crate::sdcard::SdCard) -> [u32; 4] {
        let csd = CardSpecificData::zeroed()
            .with_transfer_speed(CSD_TRANSFER_SPEED)
            .with_command_classes(CSD_COMMAND_CLASSES)
            .with_read_block_length(BLOCK_LENGTH_SHIFT)
            .with_write_block_length(BLOCK_LENGTH_SHIFT)
            .with_erase_block(true);

        let csd = if card.is_sdhc() {
            csd.with_structure(CSD_HIGH_CAPACITY_STRUCTURE)
                .with_access_time(CSD_HIGH_CAPACITY_ACCESS_TIME)
                .with_high_capacity_size(card.sectors() / SDHC_SIZE_UNIT - 1)
        } else {
            csd.with_access_time(CSD_ACCESS_TIME)
                .with_size((card.sectors() / (4 << CSD_SIZE_MULTIPLIER) - 1) as u16)
                .with_size_multiplier(CSD_SIZE_MULTIPLIER)
        };

        let csd = csd.raw() >> CSD_CRC_BITS;

        std::array::from_fn(|word| (csd >> (word as u32 * u32::BITS)) as u32)
    }
}
