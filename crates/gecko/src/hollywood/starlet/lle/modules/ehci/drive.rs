use super::storage::Storage;
use crate::vfs::{File, OpenOptions};
use std::io;
use std::path::Path;

pub(super) const OUT: u8 = 0;
pub(super) const IN: u8 = 1;
pub(super) const SETUP: u8 = 2;

// USB 2.0 section 9.6. One SCSI transparent interface, bulk-only protocol.
const DEVICE: [u8; 18] = [18, 1, 0, 2, 0, 0, 0, 64, 0xfe, 0xca, 1, 0x40, 0, 1, 1, 2, 3, 1];
#[rustfmt::skip]
const CONFIGURATION: [u8; 32] = [
    9, 2, 32, 0, 1, 1, 0, 0x80, 50,
    9, 4, 0, 0, 2, 8, 6, 0x50, 0,
    7, 5, 0x81, 2, 0, 2, 0,
    7, 5, 0x02, 2, 0, 2, 0,
];

fn descriptor(value: u16) -> Option<Vec<u8>> {
    match value {
        0x100 => Some(DEVICE.to_vec()),
        0x200 => Some(CONFIGURATION.to_vec()),
        0x300 => Some(vec![4, 3, 9, 4]),
        0x301..=0x303 => {
            let text = ["Gecko", "USB Flash Drive", "00000001"][usize::from(value - 0x301)];
            let mut data = vec![0, 3];
            data.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
            data[0] = data.len() as u8;
            Some(data)
        }
        0x600 => Some(vec![10, 6, 0, 2, 0, 0, 0, 64, 1, 0]),
        0x700 => {
            let mut other = CONFIGURATION;
            other[1] = 7;
            other[22..24].copy_from_slice(&64u16.to_le_bytes());
            other[29..31].copy_from_slice(&64u16.to_le_bytes());
            Some(other.to_vec())
        }
        _ => None,
    }
}

pub(super) struct Drive {
    storage: Storage<File>,
    pub(super) address: u8,
    pending_address: Option<u8>,
    configuration: u8,
    response: Vec<u8>,
}

impl Drive {
    pub(super) fn open(path: &Path, read_only: bool) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(!read_only).open(path)?;
        Ok(Self {
            storage: Storage::new(file, read_only)?,
            address: 0,
            pending_address: None,
            configuration: 0,
            response: Vec::new(),
        })
    }

    pub(super) fn reset(&mut self) {
        self.address = 0;
        self.pending_address = None;
        self.configuration = 0;
        self.response.clear();
        self.storage.reset();
    }

    pub(super) fn transfer(&mut self, endpoint: u8, pid: u8, data: &mut [u8]) -> Option<usize> {
        match (endpoint, pid) {
            (0, SETUP) => self.setup(data),
            (0, IN) if data.is_empty() => {
                // SET_ADDRESS takes effect after the status handshake (USB 9.4.6).
                if let Some(address) = self.pending_address.take() {
                    self.address = address;
                }
                Some(0)
            }
            (0, IN) => {
                let count = data.len().min(self.response.len());
                data[..count].copy_from_slice(&self.response[..count]);
                self.response.drain(..count);
                Some(count)
            }
            (0, OUT) if data.is_empty() => Some(0),
            (1, IN) if self.configuration == 1 => self.storage.bulk_in(data),
            (2, OUT) if self.configuration == 1 => self.storage.bulk_out(data),
            _ => None,
        }
    }

    fn setup(&mut self, data: &[u8]) -> Option<usize> {
        // Ignore wIndex: one interface and language, with no per-endpoint halt state.
        let &[kind, request, low, high, _, _, len_low, len_high] = data else {
            return None;
        };
        let value = u16::from_le_bytes([low, high]);
        let length = u16::from_le_bytes([len_low, len_high]);
        self.pending_address = None;
        tracing::debug!(kind, request, value, length, "USB setup");
        self.response = match (kind, request) {
            (0x80, 6) => descriptor(value)?,
            (0x00, 5) if value <= 127 => {
                self.pending_address = Some(low);
                Vec::new()
            }
            (0x00, 9) if value <= 1 => {
                self.configuration = low;
                self.storage.reset();
                Vec::new()
            }
            (0x80, 8) => vec![self.configuration],
            (0x80..=0x82, 0) => vec![0, 0],
            (0x81, 10) => vec![0],
            (0x01, 11) | (0x02, 1) if value == 0 => Vec::new(),
            (0xa1, 0xfe) => vec![0], // Get Max LUN
            (0x21, 0xff) => {
                self.storage.reset();
                Vec::new()
            }
            _ => {
                tracing::warn!(kind, request, value, "unhandled USB control request");
                return None;
            }
        };
        self.response.truncate(usize::from(length));
        Some(8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mass_storage_descriptors() {
        let device = descriptor(0x100).unwrap();
        assert_eq!(device[0] as usize, device.len());
        for index in &device[14..17] {
            let string = descriptor(0x300 | u16::from(*index)).unwrap();
            assert_eq!(string[0] as usize, string.len());
        }
        let config = descriptor(0x200).unwrap();
        assert_eq!(config.len(), usize::from(config[2]));
        assert_eq!(config[13..17], [2, 8, 6, 0x50]);
        assert_eq!(config[20..24], [0x81, 2, 0, 2]);
        assert_eq!(config[27..31], [2, 2, 0, 2]);
        assert_eq!(descriptor(0x700).unwrap()[22..24], [64, 0]);
    }
}
