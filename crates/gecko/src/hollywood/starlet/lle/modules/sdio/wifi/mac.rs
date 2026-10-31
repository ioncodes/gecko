mod receive;
mod transmit;

use super::access_point::{self, AccessPoint, Reply};
use super::{STATION_ADDRESS, network};
use crate::hollywood::starlet::lle::modules::sdio::microcode;
use crate::hollywood::starlet::lle::scheduler::{Event, Scheduler};
use receive::{PioReceiveControl, Receive};
use std::collections::{BTreeMap, VecDeque};
use transmit::{Transmit, TransmitControl, TransmitStatus};

const DMA_INTERRUPT_STATUS: u32 = 0x020;
const DMA_INTERRUPT_MASK: u32 = 0x024;
const MAC_CONTROL: u32 = 0x120;
const INTERRUPT_STATUS: u32 = 0x128;
const INTERRUPT_MASK: u32 = 0x12C;
const OBJECT_ADDRESS: u32 = 0x160;
const OBJECT_DATA: u32 = 0x164;
const TRANSMIT_STATUS_LOW: u32 = 0x170;
const TRANSMIT_STATUS_HIGH: u32 = 0x174;
const CFP_START: u32 = 0x18C;
const PIO_TRANSMIT_CONTROL: u32 = 0x300;
const PIO_TRANSMIT_DATA: u32 = 0x304;
const PIO_RECEIVE_CONTROL: u32 = 0x308;
const PIO_RECEIVE_DATA: u32 = 0x30C;
const PHY_VERSION: u32 = 0x3E0;
const CHANNEL: u32 = 0x3F0;
const RADIO_CONTROL: u32 = 0x3F4;
const RADIO_DATA: u32 = 0x3F8;
const PHY_ACCESS: u32 = 0x3FC;
const CFP_START_LOW: u32 = 0x604;

const PIO_STRIDE: u32 = 0x10;
const PIO_COUNT: usize = 6;
const TRANSMIT_ATTEMPTS: u8 = 1;

const OBJECT_INCREMENT_NONE: u8 = 0;
const OBJECT_INCREMENT_STREAM: u8 = 3;

const RADIO_ID_REGISTER: u16 = 1;
const G_PHY: u8 = 2;
const PHY_REVISION: u8 = 7;
const RADIO_NUMBER: u16 = 0x2050;
const RADIO_REVISION: u8 = 8;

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
struct ObjectAddress {
    #[bits(0..=15)]
    pub index: u16,
    #[bits(24..=25)]
    pub auto_increment: u8,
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
#[derive(Copy, Clone, Debug, Default)]
struct InterruptStatus {
    #[bits(0)]
    pub mac_suspended: bool,
    #[bits(15)]
    pub dma: bool,
    #[bits(29)]
    pub transmit_status: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug, Default)]
struct DmaInterrupt {
    #[bits(16)]
    pub receive: bool,
}

#[derive(Default)]
pub(super) struct Mac {
    control: MacControl,
    interrupt_status: InterruptStatus,
    interrupt_mask: u32,
    dma_interrupt_status: DmaInterrupt,
    dma_interrupt_mask: u32,

    receive: Receive,
    transmit: [Transmit; PIO_COUNT],
    transmit_status: VecDeque<TransmitStatus>,
    access_point: AccessPoint,

    channel: u16,
    object_address: ObjectAddress,
    object_data: BTreeMap<u32, u32>,
    cfp_start: u32,
    radio_control: u32,
    phy_address: u16,
    phy_registers: BTreeMap<u16, u16>,
}

impl Mac {
    pub(super) fn poll_network(&mut self, scheduler: &mut Scheduler) {
        if self.access_point.associated() && self.listening() && self.receive.idle() {
            for frame in self.access_point.poll_network() {
                self.queue_receive(&frame);
            }
        }

        scheduler.schedule_in(network::POLL_INTERVAL_STEPS, Event::NetworkPoll);
    }

    pub(super) fn beacon(&mut self, scheduler: &mut Scheduler) {
        if self.access_point.associated() && self.listening() {
            let beacon = self.access_point.beacon();
            self.queue_receive(&beacon);
        }

        self.access_point.advance_beacon_time();
        scheduler.schedule_in(access_point::BEACON_INTERVAL_STEPS, Event::Beacon);
    }

