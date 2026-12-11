mod connection_test;
mod gamespy;
mod resolver;

use super::SERVER_ADDRESS;
use connection_test::ConnectionTest;
use std::io::{self, Read, Write};
use std::net::SocketAddrV4;

// Return a complete DNS reply with the query's transaction ID or None to forward it.
// Names are lowercase and have no trailing dot. The query includes the DNS header.
pub(super) fn dns(name: &str, query: &[u8]) -> Option<Vec<u8>> {
    if name == connection_test::HOST {
        return resolver::answer(name, query, *connection_test::ADDRESS.ip());
    }

    if !cfg!(feature = "wiimmfi") && gamespy::serves(name) {
        return resolver::answer(name, query, SERVER_ADDRESS);
    }

    None
}

// Return a UDP response payload or None to forward the UDP packet through the host.
pub(super) fn udp(source: SocketAddrV4, destination: SocketAddrV4, request: &[u8]) -> Option<Vec<u8>> {
    gamespy::udp(source, destination, request)
}

// Return a local service for a destination or None to connect through the host.
// DNS overrides can direct selected names to an address handled here.
pub(super) fn service(destination: SocketAddrV4) -> Option<Box<dyn Service>> {
    if destination == connection_test::ADDRESS {
        return Some(Box::new(ConnectionTest::default()));
    }

    None
}

// Reads and writes must not block. WouldBlock means retry later and a zero read means EOF.
// Requests can arrive in fragments. Keep parsing state in the service implementation.
pub(super) trait Service: Read + Write + Send {
    fn shutdown_write(&mut self) -> io::Result<()>;
}
