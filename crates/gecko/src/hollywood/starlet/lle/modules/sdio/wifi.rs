mod access_point;
mod backplane;
mod mac;
mod network;

use crate::hollywood::starlet::lle::scheduler::Scheduler;
use backplane::Backplane;
use std::collections::VecDeque;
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
const BACKPLANE_ADDRESS_MASK: u32 = 0x7FFF;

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
const STATION_ADDRESS: [u8; 6] = [0x02, 0, 0, 0, 0, 1];

#[rustfmt::skip]
const CIS: &[u8] = &[
    TUPLE_VENDOR, 2, BOARD_REVISION, 1,
    TUPLE_VENDOR, 2, ANTENNAS, 1,
    TUPLE_FUNCTION_EXTENSION, 2 + STATION_ADDRESS.len() as u8, LAN_NODE_ID, STATION_ADDRESS.len() as u8,
    STATION_ADDRESS[0], STATION_ADDRESS[1], STATION_ADDRESS[2],
    STATION_ADDRESS[3], STATION_ADDRESS[4], STATION_ADDRESS[5],
    TUPLE_END,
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

pub(super) enum Transfer {
    Read(VecDeque<u8>),
    Write(ExtendedArgument),
    WriteFifo { queue: usize, remaining: usize },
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
    backplane: Backplane,
}

impl Wifi {
    pub(super) fn poll_network(&mut self, scheduler: &mut Scheduler) {
        self.backplane.mac.poll_network(scheduler);
    }

    pub(super) fn beacon(&mut self, scheduler: &mut Scheduler) {
        self.backplane.mac.beacon(scheduler);
    }

    pub(super) fn interrupt_pending(&self) -> bool {
        self.backplane.mac.interrupt_pending()
    }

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
        self.backplane
            .write(argument.address() & BACKPLANE_ADDRESS_MASK, argument.count(), value);
    }

    pub(super) fn write_fifo(&mut self, queue: usize, value: u32) {
        self.backplane.mac.write_fifo(queue, value);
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
        let address = argument.address() & BACKPLANE_ADDRESS_MASK;
        let count = argument.count();
        let size = if argument.block_mode() {
            usize::from(count) * usize::from(u16::from_le_bytes(self.block_size))
        } else {
            usize::from(count)
        };

        let register = argument.increment()
            && !argument.block_mode()
            && matches!(count, 2 | 4)
            && address.is_multiple_of(u32::from(count));

        let fifo = !argument.increment() && size != 0 && size.is_multiple_of(4);
        let receive_fifo = fifo && !argument.write() && backplane::is_receive_fifo(address);
        let transmit_queue = (fifo && argument.write())
            .then(|| backplane::transmit_queue(address))
            .flatten();

        if argument.function() != BACKPLANE_FUNCTION || !(register || receive_fifo || transmit_queue.is_some()) {
            return None;
        }

        let transfer = if let Some(queue) = transmit_queue {
            Transfer::WriteFifo { queue, remaining: size }
        } else if argument.write() {
            Transfer::Write(argument)
        } else if receive_fifo {
            let mut data = vec![0; size];
            self.backplane.mac.read_receive_data(&mut data);
            Transfer::Read(data.into())
        } else {
            Transfer::Read(self.backplane.read(address, count).to_le_bytes().into())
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
