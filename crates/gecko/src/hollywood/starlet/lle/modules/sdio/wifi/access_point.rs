use super::network;
use crate::hollywood::starlet::lle::scheduler::STEPS_PER_MICROSECOND;
use ieee80211::common::{
    AssociationID, CapabilitiesInformation, DataFrameSubtype, FrameType, IEEE80211AuthenticationAlgorithmNumber,
    SequenceControl, TU,
};
use ieee80211::data_frame::DataFrame;
use ieee80211::data_frame::builder::DataFrameBuilder;
use ieee80211::elements::{DSSSParameterSetElement, ReadElements};
use ieee80211::mac_parser::{BROADCAST, MACAddress};
use ieee80211::mgmt_frame::body::{AssociationResponseBody, AuthenticationBody, BeaconBody, ProbeResponseBody};
use ieee80211::mgmt_frame::{
    AssociationRequestFrame, AssociationResponseFrame, AuthenticationFrame, BeaconFrame, ManagementFrameHeader,
    ProbeResponseFrame,
};
use ieee80211::scroll::Pread;
use ieee80211::scroll::ctx::{MeasureWith, TryIntoCtx};
use ieee80211::{GenericFrame, element_chain, extended_supported_rates, ssid, supported_rates};
use smoltcp::wire::{EthernetAddress, EthernetProtocol};

pub(super) const CHANNEL_FREQUENCY_OFFSET: u16 = {
    assert!(
        CHANNEL >= 1 && CHANNEL <= 13,
        "access point channel must be between 1 and 13"
    );
    CHANNEL_ONE_FREQUENCY_OFFSET + (CHANNEL as u16 - 1) * CHANNEL_SPACING_MHZ
};
pub(super) const SIGNAL_STRENGTH: i8 = -69;
pub(super) const BEACON_INTERVAL_STEPS: u64 = BEACON_INTERVAL_MICROSECONDS * STEPS_PER_MICROSECOND;

const CHANNEL: u8 = 9;
const CHANNEL_ONE_FREQUENCY_OFFSET: u16 = 12;
const CHANNEL_SPACING_MHZ: u16 = 5;
const SSID: &str = "Gecko";
const BSSID: MACAddress = MACAddress::new([0x02, 0x13, 0x37, 0x04, 0x20, 0x69]);
const CAPABILITIES: CapabilitiesInformation = CapabilitiesInformation::new().with_is_ess(true);

const BEACON_INTERVAL: u16 = 100;
const BEACON_INTERVAL_MICROSECONDS: u64 = BEACON_INTERVAL as u64 * TU.as_micros() as u64;
const SEQUENCE_COUNT: u16 = 4096;

const AUTHENTICATION_REQUEST_SEQUENCE: u16 = 1;
const AUTHENTICATION_RESPONSE_SEQUENCE: u16 = 2;
const ASSOCIATION_ID: u16 = 0x67;

const LLC_SNAP_SAP: u8 = 0xAA;
const LLC_UNNUMBERED_INFORMATION: u8 = 0x03;
const LLC_SNAP_HEADER: [u8; 6] = [LLC_SNAP_SAP, LLC_SNAP_SAP, LLC_UNNUMBERED_INFORMATION, 0, 0, 0];

macro_rules! beacon_elements {
    () => {
        element_chain! {
            ssid!(SSID),
            supported_rates![1 B, 2 B, 5.5 B, 11 B, 6, 9, 12, 18],
            DSSSParameterSetElement { current_channel: CHANNEL },
            extended_supported_rates![24, 36, 48, 54]
        }
    };
}

enum Station {
    Authenticated(MACAddress),
    Associated(MACAddress),
}

impl Station {
    fn address(&self) -> MACAddress {
        match *self {
            Station::Authenticated(address) | Station::Associated(address) => address,
        }
    }
}

#[derive(Default)]
pub(super) struct Reply {
    pub(super) acknowledged: bool,
    pub(super) frames: Vec<Vec<u8>>,
}

#[derive(Default)]
pub(super) struct AccessPoint {
    station: Option<Station>,
    network: network::Network,
    sequence: u16,
    timestamp: u64,
}

impl AccessPoint {
    pub(super) fn reset_network(&mut self) {
        self.network = network::Network::default();
    }

    #[cfg(not(target_family = "wasm"))]
    pub(super) fn poll_network(&mut self) -> Vec<Vec<u8>> {
        self.network
            .poll()
            .into_iter()
            .map(|response| self.data_frame(response))
            .collect()
    }

    pub(super) fn advance_beacon_time(&mut self) {
        self.timestamp += BEACON_INTERVAL_MICROSECONDS;
    }

    pub(super) fn associated(&self) -> bool {
        matches!(self.station, Some(Station::Associated(_)))
    }

    pub(super) fn receive(&mut self, bytes: &[u8]) -> Reply {
        let frame = GenericFrame::new(bytes, false).expect("invalid outgoing Wi-Fi frame");
        if frame.address_1() != BSSID {
            return Reply::default();
        }

        if let Some(request) = frame.parse_to_typed::<AuthenticationFrame>() {
            return self.authenticate(request.expect("invalid Wi-Fi authentication request"));
        }

        if let Some(request) = frame.parse_to_typed::<AssociationRequestFrame>() {
            return self.associate(request.expect("invalid Wi-Fi association request"));
        }

        match frame.frame_control_field().frame_type() {
            FrameType::Data(DataFrameSubtype::Null) => self.acknowledge_data(frame.address_2()),
            FrameType::Data(DataFrameSubtype::Data) => {
                let request = bytes
                    .pread_with::<DataFrame>(0, false)
                    .expect("invalid Wi-Fi data frame");
                self.receive_data(request)
            }
            kind => {
                tracing::error!(?kind, "unsupported Wi-Fi frame to virtual AP");
                Reply::default()
            }
        }
    }

