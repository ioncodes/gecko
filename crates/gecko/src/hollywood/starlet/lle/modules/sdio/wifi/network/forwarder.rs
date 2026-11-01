use super::device::PacketDevice;
use super::{Frame, SERVER_ADDRESS, build_udp_packet, hle};
use mio::net::TcpStream;
use mio::{Events, Interest, Poll, Token};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::ChecksumCapabilities;
use smoltcp::socket::tcp;
use smoltcp::time::Instant as NetworkInstant;
use smoltcp::wire::{
    DnsFlags, DnsPacket, DnsQuestion, EthernetAddress, EthernetProtocol, HardwareAddress, IPV4_HEADER_LEN, IpCidr,
    Ipv4Packet, Ipv4Repr, TcpControl, TcpPacket, TcpRepr, UDP_HEADER_LEN,
};
use std::collections::HashMap;
use std::collections::hash_map::{Entry, RandomState};
use std::hash::BuildHasher;
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

const DNS_PORT: u16 = 53;
const GATEWAY_DNS: SocketAddrV4 = SocketAddrV4::new(SERVER_ADDRESS, DNS_PORT);
const PUBLIC_DNS: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);
const WIIMMFI_DNS: Ipv4Addr = Ipv4Addr::new(95, 217, 77, 181);
const UPSTREAM_DNS: SocketAddrV4 = SocketAddrV4::new(
    if cfg!(feature = "wiimmfi") {
        WIIMMFI_DNS
    } else {
        PUBLIC_DNS
    },
    DNS_PORT,
);
const MAX_FLOWS: usize = 128;
const TCP_BUFFER_SIZE: usize = 64 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const UDP_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_IPV4_PACKET_SIZE: usize = u16::MAX as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Flow {
    source: SocketAddrV4,
    destination: SocketAddrV4,
}

impl Flow {
    pub(super) fn new(ip: &Ipv4Repr, source_port: u16, destination_port: u16) -> Self {
        Self {
            source: SocketAddrV4::new(ip.src_addr, source_port),
            destination: SocketAddrV4::new(ip.dst_addr, destination_port),
        }
    }
}

struct UdpSession {
    socket: UdpSocket,
    last_activity: Instant,
}

impl UdpSession {
    fn bind(port: u16) -> io::Result<Self> {
        let socket = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)) {
            Ok(socket) => socket,
            Err(error) => {
                tracing::warn!(port, %error, "Wi-Fi UDP port unavailable on the host, using an ephemeral port");
                UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?
            }
        };
        socket.set_nonblocking(true)?;

        Ok(Self {
            socket,
            last_activity: Instant::now(),
        })
    }
}

pub(super) fn host_address() -> io::Result<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.connect(UPSTREAM_DNS)?;

    match socket.local_addr()? {
        SocketAddr::V4(address) if !address.ip().is_unspecified() => Ok(*address.ip()),
        address => Err(io::Error::other(format!("unexpected host address {address}"))),
    }
}

fn host_endpoint(destination: SocketAddrV4) -> SocketAddrV4 {
    if destination == GATEWAY_DNS {
        UPSTREAM_DNS
    } else {
        destination
    }
}

fn guest_endpoint(remote: SocketAddrV4) -> SocketAddrV4 {
    if remote == UPSTREAM_DNS { GATEWAY_DNS } else { remote }
}

enum Stream {
    Host {
        socket: TcpStream,
        token: Token,
        connected: bool,
        writable: bool,
    },
    Local(Box<dyn hle::Service>),
}

impl Stream {
    fn io(&mut self) -> &mut dyn hle::Service {
        match self {
            Self::Host { socket, .. } => socket,
            Self::Local(service) => service.as_mut(),
        }
    }