    pub(super) fn interrupt_pending(&self) -> bool {
        self.interrupt_status().raw() & self.interrupt_mask != 0
    }

    pub(super) fn reset(&mut self) {
        self.access_point.reset_network();
        self.control = MacControl::default();
        self.interrupt_status = InterruptStatus::default();
    }

    pub(super) fn write_fifo(&mut self, queue: usize, value: u32) {
        self.transmit[queue].write(value);
    }

    pub(super) fn read_receive_data(&mut self, data: &mut [u8]) {
        if self.receive.read(data) {
            self.dma_interrupt_status.set_receive(true);
        }
    }

    pub(super) fn read_fifo(&mut self, offset: u32, size: u16) -> Option<u32> {
        match offset {
            PIO_RECEIVE_DATA => {
                let mut data = [0; 4];
                self.read_receive_data(&mut data[..usize::from(size)]);
                Some(u32::from_le_bytes(data))
            }
            TRANSMIT_STATUS_HIGH => {
                self.transmit_status.pop_front();
                Some(0)
            }
            _ => None,
        }
    }

    pub(super) fn write_halfword(&mut self, offset: u32, value: u16) -> bool {
        if offset != PHY_ACCESS {
            return false;
        }

        self.phy_address = value;
        true
    }

    pub(super) fn read(&self, offset: u32) -> u32 {
        match offset {
            _ if let Some(queue) = pio_queue(offset, PIO_TRANSMIT_CONTROL) => self.transmit[queue].control.raw(),
            DMA_INTERRUPT_STATUS => self.dma_interrupt_status.raw(),
            DMA_INTERRUPT_MASK => self.dma_interrupt_mask,
            MAC_CONTROL => self.control.raw(),
            INTERRUPT_STATUS => self.interrupt_status().raw(),
            INTERRUPT_MASK => self.interrupt_mask,
            TRANSMIT_STATUS_LOW => self.transmit_status.front().map_or(0, |status| status.raw()),
            PIO_RECEIVE_CONTROL => self.receive.control().raw(),
            CHANNEL => Halfwords::zeroed().with_low(self.channel).raw(),
            OBJECT_ADDRESS => self.object_address.raw(),
            OBJECT_DATA => self.object_data.get(&self.object_key()).copied().unwrap_or(0),
            CFP_START | CFP_START_LOW => self.cfp_start,
            PHY_VERSION => PhyVersion::zeroed().with_kind(G_PHY).with_revision(PHY_REVISION).raw(),
            RADIO_CONTROL => self.radio_control,
            RADIO_DATA if Halfwords::from_raw(self.radio_control).high() == RADIO_ID_REGISTER => {
                let id = Halfwords::from_raw(
                    RadioId::zeroed()
                        .with_number(RADIO_NUMBER)
                        .with_revision(RADIO_REVISION)
                        .raw(),
                );

                Halfwords::zeroed().with_low(id.high()).with_high(id.low()).raw()
            }
            PHY_ACCESS => Halfwords::zeroed()
                .with_low(self.phy_address)
                .with_high(self.phy_registers.get(&self.phy_address).copied().unwrap_or(0))
                .raw(),
            _ => {
                tracing::error!(offset = format!("{offset:03X}"), "unhandled Wi-Fi MAC read");
                0
            }
        }
    }