    pub(super) fn beacon(&mut self) -> Vec<u8> {
        serialize(BeaconFrame {
            header: self.header(BROADCAST),
            body: BeaconBody {
                timestamp: self.timestamp,
                beacon_interval: BEACON_INTERVAL,
                capabilities_info: CAPABILITIES,
                elements: beacon_elements!(),
                ..Default::default()
            },
        })
    }

    pub(super) fn probe_response(&mut self, station: [u8; 6]) -> Vec<u8> {
        serialize(ProbeResponseFrame {
            header: self.header(MACAddress::new(station)),
            body: ProbeResponseBody {
                timestamp: 0,
                beacon_interval: BEACON_INTERVAL,
                capabilities_info: CAPABILITIES,
                elements: beacon_elements!(),
                ..Default::default()
            },
        })
    }

    fn authenticate(&mut self, request: AuthenticationFrame) -> Reply {
        assert_eq!(
            request.body.authentication_algorithm_number,
            IEEE80211AuthenticationAlgorithmNumber::OpenSystem
        );
        assert_eq!(
            request.body.authentication_transaction_sequence_number,
            AUTHENTICATION_REQUEST_SEQUENCE
        );

        let station = request.header.transmitter_address;
        self.reset_network();
        self.station = Some(Station::Authenticated(station));

        let response = AuthenticationFrame {
            header: self.header(station),
            body: AuthenticationBody::<ReadElements> {
                authentication_transaction_sequence_number: AUTHENTICATION_RESPONSE_SEQUENCE,
                ..Default::default()
            },
        };

        tracing::debug!("Wi-Fi open authentication response");

        Reply {
            acknowledged: true,
            frames: vec![serialize(response)],
        }
    }

    fn associate(&mut self, request: AssociationRequestFrame) -> Reply {
        let station = request.header.transmitter_address;
        assert_eq!(
            self.station.as_ref().map(Station::address),
            Some(station),
            "Wi-Fi association before authentication"
        );

        let response = AssociationResponseFrame {
            header: self.header(station),
            body: AssociationResponseBody {
                capabilities_info: CAPABILITIES,
                association_id: AssociationID::new_checked(ASSOCIATION_ID),
                elements: element_chain! {
                    supported_rates![1 B, 2 B, 5.5 B, 11 B, 6, 9, 12, 18],
                    extended_supported_rates![24, 36, 48, 54]
                },
                ..Default::default()
            },
        };

        tracing::debug!("Wi-Fi association response");

        self.station = Some(Station::Associated(station));

        Reply {
            acknowledged: true,
            frames: vec![serialize(response), self.beacon()],
        }
    }

    fn acknowledge_data(&self, transmitter: Option<MACAddress>) -> Reply {
        let acknowledged = match self.station {
            Some(Station::Associated(address)) => transmitter == Some(address),
            _ => false,
        };

        Reply {
            acknowledged,
            frames: Vec::new(),
        }
    }

    fn receive_data(&mut self, frame: DataFrame) -> Reply {
        let station = frame.header.address_2;
        let mut reply = self.acknowledge_data(Some(station));
        if !reply.acknowledged {
            return reply;
        }

        assert!(
            frame.header.fcf_flags.to_ds() && !frame.header.fcf_flags.from_ds(),
            "unsupported Wi-Fi data direction"
        );

        let payload = frame.payload.expect("Wi-Fi data frame without a payload");
        let Some((protocol, packet)) = decapsulate(payload) else {
            tracing::error!("unsupported Wi-Fi LLC header");
            return reply;
        };

        let station = EthernetAddress(station.0);
        let gateway = EthernetAddress(BSSID.0);
        if let Some(response) = self.network.receive(protocol, packet, station, gateway) {
            reply.frames.push(self.data_frame(response));
        }

        reply
    }

    fn data_frame(&mut self, response: network::Frame) -> Vec<u8> {
        let payload = encapsulate(response.protocol, &response.payload);
        let mut frame = DataFrameBuilder::new()
            .from_ds()
            .category_data()
            .payload(payload.as_slice())
            .destination_address(MACAddress::new(response.destination.0))
            .source_address(BSSID)
            .bssid(BSSID)
            .build();
        frame.header.sequence_control = self.next_sequence();

        serialize(frame)
    }

    fn next_sequence(&mut self) -> SequenceControl {
        self.sequence = (self.sequence + 1) % SEQUENCE_COUNT;
        SequenceControl::new().with_sequence_number(self.sequence)
    }

    fn header(&mut self, station: MACAddress) -> ManagementFrameHeader {
        ManagementFrameHeader {
            receiver_address: station,
            transmitter_address: BSSID,
            bssid: BSSID,
            sequence_control: self.next_sequence(),
            ..Default::default()
        }
    }
}

fn decapsulate(payload: &[u8]) -> Option<(EthernetProtocol, &[u8])> {
    let (protocol, packet) = payload.strip_prefix(&LLC_SNAP_HEADER)?.split_first_chunk()?;
    Some((EthernetProtocol::from(u16::from_be_bytes(*protocol)), packet))
}

fn encapsulate(protocol: EthernetProtocol, packet: &[u8]) -> Vec<u8> {
    [&LLC_SNAP_HEADER[..], &u16::from(protocol).to_be_bytes(), packet].concat()
}

fn serialize(frame: impl MeasureWith<bool> + TryIntoCtx<bool, Error = ieee80211::scroll::Error>) -> Vec<u8> {
    let mut bytes = vec![0; frame.measure_with(&false)];
    frame
        .try_into_ctx(&mut bytes, false)
        .expect("failed to serialize AP frame");

    bytes
}