    fn finish_connect(&mut self, started: Instant) -> io::Result<bool> {
        let Self::Host {
            socket,
            connected,
            writable,
            ..
        } = self
        else {
            return Ok(true);
        };

        if *connected {
            return Ok(true);
        }

        if started.elapsed() >= CONNECT_TIMEOUT {
            return Err(ErrorKind::TimedOut.into());
        }

        if !*writable {
            return Ok(false);
        }

        *writable = false;

        if let Some(error) = socket.take_error()? {
            return Err(error);
        }

        match socket.peer_addr() {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotConnected => return Ok(false),
            #[cfg(unix)]
            Err(error) if error.raw_os_error() == Some(libc::EINPROGRESS) => return Ok(false),
            Err(error) => return Err(error),
        }

        socket.set_nodelay(true)?;
        *connected = true;

        Ok(true)
    }
}

impl hle::Service for TcpStream {
    fn shutdown_write(&mut self) -> io::Result<()> {
        self.shutdown(Shutdown::Write)
    }
}

struct Connection {
    stream: Stream,
    socket: SocketHandle,
    started: Instant,
    read_closed: bool,
    write_closed: bool,
    aborted: bool,
}

impl Connection {
    fn poll(&mut self, socket: &mut tcp::Socket) -> io::Result<()> {
        if !self.stream.finish_connect(self.started)? {
            return Ok(());
        }

        if socket.can_recv() {
            socket
                .recv(|bytes| transfer_result(self.stream.io().write(bytes)))
                .unwrap()?;
        }

        if !self.write_closed
            && !socket.may_recv()
            && !matches!(socket.state(), tcp::State::Listen | tcp::State::SynReceived)
        {
            self.stream.io().shutdown_write()?;
            self.write_closed = true;
        }

        if !self.read_closed && socket.can_send() {
            let result = socket
                .send(|bytes| {
                    let result = self.stream.io().read(bytes);
                    let length = result.as_ref().copied().unwrap_or(0);
                    (length, result)
                })
                .unwrap();

            match result {
                Ok(0) => {
                    self.read_closed = true;
                    socket.close();
                }
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
        }

        Ok(())
    }
}

pub(super) struct Forwarder {
    station: EthernetAddress,
    started: Instant,
    device: PacketDevice,
    interface: Interface,
    sockets: SocketSet<'static>,
    udp_sessions: HashMap<SocketAddrV4, UdpSession>,
    connections: HashMap<Flow, Connection>,
    host_poll: Poll,
    host_events: Events,
    next_token: usize,
    buffer: Box<[u8]>,
}

impl Forwarder {
    pub(super) fn new(station: EthernetAddress) -> Self {
        let mut device = PacketDevice::default();
        let mut config = Config::new(HardwareAddress::Ip);
        config.random_seed = RandomState::new().hash_one(station.0);

        let mut interface = Interface::new(config, &mut device, NetworkInstant::ZERO);
        interface.update_ip_addrs(|addresses| addresses.push(IpCidr::new(SERVER_ADDRESS.into(), 24)).unwrap());
        interface.routes_mut().add_default_ipv4_route(SERVER_ADDRESS).unwrap();
        interface.set_any_ip(true);

        Self {
            station,
            started: Instant::now(),
            device,
            interface,
            sockets: SocketSet::new(Vec::new()),
            udp_sessions: HashMap::new(),
            connections: HashMap::new(),
            host_poll: Poll::new().expect("failed to create Wi-Fi host socket poller"),
            host_events: Events::with_capacity(MAX_FLOWS),
            next_token: 0,
            buffer: vec![0; MAX_IPV4_PACKET_SIZE].into_boxed_slice(),
        }
    }

    pub(super) fn receive_udp(&mut self, flow: Flow, payload: &[u8]) {
        if let Err(error) = self.send_udp(flow, payload) {
            tracing::error!(?flow, %error, "Wi-Fi UDP forwarding failed");
        }
    }

