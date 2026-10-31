use smoltcp::wire::{DnsFlags, DnsPacket, DnsQueryType, DnsQuestion};
use std::net::Ipv4Addr;

const HEADER_SIZE: u16 = 12;
const NAME_POINTER: u16 = 0xC000;
const CLASS_IN: u16 = 1;
const ANSWER_TTL: u32 = 60;

pub(super) fn answer(name: &str, query: &[u8], address: Ipv4Addr) -> Option<Vec<u8>> {
    let packet = DnsPacket::new_checked(query).ok()?;
    let (_, question) = DnsQuestion::parse(packet.payload()).ok()?;
    if question.type_ != DnsQueryType::A {
        return None;
    }

    assert_eq!(packet.authority_record_count(), 0, "unsupported DNS authority records");
    assert_eq!(
        packet.additional_record_count(),
        0,
        "unsupported DNS additional records"
    );

    let mut reply = query.to_vec();
    let mut packet = DnsPacket::new_unchecked(&mut reply[..]);
    let recursion = packet.flags() & DnsFlags::RECURSION_DESIRED;
    packet.set_flags(recursion | DnsFlags::RESPONSE | DnsFlags::RECURSION_AVAILABLE);
    packet.set_answer_record_count(1);

    let address = address.octets();
    let length = u16::try_from(address.len()).unwrap();

    reply.extend_from_slice(&(NAME_POINTER | HEADER_SIZE).to_be_bytes());
    reply.extend_from_slice(&u16::from(DnsQueryType::A).to_be_bytes());
    reply.extend_from_slice(&CLASS_IN.to_be_bytes());
    reply.extend_from_slice(&ANSWER_TTL.to_be_bytes());
    reply.extend_from_slice(&length.to_be_bytes());
    reply.extend_from_slice(&address);

    tracing::debug!(%name, address = %Ipv4Addr::from(address), "Wi-Fi DNS override");

    Some(reply)
}
