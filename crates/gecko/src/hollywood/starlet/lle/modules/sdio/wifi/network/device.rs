use smoltcp::phy::{self, Device, DeviceCapabilities, Medium};
use smoltcp::time::Instant;
use std::collections::VecDeque;

pub(super) const MTU: usize = 1500;

const QUEUE_CAPACITY: usize = 256;

#[derive(Default)]
pub(super) struct PacketDevice {
    incoming: VecDeque<Vec<u8>>,
    outgoing: VecDeque<Vec<u8>>,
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
        self.outgoing.push_back(packet);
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
