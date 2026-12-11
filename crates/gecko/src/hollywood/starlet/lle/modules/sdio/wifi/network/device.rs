use smoltcp::phy::{self, Device, DeviceCapabilities, Medium};
use smoltcp::time::Instant;
use smoltcp::wire::{IPV4_HEADER_LEN, Ipv4Packet};
use std::collections::VecDeque;

pub(super) const MTU: usize = 1500;

const QUEUE_CAPACITY: usize = 256;
const FRAGMENT_OFFSET_UNIT: usize = 8;
const FRAGMENT_PAYLOAD_SIZE: usize = (MTU - IPV4_HEADER_LEN) / FRAGMENT_OFFSET_UNIT * FRAGMENT_OFFSET_UNIT;

#[derive(Default)]
pub(super) struct PacketDevice {
    incoming: VecDeque<Vec<u8>>,
    outgoing: VecDeque<Vec<u8>>,
    next_identification: u16,
}

impl PacketDevice {
    pub(super) fn push_incoming(&mut self, packet: &[u8]) -> bool {
        if self.incoming.len() >= QUEUE_CAPACITY {
            return false;
        }

        self.incoming.push_back(packet.to_vec());
        true
    }

    pub(super) fn push_outgoing(&mut self, packet: Vec<u8>) {
        if packet.len() <= MTU {
            self.outgoing.push_back(packet);
            return;
        }

        let identification = self.next_identification;
        self.next_identification = identification.wrapping_add(1);

        let (header, body) = packet.split_at(IPV4_HEADER_LEN);
        let chunks = body.chunks(FRAGMENT_PAYLOAD_SIZE);
        let count = chunks.len();

        for (index, chunk) in chunks.enumerate() {
            let mut fragment = [header, chunk].concat();
            let length = fragment.len() as u16;

            let mut ip = Ipv4Packet::new_unchecked(&mut fragment[..]);
            ip.set_total_len(length);
            ip.set_ident(identification);
            ip.set_dont_frag(false);
            ip.set_more_frags(index + 1 < count);
            ip.set_frag_offset((index * FRAGMENT_PAYLOAD_SIZE) as u16);
            ip.fill_checksum();

            self.outgoing.push_back(fragment);
        }

        tracing::debug!(length = packet.len(), fragments = count, "Wi-Fi IPv4 packet fragmented");
    }

    pub(super) fn outgoing_full(&self) -> bool {
        self.outgoing.len() >= QUEUE_CAPACITY
    }

    pub(super) fn drain_outgoing(&mut self) -> impl Iterator<Item = Vec<u8>> + '_ {
        self.outgoing.drain(..)
    }
}

impl Device for PacketDevice {
    type RxToken<'a> = ReceiveToken;
    type TxToken<'a> = TransmitToken<'a>;

    fn capabilities(&self) -> DeviceCapabilities {
        let mut capabilities = DeviceCapabilities::default();
        capabilities.medium = Medium::Ip;
        capabilities.max_transmission_unit = MTU;
        capabilities
    }

    fn receive(&mut self, _: Instant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        if self.outgoing_full() {
            return None;
        }

        let packet = self.incoming.pop_front()?;
        Some((ReceiveToken(packet), TransmitToken(&mut self.outgoing)))
    }

    fn transmit(&mut self, _: Instant) -> Option<Self::TxToken<'_>> {
        if self.outgoing_full() {
            return None;
        }

        Some(TransmitToken(&mut self.outgoing))
    }
}

pub(super) struct ReceiveToken(Vec<u8>);

impl phy::RxToken for ReceiveToken {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

pub(super) struct TransmitToken<'a>(&'a mut VecDeque<Vec<u8>>);

impl phy::TxToken for TransmitToken<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, length: usize, f: F) -> R {
        let mut packet = vec![0; length];
        let result = f(&mut packet);
        self.0.push_back(packet);
        result
    }
}