    pub(super) fn write(&mut self, offset: u32, value: u32) {
        match offset {
            _ if let Some(queue) = pio_queue(offset, PIO_TRANSMIT_CONTROL) => {
                let control = TransmitControl::from_raw(value);
                if let Some((frame_id, frame)) = self.transmit[queue].set_control(control) {
                    self.transmit_frame(frame_id, &frame);
                }
            }
            _ if let Some(queue) = pio_queue(offset, PIO_TRANSMIT_DATA) => self.write_fifo(queue, value),
            DMA_INTERRUPT_STATUS => {
                self.dma_interrupt_status = DmaInterrupt::from_raw(self.dma_interrupt_status.raw() & !value);
            }
            DMA_INTERRUPT_MASK => self.dma_interrupt_mask = value,
            MAC_CONTROL => self.set_control(MacControl::from_raw(value)),
            INTERRUPT_STATUS => {
                self.interrupt_status = InterruptStatus::from_raw(self.interrupt_status.raw() & !value);
            }
            INTERRUPT_MASK => self.interrupt_mask = value,
            PIO_RECEIVE_CONTROL => {
                if self.receive.set_control(PioReceiveControl::from_raw(value)) {
                    self.dma_interrupt_status.set_receive(true);
                }
            }
            CHANNEL => self.channel = Halfwords::from_raw(value).low(),
            OBJECT_ADDRESS => self.object_address = ObjectAddress::from_raw(value),
            OBJECT_DATA => {
                self.object_data.insert(self.object_key(), value);

                match self.object_address.auto_increment() {
                    OBJECT_INCREMENT_NONE => {}
                    OBJECT_INCREMENT_STREAM => self
                        .object_address
                        .set_index(self.object_address.index().wrapping_add(1)),
                    mode => unimplemented!("Wi-Fi object write increment mode {mode}"),
                }
            }
            CFP_START | CFP_START_LOW => self.cfp_start = value,
            RADIO_CONTROL => self.radio_control = value,
            PHY_ACCESS => {
                let access = Halfwords::from_raw(value);
                self.phy_address = access.low();
                self.phy_registers.insert(self.phy_address, access.high());
            }
            _ => tracing::error!(
                offset = format!("{offset:03X}"),
                value = format!("{value:08X}"),
                "unhandled Wi-Fi MAC write"
            ),
        }
    }

    fn set_control(&mut self, control: MacControl) {
        let was_running = self.control.microcode_run() && !self.control.microcode_jump_zero();
        let running = control.microcode_run() && !control.microcode_jump_zero();
        if running && !control.enabled() && (!was_running || self.control.enabled()) {
            self.interrupt_status.set_mac_suspended(true);
        }

        self.control = control;
        self.receive_probe_response();
    }

    fn interrupt_status(&self) -> InterruptStatus {
        let dma = self.dma_interrupt_status.raw() & self.dma_interrupt_mask != 0;

        self.interrupt_status
            .with_dma(dma)
            .with_transmit_status(!self.transmit_status.is_empty())
    }

    fn object_key(&self) -> u32 {
        self.object_address.with_auto_increment(OBJECT_INCREMENT_NONE).raw()
    }

    fn listening(&self) -> bool {
        self.control.enabled() && self.channel == access_point::CHANNEL_FREQUENCY_OFFSET
    }

    fn transmit_frame(&mut self, frame_id: u16, frame: &[u8]) {
        #[cfg(feature = "dump-pcap")]
        capture_into_pcap(frame);

        let reply = if self.listening() {
            self.access_point.receive(frame)
        } else {
            Reply::default()
        };

        self.transmit_status.push_back(
            TransmitStatus::zeroed()
                .with_valid(true)
                .with_acknowledged(reply.acknowledged)
                .with_attempts(TRANSMIT_ATTEMPTS)
                .with_frame_id(frame_id),
        );

        tracing::debug!(
            frame_id,
            length = frame.len(),
            acknowledged = reply.acknowledged,
            "Wi-Fi transmit completion"
        );

        for response in reply.frames {
            self.queue_receive(&response);
        }
    }

    fn receive_probe_response(&mut self) {
        if !self.listening() || !self.receive.idle() {
            return;
        }

        let frame = self.access_point.probe_response(STATION_ADDRESS);

        self.queue_receive(&frame);
    }

    fn queue_receive(&mut self, frame: &[u8]) {
        #[cfg(feature = "dump-pcap")]
        capture_into_pcap(frame);

        let frame = microcode::prepend_receive_header(frame, access_point::SIGNAL_STRENGTH);
        if self.receive.push(frame) {
            self.dma_interrupt_status.set_receive(true);
        }
    }
}

pub(super) fn is_receive_fifo(offset: u32) -> bool {
    offset == PIO_RECEIVE_DATA
}

pub(super) fn transmit_queue(offset: u32) -> Option<usize> {
    pio_queue(offset, PIO_TRANSMIT_DATA)
}

fn pio_queue(offset: u32, register: u32) -> Option<usize> {
    let offset = offset.checked_sub(register)?;
    let queue = (offset / PIO_STRIDE) as usize;

    (offset.is_multiple_of(PIO_STRIDE) && queue < PIO_COUNT).then_some(queue)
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
