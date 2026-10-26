use crate::mmio::traits::{read_be_subword, write_be_subword};
use std::collections::BTreeMap;
use std::ops::RangeInclusive;

const SEND_RELATIVE_ADDRESS: u8 = 3;
const IO_SEND_OP_COND: u8 = 5;
const SELECT_CARD: u8 = 7;
const IO_RW_DIRECT: u8 = 52;
const IO_RW_EXTENDED: u8 = 53;

const RELATIVE_CARD_ADDRESS: u16 = 1;
const IO_VOLTAGE_WINDOW: u32 = 0x0030_0000;
const IO_FUNCTION_COUNT: u8 = 1;
const IO_ONLY_STATE: u8 = 15;
const COMMAND_STATE: u8 = 1;

const COMMON_FUNCTION: u8 = 0;
const BACKPLANE_FUNCTION: u8 = 1;

const IO_ENABLE: u32 = 0x02;
const IO_READY: u32 = 0x03;
const IO_INTERRUPT_ENABLE: u32 = 0x04;
const IO_ABORT: u32 = 0x06;
const BUS_INTERFACE_CONTROL: u32 = 0x07;
const COMMON_CIS_POINTER: RangeInclusive<u32> = 0x09..=0x0C;
const FUNCTION_CIS_POINTER: RangeInclusive<u32> = 0x109..=0x10C;
const FUNCTION_BLOCK_SIZE: RangeInclusive<u32> = 0x110..=0x111;

const COMMON_CIS: u32 = 0x1000;
const FUNCTION_CIS: u32 = 0x1200;
const CIS_SIZE: u32 = 512;
const TUPLE_END: u8 = 0xFF;
const TUPLE_VENDOR: u8 = 0x80;
const TUPLE_FUNCTION_EXTENSION: u8 = 0x22;
const BOARD_REVISION: u8 = 2;
const ANTENNAS: u8 = 6;
const LAN_NODE_ID: u8 = 4;

#[rustfmt::skip]
const CIS: &[u8] = &[
    TUPLE_VENDOR, 2, BOARD_REVISION, 1,
    TUPLE_VENDOR, 2, ANTENNAS, 1,
    TUPLE_FUNCTION_EXTENSION, 8, LAN_NODE_ID, 6, 0x02, 0, 0, 0, 0, 1,
    TUPLE_END,
];

const BACKPLANE_ADDRESS_MASK: u32 = 0x7FFF;
const CORE_SIZE: u32 = 0x1000;
const CHIP_NUMBER: u16 = 0x4318;
const BROADCOM_VENDOR: u16 = 0x4243;

const CHIPCOMMON_CODE: u8 = 0x00;
const WIRELESS_CODE: u8 = 0x12;
const SDIO_CODE: u8 = 0x0D;

const CHIPCOMMON: u32 = 0;
const WIRELESS: u32 = 1;

const CHIP_ID: u32 = 0x000;
const MAC_CONTROL: u32 = 0x120;
const INTERRUPT_STATUS: u32 = 0x128;
const OBJECT_ADDRESS: u32 = 0x160;
const OBJECT_DATA: u32 = 0x164;
const CFP_START: u32 = 0x18C;
const CFP_START_LOW: u32 = 0x604;
const PHY_VERSION: u32 = 0x3E0;
const RADIO_CONTROL: u32 = 0x3F4;
const RADIO_DATA: u32 = 0x3F8;
const PHY_ACCESS: u32 = 0x3FC;
const TARGET_STATE_LOW: u32 = 0xF98;
const CORE_ID_LOW: u32 = 0xFF8;
const CORE_ID_HIGH: u32 = 0xFFC;

const RADIO_ID_REGISTER: u16 = 1;
const G_PHY: u8 = 2;
const PHY_REVISION: u8 = 7;
const RADIO_NUMBER: u16 = 0x2050;
const RADIO_REVISION: u8 = 8;

#[derive(Copy, Clone)]
struct Core {
    code: u8,
    revision: u8,
}