    pub(super) fn receive_tcp(&mut self, ip: &Ipv4Repr, packet: &Ipv4Packet<&[u8]>) {
        let checksums = ChecksumCapabilities::default();
        let tcp_packet = TcpPacket::new_checked(packet.payload()).expect("invalid forwarded TCP packet");
        let tcp = TcpRepr::parse(&tcp_packet, &ip.src_addr.into(), &ip.dst_addr.into(), &checksums)
            .expect("invalid forwarded TCP checksum");
        let flow = Flow::new(ip, tcp.src_port, tcp.dst_port);

        if tcp.control == TcpControl::Syn
            && tcp.ack_number.is_none()
            && !self.connections.contains_key(&flow)
            && let Err(error) = self.connect(flow)
        {
            tracing::error!(?flow, %error, "Wi-Fi TCP connection failed");
        }

        if tcp.control == TcpControl::Rst
            && let Some(connection) = self.connections.get_mut(&flow)
        {
            connection.aborted = true;
        }

        if !self.device.push_incoming(packet.as_ref()) {
            tracing::error!("Wi-Fi TCP receive queue full");
        }
    }

    pub(super) fn poll(&mut self) -> Vec<Frame> {
        self.poll_host();

        let now = NetworkInstant::from(self.started);
        self.interface.poll(now, &mut self.device, &mut self.sockets);
        self.poll_connections();
        self.interface.poll(now, &mut self.device, &mut self.sockets);

        self.poll_udp();

        self.device
            .drain_outgoing()
            .map(|payload| Frame {
                destination: self.station,
                protocol: EthernetProtocol::Ipv4,
                payload,
            })
            .collect()
    }

    fn send_udp(&mut self, flow: Flow, payload: &[u8]) -> io::Result<()> {
        if let Some(response) = local_response(flow, payload) {
            queue_udp(&mut self.device, flow, &response);
            return Ok(());
        }

        let full = self.udp_sessions.len() >= MAX_FLOWS;
        let session = match self.udp_sessions.entry(flow.source) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(_) if full => return Err(io::Error::other("Wi-Fi UDP socket limit reached")),
            Entry::Vacant(entry) => entry.insert(UdpSession::bind(flow.source.port())?),
        };

        session.last_activity = Instant::now();

        match session.socket.send_to(payload, host_endpoint(flow.destination)) {
            Err(error) if error.kind() != ErrorKind::ConnectionReset => Err(error),
            _ => Ok(()),
        }
    }

