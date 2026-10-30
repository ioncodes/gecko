use super::{access_point, microcode};
use crate::mmio::traits::{read_be_subword, write_be_subword};
use std::collections::{BTreeMap, VecDeque};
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
const DMA_INTERRUPT_STATUS: u32 = 0x020;
const DMA_INTERRUPT_MASK: u32 = 0x024;
const MAC_CONTROL: u32 = 0x120;
const INTERRUPT_STATUS: u32 = 0x128;
const INTERRUPT_MASK: u32 = 0x12C;
const OBJECT_ADDRESS: u32 = 0x160;
const OBJECT_DATA: u32 = 0x164;
const CFP_START: u32 = 0x18C;
const CFP_START_LOW: u32 = 0x604;
const PIO_RECEIVE_CONTROL: u32 = 0x308;
const PIO_RECEIVE_DATA: u32 = 0x30C;
const PHY_VERSION: u32 = 0x3E0;
const CHANNEL: u32 = 0x3F0;
const RADIO_CONTROL: u32 = 0x3F4;
const RADIO_DATA: u32 = 0x3F8;
const PHY_ACCESS: u32 = 0x3FC;
const TARGET_STATE_LOW: u32 = 0xF98;
const CORE_ID_LOW: u32 = 0xFF8;
const CORE_ID_HIGH: u32 = 0xFFC;

const RECEIVE_DATA_ADDRESS: u32 = WIRELESS * CORE_SIZE + PIO_RECEIVE_DATA;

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
    #[bits(15)]
    pub dma: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug, Default)]
struct DmaInterrupt {
    #[bits(16)]
    pub receive: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct PioReceiveControl {
    #[bits(0)]
    pub frame_ready: bool,
    #[bits(1)]
    pub data_ready: bool,
}

pub(super) enum Transfer {
    Read(VecDeque<u8>),
    Write(ExtendedArgument),
}

#[derive(Default)]
enum Receive {
    #[default]
    Idle,
    Pending(Vec<u8>),
    Reading(std::vec::IntoIter<u8>),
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
    interrupt_mask: u32,
    dma_interrupt_status: DmaInterrupt,
    dma_interrupt_mask: u32,
    receive: Receive,
    channel: u16,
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

    pub(super) fn interrupt_pending(&self) -> bool {
        self.interrupt_status().raw() & self.interrupt_mask != 0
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

        let receive_fifo = !argument.increment()
            && !argument.write()
            && address == RECEIVE_DATA_ADDRESS
            && size != 0
            && size.is_multiple_of(4);

        if argument.function() != BACKPLANE_FUNCTION || !(register || receive_fifo) {
            return None;
        }

        let transfer = if argument.write() {
            Transfer::Write(argument)
        } else if receive_fifo {
            let mut data = vec![0; size];
            self.read_receive_data(&mut data);
            Transfer::Read(data.into())
        } else {
            Transfer::Read(self.read_backplane(address, count).to_le_bytes().into())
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

    fn read_backplane(&mut self, address: u32, size: u16) -> u32 {
        if address == RECEIVE_DATA_ADDRESS {
            let mut data = [0; 4];
            self.read_receive_data(&mut data[..usize::from(size)]);
            return u32::from_le_bytes(data);
        }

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
            (WIRELESS, DMA_INTERRUPT_STATUS) => self.dma_interrupt_status.raw(),
            (WIRELESS, DMA_INTERRUPT_MASK) => self.dma_interrupt_mask,
            (WIRELESS, MAC_CONTROL) => self.mac_control.raw(),
            (WIRELESS, INTERRUPT_STATUS) => self.interrupt_status().raw(),
            (WIRELESS, INTERRUPT_MASK) => self.interrupt_mask,
            (WIRELESS, PIO_RECEIVE_CONTROL) => PioReceiveControl::zeroed()
                .with_frame_ready(matches!(self.receive, Receive::Pending(_)))
                .with_data_ready(matches!(self.receive, Receive::Reading(_)))
                .raw(),
            (WIRELESS, CHANNEL) => Halfwords::zeroed().with_low(self.channel).raw(),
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
            (WIRELESS, DMA_INTERRUPT_STATUS) => {
                self.dma_interrupt_status = DmaInterrupt::from_raw(self.dma_interrupt_status.raw() & !value);
            }
            (WIRELESS, DMA_INTERRUPT_MASK) => self.dma_interrupt_mask = value,
            (WIRELESS, MAC_CONTROL) => self.set_mac_control(MacControl::from_raw(value)),
            (WIRELESS, INTERRUPT_STATUS) => {
                self.interrupt_status = InterruptStatus::from_raw(self.interrupt_status.raw() & !value);
            }
            (WIRELESS, INTERRUPT_MASK) => self.interrupt_mask = value,
            (WIRELESS, PIO_RECEIVE_CONTROL) => self.set_receive_control(PioReceiveControl::from_raw(value)),
            (WIRELESS, CHANNEL) => self.channel = Halfwords::from_raw(value).low(),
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
        self.receive_probe_response();
    }

    fn interrupt_status(&self) -> InterruptStatus {
        let dma = self.dma_interrupt_status.raw() & self.dma_interrupt_mask != 0;
        self.interrupt_status.with_dma(dma)
    }

    fn receive_probe_response(&mut self) {
        let listening = self.mac_control.enabled() && self.channel == access_point::CHANNEL_FREQUENCY_OFFSET;
        if !listening || !matches!(self.receive, Receive::Idle) {
            return;
        }

        let frame = access_point::probe_response(STATION_ADDRESS);

        #[cfg(feature = "dump-pcap")]
        capture_into_pcap(&frame);

        self.receive = Receive::Pending(microcode::prepend_receive_header(&frame, access_point::SIGNAL_STRENGTH));
        self.dma_interrupt_status.set_receive(true);
    }

    fn set_receive_control(&mut self, control: PioReceiveControl) {
        if control.frame_ready()
            && let Receive::Pending(frame) = &mut self.receive
        {
            self.receive = Receive::Reading(std::mem::take(frame).into_iter());
        }

        if control.data_ready() {
            self.receive = Receive::Idle;
        }
    }

    fn read_receive_data(&mut self, data: &mut [u8]) {
        let Receive::Reading(frame) = &mut self.receive else {
            tracing::error!("wifi PIO receive data read without a ready frame");
            return;
        };

        data.fill_with(|| frame.next().unwrap_or(0));

        if frame.as_slice().is_empty() {
            self.receive = Receive::Idle;
        }
    }
}

#[cfg(feature = "dump-pcap")]
fn capture_into_pcap(frame: &[u8]) {
    use pcap_file::DataLink;
    use pcap_file::pcap::{PcapHeader, PcapPacket, PcapWriter};
    use std::fs::File;
    use std::sync::{LazyLock, Mutex};
    use std::time::{SystemTime, UNIX_EPOCH};

    static PCAP: LazyLock<Mutex<PcapWriter<File>>> = LazyLock::new(|| {
        let header = PcapHeader {
            datalink: DataLink::IEEE802_11,
            ..PcapHeader::default()
        };

        let file = File::create("capture.pcap").expect("failed to create pcap file");
        Mutex::new(PcapWriter::with_header(file, header).expect("failed to write pcap header"))
    });

    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let packet = PcapPacket::new(timestamp, frame.len() as u32, frame);
    let _ = PCAP.lock().unwrap().write_packet(&packet);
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
