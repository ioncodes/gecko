use ieee80211::common::CapabilitiesInformation;
use ieee80211::elements::DSSSParameterSetElement;
use ieee80211::mac_parser::MACAddress;
use ieee80211::mgmt_frame::body::ProbeResponseBody;
use ieee80211::mgmt_frame::{ManagementFrameHeader, ProbeResponseFrame};
use ieee80211::scroll::ctx::{MeasureWith, TryIntoCtx};
use ieee80211::{element_chain, extended_supported_rates, ssid, supported_rates};

pub(super) const CHANNEL_FREQUENCY_OFFSET: u16 = {
    assert!(
        CHANNEL >= 1 && CHANNEL <= 13,
        "access point channel must be between 1 and 13"
    );
    CHANNEL_ONE_FREQUENCY_OFFSET + (CHANNEL as u16 - 1) * CHANNEL_SPACING_MHZ
};
pub(super) const SIGNAL_STRENGTH: i8 = -69;

const CHANNEL: u8 = 9;
const CHANNEL_ONE_FREQUENCY_OFFSET: u16 = 12;
const CHANNEL_SPACING_MHZ: u16 = 5;
const SSID: &str = "Gecko";
const BSSID: MACAddress = MACAddress::new([0x02, 0x13, 0x37, 0x04, 0x20, 0x69]);

const BEACON_INTERVAL: u16 = 100;

pub(super) fn probe_response(station: [u8; 6]) -> Vec<u8> {
    let frame = ProbeResponseFrame {
        header: ManagementFrameHeader {
            receiver_address: MACAddress::new(station),
            transmitter_address: BSSID,
            bssid: BSSID,
            ..Default::default()
        },
        body: ProbeResponseBody {
            timestamp: 0,
            beacon_interval: BEACON_INTERVAL,
            capabilities_info: CapabilitiesInformation::new().with_is_ess(true),
            elements: element_chain! {
                ssid!(SSID),
                supported_rates![1 B, 2 B, 5.5 B, 11 B, 6, 9, 12, 18],
                DSSSParameterSetElement { current_channel: CHANNEL },
                extended_supported_rates![24, 36, 48, 54]
            },
            ..Default::default()
        },
    };

    let mut bytes = vec![0; frame.measure_with(&false)];
    frame
        .try_into_ctx(&mut bytes, false)
        .expect("failed to serialize probe response");
    bytes
}