const CORES: [Core; 3] = [
    Core {
        code: CHIPCOMMON_CODE,
        revision: 13,
    },
    Core {
        code: WIRELESS_CODE,
        revision: 9,
    },
    Core {
        code: SDIO_CODE,
        revision: 4,
    },
];

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct OperatingConditions {
    #[bits(0..=23)]
    pub voltage_window: u32,
    #[bits(28..=30)]
    pub functions: u8,
    #[bits(31)]
    pub ready: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct PublishedAddress {
    #[bits(16..=31)]
    pub address: u16,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct CardStatus {
    #[bits(9..=12)]
    pub current_state: u8,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct IoResponse {
    #[bits(0..=7)]
    pub data: u8,
    #[bits(12..=13)]
    pub current_state: u8,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct DirectArgument {
    #[bits(0..=7)]
    pub data: u8,
    #[bits(9..=25)]
    pub address: u32,
    #[bits(27)]
    pub read_after_write: bool,
    #[bits(28..=30)]
    pub function: u8,
    #[bits(31)]
    pub write: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
pub(super) struct ExtendedArgument {
    #[bits(0..=8)]
    pub count: u16,
    #[bits(9..=25)]
    pub address: u32,
    #[bits(26)]
    pub increment: bool,
    #[bits(27)]
    pub block_mode: bool,
    #[bits(28..=30)]
    pub function: u8,
    #[bits(31)]
    pub write: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct ChipId {
    #[bits(0..=15)]
    pub number: u16,
    #[bits(24..=27)]
    pub cores: u8,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct CoreId {
    #[bits(0..=3)]
    pub revision: u8,
    #[bits(4..=11)]
    pub code: u8,
    #[bits(15)]
    pub broadcom_core: bool,
    #[bits(16..=31)]
    pub vendor: u16,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct PhyVersion {
    #[bits(0..=3)]
    pub revision: u8,
    #[bits(8..=11)]
    pub kind: u8,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct RadioId {
    #[bits(12..=27)]
    pub number: u16,
    #[bits(28..=31)]
    pub revision: u8,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct Halfwords {
    #[bits(0..=15)]
    pub low: u16,
    #[bits(16..=31)]
    pub high: u16,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug, Default)]
struct MacControl {
    #[bits(0)]
    pub enabled: bool,
    #[bits(1)]
    pub microcode_run: bool,
    #[bits(2)]
    pub microcode_jump_zero: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
struct TargetState {
    #[bits(0)]
    pub reset: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug, Default)]
struct InterruptStatus {
    #[bits(0)]
    pub mac_suspended: bool,
}

#[derive(Copy, Clone)]
pub(super) enum Transfer {
    Read(u32),
    Write(ExtendedArgument),
}

pub(super) struct Response {
    pub(super) status: u32,
    pub(super) transfer: Option<Transfer>,
}

#[derive(Default)]
pub(super) struct Wifi {
    io_enable: u8,
    io_interrupt_enable: u8,
    bus_control: u8,
    block_size: [u8; 2],

    target_state: [u32; CORES.len()],
    mac_control: MacControl,
    interrupt_status: InterruptStatus,
    object_address: u32,
    object_data: BTreeMap<u32, u32>,
    cfp_start: u32,
    radio_control: u32,
    phy_address: u16,
    phy_registers: BTreeMap<u16, u16>,
}

impl Wifi {
    pub(super) fn command(&mut self, index: u8, argument: u32) -> Option<Response> {
        if index == IO_RW_EXTENDED {
            return self.io_rw_extended(ExtendedArgument::from_raw(argument));
        }

        let status = match index {
            SEND_RELATIVE_ADDRESS if argument == 0 => {
                PublishedAddress::zeroed().with_address(RELATIVE_CARD_ADDRESS).raw()
            }
            IO_SEND_OP_COND => OperatingConditions::zeroed()
                .with_voltage_window(IO_VOLTAGE_WINDOW)
                .with_functions(IO_FUNCTION_COUNT)
                .with_ready(true)
                .raw(),
            SELECT_CARD if PublishedAddress::from_raw(argument).address() == RELATIVE_CARD_ADDRESS => {
                CardStatus::zeroed().with_current_state(IO_ONLY_STATE).raw()
            }
            IO_RW_DIRECT => self.io_rw_direct(DirectArgument::from_raw(argument)),
            _ => return None,
        };

        Some(Response { status, transfer: None })
    }

    pub(super) fn write_extended(&mut self, argument: ExtendedArgument, value: u32) {
        self.write_backplane(argument.address() & BACKPLANE_ADDRESS_MASK, argument.count(), value);
    }

    fn io_rw_direct(&mut self, argument: DirectArgument) -> u32 {
        if argument.write() {
            self.write_register(argument.function(), argument.address(), argument.data());
        }

        let data = if !argument.write() || argument.read_after_write() {
            self.read_register(argument.function(), argument.address())
        } else {
            argument.data()
        };

        IoResponse::zeroed()
            .with_data(data)
            .with_current_state(COMMAND_STATE)
            .raw()
    }

    fn io_rw_extended(&mut self, argument: ExtendedArgument) -> Option<Response> {
        let supported = argument.function() == BACKPLANE_FUNCTION
            && !argument.block_mode()
            && argument.increment()
            && matches!(argument.count(), 2 | 4)
            && argument.address().is_multiple_of(u32::from(argument.count()));

        if !supported {
            return None;
        }

        let transfer = if argument.write() {
            Transfer::Write(argument)
        } else {
            Transfer::Read(self.read_backplane(argument.address() & BACKPLANE_ADDRESS_MASK, argument.count()))
        };

        Some(Response {
            status: IoResponse::zeroed().with_current_state(COMMAND_STATE).raw(),
            transfer: Some(transfer),
        })
    }

    fn read_register(&self, function: u8, address: u32) -> u8 {
        let value = match (function, address) {
            (COMMON_FUNCTION, IO_ENABLE | IO_READY) => Some(self.io_enable),
            (COMMON_FUNCTION, IO_INTERRUPT_ENABLE) => Some(self.io_interrupt_enable),
            (COMMON_FUNCTION, IO_ABORT) => Some(0),
            (COMMON_FUNCTION, BUS_INTERFACE_CONTROL) => Some(self.bus_control),
            (COMMON_FUNCTION, _) if FUNCTION_BLOCK_SIZE.contains(&address) => {
                Some(self.block_size[(address - FUNCTION_BLOCK_SIZE.start()) as usize])
            }
            (COMMON_FUNCTION, _) if COMMON_CIS_POINTER.contains(&address) => {
                Some(pointer_byte(COMMON_CIS, &COMMON_CIS_POINTER, address))
            }
            (COMMON_FUNCTION, _) if FUNCTION_CIS_POINTER.contains(&address) => {
                Some(pointer_byte(FUNCTION_CIS, &FUNCTION_CIS_POINTER, address))
            }
            (COMMON_FUNCTION, _) => read_cis(address),
            _ => None,
        };

        value.unwrap_or_else(|| {
            tracing::error!(function, address = format!("{address:05X}"), "unhandled SDIO card read");
            0
        })
    }

    fn write_register(&mut self, function: u8, address: u32, value: u8) {
        match (function, address) {
            (COMMON_FUNCTION, IO_ENABLE) => self.io_enable = value,
            (COMMON_FUNCTION, IO_INTERRUPT_ENABLE) => self.io_interrupt_enable = value,
            (COMMON_FUNCTION, BUS_INTERFACE_CONTROL) => self.bus_control = value,
            (COMMON_FUNCTION, _) if FUNCTION_BLOCK_SIZE.contains(&address) => {
                self.block_size[(address - FUNCTION_BLOCK_SIZE.start()) as usize] = value;
            }
            _ => tracing::error!(
                function,
                address = format!("{address:05X}"),
                value = format!("{value:02X}"),
                "unhandled SDIO card write"
            ),
        }
    }

    fn read_backplane(&self, address: u32, size: u16) -> u32 {
        let lane = 4 - address % 4 - size as u32;
        read_be_subword(self.read_core(address & !3), lane, size as u32)
    }

    fn write_backplane(&mut self, address: u32, size: u16, value: u32) {
        if address == WIRELESS * CORE_SIZE + PHY_ACCESS && size == 2 {
            self.phy_address = value as u16;
            return;
        }

        let lane = 4 - address % 4 - size as u32;
        let address = address & !3;
        let current = if size == 4 { 0 } else { self.read_core(address) };

        self.write_core(address, write_be_subword(current, lane, size as u32, value));
    }

    fn read_core(&self, address: u32) -> u32 {
        let core = address / CORE_SIZE;
        let offset = address % CORE_SIZE;

        match (core, offset) {
            (CHIPCOMMON, CHIP_ID) => ChipId::zeroed()
                .with_number(CHIP_NUMBER)
                .with_cores(CORES.len() as u8)
                .raw(),
            (WIRELESS, MAC_CONTROL) => self.mac_control.raw(),
            (WIRELESS, INTERRUPT_STATUS) => self.interrupt_status.raw(),
            (WIRELESS, OBJECT_ADDRESS) => self.object_address,
            (WIRELESS, OBJECT_DATA) => self.object_data.get(&self.object_address).copied().unwrap_or(0),
            (WIRELESS, CFP_START | CFP_START_LOW) => self.cfp_start,
            (WIRELESS, PHY_VERSION) => PhyVersion::zeroed().with_kind(G_PHY).with_revision(PHY_REVISION).raw(),
            (WIRELESS, RADIO_CONTROL) => self.radio_control,
            (WIRELESS, RADIO_DATA) if Halfwords::from_raw(self.radio_control).high() == RADIO_ID_REGISTER => {
                let id = Halfwords::from_raw(
                    RadioId::zeroed()
                        .with_number(RADIO_NUMBER)
                        .with_revision(RADIO_REVISION)
                        .raw(),
                );
                Halfwords::zeroed().with_low(id.high()).with_high(id.low()).raw()
            }
            (WIRELESS, PHY_ACCESS) => Halfwords::zeroed()
                .with_low(self.phy_address)
                .with_high(self.phy_registers.get(&self.phy_address).copied().unwrap_or(0))
                .raw(),
            (_, TARGET_STATE_LOW) if (core as usize) < CORES.len() => self.target_state[core as usize],
            (_, CORE_ID_LOW) if (core as usize) < CORES.len() => 0,
            (_, CORE_ID_HIGH) if (core as usize) < CORES.len() => {
                let Core { code, revision } = CORES[core as usize];
                CoreId::zeroed()
                    .with_code(code)
                    .with_revision(revision)
                    .with_broadcom_core(true)
                    .with_vendor(BROADCOM_VENDOR)
                    .raw()
            }
            _ => {
                tracing::error!(address = format!("{address:08X}"), "unhandled wifi backplane read");
                0
            }
        }
    }

    fn write_core(&mut self, address: u32, value: u32) {
        let core = address / CORE_SIZE;
        let offset = address % CORE_SIZE;

        match (core, offset) {
            (WIRELESS, MAC_CONTROL) => self.set_mac_control(MacControl::from_raw(value)),
            (WIRELESS, INTERRUPT_STATUS) => {
                self.interrupt_status = InterruptStatus::from_raw(self.interrupt_status.raw() & !value);
            }
            (WIRELESS, OBJECT_ADDRESS) => self.object_address = value,
            (WIRELESS, OBJECT_DATA) => {
                self.object_data.insert(self.object_address, value);
            }
            (WIRELESS, CFP_START | CFP_START_LOW) => self.cfp_start = value,
            (WIRELESS, RADIO_CONTROL) => self.radio_control = value,
            (WIRELESS, PHY_ACCESS) => {
                let access = Halfwords::from_raw(value);
                self.phy_address = access.low();
                self.phy_registers.insert(self.phy_address, access.high());
            }
            (_, TARGET_STATE_LOW) if (core as usize) < CORES.len() => {
                self.target_state[core as usize] = value;
                if core == WIRELESS && TargetState::from_raw(value).reset() {
                    self.mac_control = MacControl::default();
                    self.interrupt_status = InterruptStatus::default();
                }
            }
            _ => tracing::error!(
                address = format!("{address:08X}"),
                value = format!("{value:08X}"),
                "unhandled wifi backplane write"
            ),
        }
    }

    fn set_mac_control(&mut self, control: MacControl) {
        let was_running = self.mac_control.microcode_run() && !self.mac_control.microcode_jump_zero();
        let running = control.microcode_run() && !control.microcode_jump_zero();
        if running && !control.enabled() && (!was_running || self.mac_control.enabled()) {
            self.interrupt_status.set_mac_suspended(true);
        }
        self.mac_control = control;
    }
}

fn pointer_byte(pointer: u32, range: &RangeInclusive<u32>, address: u32) -> u8 {
    pointer.to_le_bytes()[(address - range.start()) as usize]
}

fn read_cis(address: u32) -> Option<u8> {
    if (COMMON_CIS..COMMON_CIS + CIS_SIZE).contains(&address) {
        return Some(CIS.get((address - COMMON_CIS) as usize).copied().unwrap_or(TUPLE_END));
    }

    if (FUNCTION_CIS..FUNCTION_CIS + CIS_SIZE).contains(&address) {
        return Some(TUPLE_END);
    }

    None
}
