use crate::hollywood::starlet::lle::modules::sdio::wifi::network::SERVER_ADDRESS;
use std::net::SocketAddrV4;

const HOST_SUFFIXES: &[&str] = &[
    ".available.gs.nintendowifi.net",
    ".natneg1.gs.nintendowifi.net",
    ".natneg2.gs.nintendowifi.net",
    ".natneg3.gs.nintendowifi.net",
];

const AVAILABILITY_PORT: u16 = 27900;
const NAT_NEGOTIATION_PORT: u16 = 27901;

const AVAILABILITY_REQUEST: u8 = 0x09;
const AVAILABILITY_REPLY: [u8; 7] = [0xFE, 0xFD, AVAILABILITY_REQUEST, 0x00, 0x00, 0x00, 0x00];
const GAME_NAME_OFFSET: usize = 5;

const NAT_NEGOTIATION_VERSION: u8 = 3;
const NAT_NEGOTIATION_HEADER: [u8; 7] = [0xFD, 0xFC, 0x1E, 0x66, 0x6A, 0xB2, NAT_NEGOTIATION_VERSION];
const TYPE_OFFSET: usize = NAT_NEGOTIATION_HEADER.len();
const PUBLIC_IP_OFFSET: usize = 15;
const PUBLIC_PORT_OFFSET: usize = PUBLIC_IP_OFFSET + 4;
const PUBLIC_ADDRESS_END: usize = PUBLIC_PORT_OFFSET + 2;

const ERT_TEST: u8 = 0x02;
const ADDRESS_CHECK: u8 = 0x0A;
const ADDRESS_REPLY: u8 = 0x0B;
const NATIFY_REQUEST: u8 = 0x0C;

pub(super) fn serves(name: &str) -> bool {
    HOST_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
}

pub(super) fn udp(source: SocketAddrV4, destination: SocketAddrV4, request: &[u8]) -> Option<Vec<u8>> {
    if *destination.ip() != SERVER_ADDRESS {
        return None;
    }

    match destination.port() {
        AVAILABILITY_PORT => availability(request),
        NAT_NEGOTIATION_PORT => nat_negotiation(source, request),
        _ => None,
    }
}

fn availability(request: &[u8]) -> Option<Vec<u8>> {
    if request.first() != Some(&AVAILABILITY_REQUEST) {
        tracing::error!(request = %format!("{request:02X?}"), "unsupported GameSpy availability request");
        return None;
    }

    let game = request
        .get(GAME_NAME_OFFSET..)
        .and_then(|name| name.split(|&byte| byte == 0).next())
        .map(String::from_utf8_lossy);

    tracing::debug!(?game, "GameSpy availability reply");

    Some(AVAILABILITY_REPLY.to_vec())
}

fn nat_negotiation(source: SocketAddrV4, request: &[u8]) -> Option<Vec<u8>> {
    if !request.starts_with(&NAT_NEGOTIATION_HEADER) || request.len() < PUBLIC_ADDRESS_END {
        tracing::error!(request = %format!("{request:02X?}"), "unsupported GameSpy NAT negotiation request");
        return None;
    }

    let kind = request[TYPE_OFFSET];
    let mut reply = request.to_vec();

    match kind {
        NATIFY_REQUEST => {
            reply[TYPE_OFFSET] = ERT_TEST;
        }
        ADDRESS_CHECK => {
            reply[TYPE_OFFSET] = ADDRESS_REPLY;

            reply[PUBLIC_IP_OFFSET..PUBLIC_PORT_OFFSET].copy_from_slice(&source.ip().octets());
            reply[PUBLIC_PORT_OFFSET..PUBLIC_ADDRESS_END].copy_from_slice(&source.port().to_be_bytes());
        }
        _ => {
            tracing::error!(kind, request = %format!("{request:02X?}"), "unsupported GameSpy NAT negotiation packet");
            return None;
        }
    }

    tracing::debug!(kind, %source, "GameSpy NAT negotiation reply");

    Some(reply)
}
