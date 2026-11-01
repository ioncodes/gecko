mod device;
mod forwarder;
mod hle;

use crate::hollywood::starlet::lle::scheduler::STEPS_PER_MICROSECOND;
use forwarder::{Flow, Forwarder};
use smoltcp::phy::ChecksumCapabilities;
use smoltcp::wire::{
    ArpOperation, ArpPacket, ArpRepr, DHCP_CLIENT_PORT, DHCP_SERVER_PORT, DhcpMessageType, DhcpOpCode, DhcpOption,
    DhcpPacket, DhcpRepr, EthernetAddress, EthernetProtocol, IpProtocol, Ipv4Address, Ipv4Packet, Ipv4Repr, UdpPacket,
    UdpRepr,
};
use std::net::SocketAddrV4;

pub(super) const POLL_INTERVAL_STEPS: u64 = POLL_INTERVAL_MICROSECONDS * STEPS_PER_MICROSECOND;

const SERVER_ADDRESS: Ipv4Address = Ipv4Address::new(10, 0x13, 0x37, 0x67);
const CLIENT_ADDRESS: Ipv4Address = Ipv4Address::new(10, 0x13, 0x37, 0x69);
const SUBNET_MASK: Ipv4Address = Ipv4Address::new(255, 255, 255, 0);
const LEASE_SECONDS: u32 = 0x1337;
const HOP_LIMIT: u8 = 0x69;
const POLL_INTERVAL_MICROSECONDS: u64 = 2_000;

const MIN_DHCP_SIZE: usize = 300;
const DHCP_ROUTER_OPTION: u8 = 3;

const ROUTER_OPTIONS: &[DhcpOption] = &[DhcpOption {
    kind: DHCP_ROUTER_OPTION,
    data: &SERVER_ADDRESS.octets(),
}];

pub(super) struct Frame {
    pub(super) destination: EthernetAddress,
    pub(super) protocol: EthernetProtocol,
    pub(super) payload: Vec<u8>,
}

#[derive(Default)]
pub(super) struct Network {
    forwarder: Option<Forwarder>,
}

impl Network {
    pub(super) fn poll(&mut self) -> Vec<Frame> {
        self.forwarder.as_mut().map(Forwarder::poll).unwrap_or_default()
    }

    pub(super) fn receive(
        &mut self,
        protocol: EthernetProtocol,
        bytes: &[u8],
        station: EthernetAddress,
        gateway: EthernetAddress,
    ) -> Option<Frame> {
        match protocol {
            EthernetProtocol::Arp => arp(bytes, station, gateway),
            EthernetProtocol::Ipv4 => self.ipv4(bytes, station),
            protocol => {
                tracing::error!(?protocol, "unsupported Wi-Fi network protocol");
                None
            }
        }
    }

    fn ipv4(&mut self, bytes: &[u8], station: EthernetAddress) -> Option<Frame> {
        let checksums = ChecksumCapabilities::default();
        let packet = Ipv4Packet::new_checked(bytes).expect("invalid Wi-Fi IPv4 packet");
        let ip = Ipv4Repr::parse(&packet, &checksums).expect("invalid Wi-Fi IPv4 header or checksum");

        match ip.next_header {
            IpProtocol::Udp => {
                let udp_packet = UdpPacket::new_checked(packet.payload()).expect("invalid Wi-Fi UDP packet");
                let udp = UdpRepr::parse(&udp_packet, &ip.src_addr.into(), &ip.dst_addr.into(), &checksums)
                    .expect("invalid Wi-Fi UDP header or checksum");

                if udp.src_port == DHCP_CLIENT_PORT && udp.dst_port == DHCP_SERVER_PORT {
                    assert!(
                        ip.dst_addr == Ipv4Address::BROADCAST || ip.dst_addr == SERVER_ADDRESS,
                        "unexpected DHCP destination"
                    );
                    return dhcp(udp_packet.payload(), station);
                }

                let flow = Flow::new(&ip, udp.src_port, udp.dst_port);
                self.forwarder(station).receive_udp(flow, udp_packet.payload());
            }
            IpProtocol::Tcp => self.forwarder(station).receive_tcp(&ip, &packet),
            protocol => tracing::error!(?protocol, "unsupported Wi-Fi IP protocol"),
        }

        None
    }

    fn forwarder(&mut self, station: EthernetAddress) -> &mut Forwarder {
        self.forwarder.get_or_insert_with(|| Forwarder::new(station))
    }
}

fn arp(bytes: &[u8], station: EthernetAddress, gateway: EthernetAddress) -> Option<Frame> {
    let packet = ArpPacket::new_checked(bytes).expect("invalid Wi-Fi ARP packet");
    let ArpRepr::EthernetIpv4 {
        operation,
        source_hardware_addr,
        source_protocol_addr,
        target_protocol_addr,
        ..
    } = ArpRepr::parse(&packet).expect("unsupported Wi-Fi ARP format")
    else {
        unimplemented!("unsupported Wi-Fi ARP representation");
    };

    if operation != ArpOperation::Request || target_protocol_addr != SERVER_ADDRESS {
        return None;
    }

    assert_eq!(source_hardware_addr, station);

    let response = ArpRepr::EthernetIpv4 {
        operation: ArpOperation::Reply,
        source_hardware_addr: gateway,
        source_protocol_addr: SERVER_ADDRESS,
        target_hardware_addr: source_hardware_addr,
        target_protocol_addr: source_protocol_addr,
    };

    let mut bytes = vec![0; response.buffer_len()];
    response.emit(&mut ArpPacket::new_unchecked(&mut bytes[..]));

    tracing::debug!(address = %SERVER_ADDRESS, "ARP reply");

    Some(Frame {
        destination: station,
        protocol: EthernetProtocol::Arp,
        payload: bytes,
    })
}