    fn connect(&mut self, flow: Flow) -> io::Result<()> {
        if self.connections.len() >= MAX_FLOWS {
            return Err(io::Error::other("Wi-Fi TCP flow limit reached"));
        }

        let stream = match hle::service(flow.destination) {
            Some(service) => Stream::Local(service),
            None => self.connect_host(flow.destination)?,
        };

        let mut socket = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; TCP_BUFFER_SIZE]),
            tcp::SocketBuffer::new(vec![0; TCP_BUFFER_SIZE]),
        );
        socket.listen(flow.destination).unwrap();

        let connection = Connection {
            stream,
            socket: self.sockets.add(socket),
            started: Instant::now(),
            read_closed: false,
            write_closed: false,
            aborted: false,
        };
        self.connections.insert(flow, connection);

        tracing::debug!(?flow, "Wi-Fi TCP connection started");
        Ok(())
    }

    fn connect_host(&mut self, destination: SocketAddrV4) -> io::Result<Stream> {
        let mut socket = TcpStream::connect(host_endpoint(destination).into())?;
        let token = Token(self.next_token);
        self.next_token += 1;

        self.host_poll
            .registry()
            .register(&mut socket, token, Interest::READABLE | Interest::WRITABLE)?;

        Ok(Stream::Host {
            socket,
            token,
            connected: false,
            writable: false,
        })
    }

    fn poll_host(&mut self) {
        match self.host_poll.poll(&mut self.host_events, Some(Duration::ZERO)) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::Interrupted => return,
            Err(error) => {
                tracing::error!(%error, "Wi-Fi host socket poll failed");
                return;
            }
        }

        let events = self
            .host_events
            .iter()
            .filter(|event| event.is_writable() || event.is_error() || event.is_write_closed());

        for event in events {
            for connection in self.connections.values_mut() {
                if let Stream::Host { token, writable, .. } = &mut connection.stream
                    && *token == event.token()
                {
                    *writable = true;
                }
            }
        }
    }

    fn poll_connections(&mut self) {
        self.connections.retain(|flow, connection| {
            let socket = self.sockets.get_mut::<tcp::Socket>(connection.socket);

            if connection.aborted || (!socket.is_open() && !socket.can_recv()) {
                if let Stream::Host { socket: host, .. } = &mut connection.stream {
                    let _ = self.host_poll.registry().deregister(host);
                }

                self.sockets.remove(connection.socket);
                return false;
            }

            if let Err(error) = connection.poll(socket) {
                tracing::error!(?flow, %error, "Wi-Fi TCP forwarding failed");
                socket.abort();
                connection.aborted = true;
            }

            true
        });
    }

    fn poll_udp(&mut self) {
        self.udp_sessions.retain(|source, session| {
            while !self.device.outgoing_full() {
                match session.socket.recv_from(&mut self.buffer) {
                    Ok((length, SocketAddr::V4(remote))) => {
                        session.last_activity = Instant::now();

                        let flow = Flow {
                            source: *source,
                            destination: guest_endpoint(remote),
                        };

                        queue_udp(&mut self.device, flow, &self.buffer[..length]);
                    }
                    Ok((_, SocketAddr::V6(remote))) => {
                        tracing::error!(%source, %remote, "unsupported Wi-Fi UDP IPv6 datagram");
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
                    Err(error) => {
                        tracing::error!(%source, %error, "Wi-Fi UDP receive failed");
                        return false;
                    }
                }
            }

            session.last_activity.elapsed() < UDP_IDLE_TIMEOUT
        });
    }
}

fn queue_udp(device: &mut PacketDevice, flow: Flow, payload: &[u8]) {
    if IPV4_HEADER_LEN + UDP_HEADER_LEN + payload.len() > MAX_IPV4_PACKET_SIZE {
        tracing::error!(
            ?flow,
            length = payload.len(),
            "Wi-Fi UDP reply exceeds the IPv4 datagram size"
        );
        return;
    }

    if device.outgoing_full() {
        tracing::error!("Wi-Fi UDP reply queue full");
        return;
    }

    let packet = build_udp_packet(flow.destination, flow.source, payload.len(), |bytes| {
        bytes.copy_from_slice(payload)
    });

    device.push_outgoing(packet);
}

fn local_response(flow: Flow, payload: &[u8]) -> Option<Vec<u8>> {
    if flow.destination.port() == DNS_PORT
        && let Some(response) = dns_override(payload)
    {
        return Some(response);
    }

    hle::udp(flow.source, flow.destination, payload)
}

fn transfer_result(result: io::Result<usize>) -> (usize, io::Result<()>) {
    match result {
        Ok(0) => (0, Err(ErrorKind::WriteZero.into())),
        Ok(length) => (length, Ok(())),
        Err(error) if error.kind() == ErrorKind::WouldBlock => (0, Ok(())),
        Err(error) => (0, Err(error)),
    }
}

fn dns_override(bytes: &[u8]) -> Option<Vec<u8>> {
    let packet = DnsPacket::new_checked(bytes).ok()?;
    if packet.flags().contains(DnsFlags::RESPONSE) || packet.question_count() != 1 {
        return None;
    }

    let (_, question) = DnsQuestion::parse(packet.payload()).ok()?;
    let mut name = String::new();
    for label in packet.parse_name(question.name) {
        if !name.is_empty() {
            name.push('.');
        }

        name.push_str(std::str::from_utf8(label.ok()?).ok()?);
    }

    name.make_ascii_lowercase();
    tracing::debug!(%name, "Wi-Fi DNS query");

    hle::dns(&name, bytes)
}