fn dhcp(bytes: &[u8], station: EthernetAddress) -> Option<Frame> {
    let packet = DhcpPacket::new_checked(bytes).expect("invalid DHCP packet");
    assert_eq!(packet.opcode(), DhcpOpCode::Request);

    let request = DhcpRepr::parse(&packet).expect("invalid DHCP request");
    assert_eq!(request.client_hardware_address, station);
    assert!(request.relay_agent_ip.is_unspecified(), "DHCP relay is unsupported");

    if request.server_identifier.is_some_and(|server| server != SERVER_ADDRESS) {
        return None;
    }

    let message_type = match request.message_type {
        DhcpMessageType::Discover => DhcpMessageType::Offer,
        DhcpMessageType::Request => {
            let address = request.requested_ip.unwrap_or(request.client_ip);
            if address == CLIENT_ADDRESS {
                DhcpMessageType::Ack
            } else {
                DhcpMessageType::Nak
            }
        }
        kind => {
            tracing::error!(?kind, "unsupported DHCP message");
            return None;
        }
    };

    let declined = message_type == DhcpMessageType::Nak;

    let lease = DhcpRepr {
        message_type,
        transaction_id: request.transaction_id,
        secs: 0,
        client_hardware_address: request.client_hardware_address,
        client_ip: request.client_ip,
        your_ip: CLIENT_ADDRESS,
        server_ip: Ipv4Address::UNSPECIFIED,
        relay_agent_ip: Ipv4Address::UNSPECIFIED,
        broadcast: request.broadcast,
        router: None,
        subnet_mask: Some(SUBNET_MASK),
        requested_ip: None,
        client_identifier: request.client_identifier,
        server_identifier: Some(SERVER_ADDRESS),
        parameter_request_list: None,
        dns_servers: Some([SERVER_ADDRESS].into()),
        max_size: None,
        lease_duration: Some(LEASE_SECONDS),
        renew_duration: None,
        rebind_duration: None,
        additional_options: ROUTER_OPTIONS,
    };

    let response = if declined {
        DhcpRepr {
            client_ip: Ipv4Address::UNSPECIFIED,
            your_ip: Ipv4Address::UNSPECIFIED,
            subnet_mask: None,
            dns_servers: None,
            lease_duration: None,
            additional_options: &[],
            ..lease
        }
    } else {
        lease
    };

    let (destination, receiver) = if declined {
        (Ipv4Address::BROADCAST, EthernetAddress::BROADCAST)
    } else if !request.client_ip.is_unspecified() {
        (request.client_ip, station)
    } else if request.broadcast {
        (Ipv4Address::BROADCAST, EthernetAddress::BROADCAST)
    } else {
        (CLIENT_ADDRESS, station)
    };

    let payload_len = response.buffer_len().max(MIN_DHCP_SIZE);
    let bytes = build_udp_packet(
        SocketAddrV4::new(SERVER_ADDRESS, DHCP_SERVER_PORT),
        SocketAddrV4::new(destination, DHCP_CLIENT_PORT),
        payload_len,
        |bytes| {
            response
                .emit(&mut DhcpPacket::new_unchecked(bytes))
                .expect("failed to emit DHCP reply")
        },
    );

    tracing::debug!(?message_type, transaction_id = request.transaction_id, address = %CLIENT_ADDRESS, "DHCP reply");

    Some(Frame {
        destination: receiver,
        protocol: EthernetProtocol::Ipv4,
        payload: bytes,
    })
}

fn build_udp_packet(
    source: SocketAddrV4,
    destination: SocketAddrV4,
    payload_len: usize,
    emit_payload: impl FnOnce(&mut [u8]),
) -> Vec<u8> {
    let udp = UdpRepr {
        src_port: source.port(),
        dst_port: destination.port(),
    };
    let ip = Ipv4Repr {
        src_addr: *source.ip(),
        dst_addr: *destination.ip(),
        next_header: IpProtocol::Udp,
        payload_len: udp.header_len() + payload_len,
        hop_limit: HOP_LIMIT,
    };

    let checksums = ChecksumCapabilities::default();
    let mut bytes = vec![0; ip.buffer_len() + ip.payload_len];
    ip.emit(&mut Ipv4Packet::new_unchecked(&mut bytes[..]), &checksums);
    udp.emit(
        &mut UdpPacket::new_unchecked(&mut bytes[ip.buffer_len()..]),
        &ip.src_addr.into(),
        &ip.dst_addr.into(),
        payload_len,
        emit_payload,
        &checksums,
    );

    bytes
}
