use std::io::{self, Read, Seek, SeekFrom, Write};

const SECTOR_SIZE: u32 = 512;

// SCSI operation codes (SPC/SBC). Codes below 0x20 have 6-byte CDBs.
const TEST_UNIT_READY: u8 = 0x00;
const REQUEST_SENSE: u8 = 0x03;
const INQUIRY: u8 = 0x12;
const MODE_SENSE_6: u8 = 0x1a;
const START_STOP_UNIT: u8 = 0x1b;
const PREVENT_ALLOW_MEDIUM_REMOVAL: u8 = 0x1e;
const READ_CAPACITY_10: u8 = 0x25;
const READ_10: u8 = 0x28;
const WRITE_10: u8 = 0x2a;
const SYNCHRONIZE_CACHE_10: u8 = 0x35;

// Sense data for a failed command: (sense key, additional sense code).
type Sense = (u8, u8);
const INVALID_OPCODE: Sense = (0x05, 0x20); // ILLEGAL REQUEST
const LBA_OUT_OF_RANGE: Sense = (0x05, 0x21); // ILLEGAL REQUEST
const INVALID_FIELD_IN_CDB: Sense = (0x05, 0x24); // ILLEGAL REQUEST
const WRITE_ERROR: Sense = (0x03, 0x0c); // MEDIUM ERROR
const READ_ERROR: Sense = (0x03, 0x11); // MEDIUM ERROR
const INTERNAL_FAILURE: Sense = (0x04, 0x44); // HARDWARE ERROR
const WRITE_PROTECTED: Sense = (0x07, 0x27); // DATA PROTECT

// bCSWStatus values of the bulk-only transport's command status wrapper.
const CSW_FAILED: u8 = 1;
const CSW_PHASE_ERROR: u8 = 2;

pub(super) trait DiskImage: Read + Write + Seek {
    fn synchronize(&mut self) -> io::Result<()>;
}

impl DiskImage for crate::vfs::File {
    fn synchronize(&mut self) -> io::Result<()> {
        // The web VFS is memory-only; native File::flush does not persist data.
        #[cfg(all(target_family = "wasm", target_os = "unknown"))]
        return self.flush();
        #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
        self.sync_data()
    }
}

// BOT 1.0 sections 5.1 and 5.2: the wrappers are little-endian, but
// the SCSI command and response fields inside the transport are big-endian.
#[derive(Default)]
struct Status {
    tag: [u8; 4],
    residue: u32,
    result: u8,
}

impl Status {
    fn bytes(&self) -> [u8; 13] {
        let mut data = [0; 13];
        data[..4].copy_from_slice(b"USBS");
        data[4..8].copy_from_slice(&self.tag);
        data[8..12].copy_from_slice(&self.residue.to_le_bytes());
        data[12] = self.result;
        data
    }
}

enum Phase {
    Command,
    Reply(io::Cursor<Vec<u8>>),
    Read,
    Write,
    Discard(u32),
    Status,
    Stalled,
}

pub(super) struct Storage<Image> {
    image: Image,
    read_only: bool,
    last_sector: u32,
    phase: Phase,
    status: Status,
    sense: Sense,
}

impl<Image: DiskImage> Storage<Image> {
    pub(super) fn new(mut image: Image, read_only: bool) -> io::Result<Self> {
        let size = image.seek(SeekFrom::End(0))?;
        let sectors = size / u64::from(SECTOR_SIZE);
        if !size.is_multiple_of(u64::from(SECTOR_SIZE)) || !(1..=1 << 32).contains(&sectors) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected 512-byte sectors (512 bytes to 2 TiB)",
            ));
        }
        Ok(Self {
            image,
            read_only,
            last_sector: (sectors - 1) as u32,
            phase: Phase::Command,
            status: Status::default(),
            sense: (0, 0),
        })
    }

    pub(super) fn reset(&mut self) {
        self.phase = Phase::Command;
        self.sense = (0, 0);
    }

    pub(super) fn bulk_out(&mut self, data: &[u8]) -> Option<usize> {
        match self.phase {
            Phase::Command => self.command(data)?,
            Phase::Write if data.len() <= self.status.residue as usize => {
                if let Err(error) = self.image.write_all(data) {
                    tracing::error!(%error, "USB drive write failed");
                    self.fail(WRITE_ERROR);
                    return self.discard(data, self.status.residue);
                }
                self.status.residue -= data.len() as u32;
                if self.status.residue == 0 {
                    self.phase = Phase::Status;
                }
            }
            Phase::Discard(remaining) => return self.discard(data, remaining),
            _ => return None,
        }
        Some(data.len())
    }

    fn discard(&mut self, data: &[u8], remaining: u32) -> Option<usize> {
        // BOT residue measures unprocessed bytes, including those accepted and ignored.
        let count = data.len().min(remaining as usize);
        let left = remaining - count as u32;
        self.phase = if left == 0 { Phase::Status } else { Phase::Discard(left) };
        Some(count)
    }

    pub(super) fn bulk_in(&mut self, buffer: &mut [u8]) -> Option<usize> {
        let count = match &mut self.phase {
            Phase::Reply(reply) => {
                let count = reply.read(buffer).ok()?;
                if reply.position() == reply.get_ref().len() as u64 {
                    self.phase = Phase::Status;
                }
                count
            }
            Phase::Read => {
                let count = buffer.len().min(self.status.residue as usize);
                if let Err(error) = self.image.read_exact(&mut buffer[..count]) {
                    tracing::error!(%error, "USB drive read failed");
                    self.fail(READ_ERROR);
                    return Some(0);
                }
                if count == self.status.residue as usize {
                    self.phase = Phase::Status;
                }
                count
            }
            Phase::Status => {
                let status = self.status.bytes();
                buffer.get_mut(..status.len())?.copy_from_slice(&status);
                if self.status.result == 0 {
                    self.sense = (0, 0);
                }
                self.phase = Phase::Command;
                return Some(status.len());
            }
            _ => return None,
        };
        self.status.residue -= count as u32;
        Some(count)
    }

    fn fail(&mut self, sense: Sense) {
        self.sense = sense;
        self.status.result = CSW_FAILED;
        self.phase = Phase::Status;
    }

    fn command(&mut self, data: &[u8]) -> Option<()> {
        if data.len() != 31 || &data[..4] != b"USBC" || data[13] != 0 || !(1..=16).contains(&data[14]) {
            self.phase = Phase::Stalled;
            return None;
        }
        self.status = Status {
            tag: data[4..8].try_into().unwrap(),
            residue: u32::from_le_bytes(data[8..12].try_into().unwrap()),
            result: 0,
        };
        self.phase = Phase::Status;
        let input = data[12] & 0x80 != 0;
        let command = &data[15..];
        let opcode = command[0];
        tracing::debug!(opcode, bytes = self.status.residue, "USB SCSI command");
        let minimum = if opcode < 0x20 { 6 } else { 10 };
        if data[14] < minimum {
            self.fail(INVALID_FIELD_IN_CDB);
        } else {
            self.scsi(command, input);
        }
        // Even for unknown commands, the CBW defines the data stage before the CSW.
        if self.status.residue != 0 && matches!(self.phase, Phase::Status) {
            self.phase = if input {
                Phase::Reply(io::Cursor::default())
            } else {
                Phase::Discard(self.status.residue)
            };
        }
        Some(())
    }

    fn scsi(&mut self, command: &[u8], input: bool) {
        if self.status.residue != 0 {
            match (command[0], input) {
                // The host's data direction contradicts the command (BOT 6.7).
                (WRITE_10, true)
                | (REQUEST_SENSE | INQUIRY | MODE_SENSE_6 | READ_CAPACITY_10 | READ_10, false)
                | (TEST_UNIT_READY | START_STOP_UNIT | PREVENT_ALLOW_MEDIUM_REMOVAL | SYNCHRONIZE_CACHE_10, _) => {
                    self.status.result = CSW_PHASE_ERROR;
                    return;
                }
                _ => {}
            }
        }
        let allocation = usize::from(command[4]);
        let mut reply = match command[0] {
            // Always ready, with no motor or eject mechanism.
            TEST_UNIT_READY | START_STOP_UNIT | PREVENT_ALLOW_MEDIUM_REMOVAL => return,
            REQUEST_SENSE => {
                let (key, code) = self.sense;
                let mut sense = vec![0; 18];
                sense[0] = 0x70;
                sense[2] = key;
                sense[7] = 10;
                sense[12] = code;
                sense
            }
            INQUIRY => {
                let mut inquiry = vec![0, 0x80, 4, 2, 31, 0, 0, 0];
                inquiry.extend_from_slice(b"Gecko   USB Flash Drive 1.00");
                inquiry
            }
            // Mode parameter header only; bit 7 of byte 2 is write protect.
            MODE_SENSE_6 => vec![3, 0, u8::from(self.read_only) << 7, 0],
            READ_CAPACITY_10 => [self.last_sector.to_be_bytes(), SECTOR_SIZE.to_be_bytes()].concat(),
            READ_10 | WRITE_10 => return self.blocks(command),
            SYNCHRONIZE_CACHE_10 => {
                if !self.read_only && self.image.synchronize().is_err() {
                    self.fail(WRITE_ERROR);
                }
                return;
            }
            opcode => {
                tracing::warn!(opcode, "unhandled USB SCSI command");
                return self.fail(INVALID_OPCODE);
            }
        };
        if command[0] < 0x20 {
            reply.truncate(allocation);
        }
        reply.truncate(self.status.residue as usize);
        if self.status.residue != 0 {
            self.phase = Phase::Reply(io::Cursor::new(reply));
        }
    }

    fn blocks(&mut self, command: &[u8]) {
        let sector = u32::from_be_bytes(command[2..6].try_into().unwrap());
        let count = u16::from_be_bytes([command[7], command[8]]);
        let bytes = u32::from(count) * SECTOR_SIZE;
        if bytes != self.status.residue {
            // The CBW's transfer length disagrees with the CDB's block count.
            self.status.result = CSW_PHASE_ERROR;
            return;
        }
        if count == 0 {
            return;
        }
        if command[0] == WRITE_10 && self.read_only {
            return self.fail(WRITE_PROTECTED);
        }
        if u64::from(sector) + u64::from(count) > u64::from(self.last_sector) + 1 {
            return self.fail(LBA_OUT_OF_RANGE);
        }
        let offset = u64::from(sector) * u64::from(SECTOR_SIZE);
        if self.image.seek(SeekFrom::Start(offset)).is_err() {
            return self.fail(INTERNAL_FAILURE);
        }
        // Stream directly between the open file and successive USB transfers.
        self.phase = if command[0] == READ_10 {
            Phase::Read
        } else {
            Phase::Write
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    type Disk = Storage<Cursor<Vec<u8>>>;

    impl DiskImage for Cursor<Vec<u8>> {
        fn synchronize(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn command(opcode: u8, bytes: u32) -> [u8; 31] {
        let mut wrapper = [0; 31];
        wrapper[..8].copy_from_slice(b"USBCtest");
        wrapper[8..12].copy_from_slice(&bytes.to_le_bytes());
        wrapper[12] = if opcode == WRITE_10 { 0 } else { 0x80 };
        wrapper[14] = 10;
        wrapper[15] = opcode;
        wrapper
    }

    fn check_status(disk: &mut Storage<impl DiskImage>, residue: u32, result: u8) {
        let mut status = [0; 13];
        assert_eq!(disk.bulk_in(&mut status), Some(13));
        assert_eq!(&status[..8], b"USBStest");
        assert_eq!(status[8..12], residue.to_le_bytes());
        assert_eq!(status[12], result);
    }

    #[test]
    fn capacity_and_short_inquiry() {
        assert!(Disk::new(Cursor::new(vec![0; 513]), false).is_err());
        let mut disk = Disk::new(Cursor::new(vec![0; 1536]), false).unwrap();
        let mut data = [0; 64];
        disk.bulk_out(&command(0x25, 8)).unwrap();
        assert_eq!(disk.bulk_in(&mut data), Some(8));
        assert_eq!(data[..8], [0, 0, 0, 2, 0, 0, 2, 0]);
        check_status(&mut disk, 0, 0);
        let mut inquiry = command(0x12, 64);
        inquiry[19] = 64;
        disk.bulk_out(&inquiry).unwrap();
        assert_eq!(disk.bulk_in(&mut data), Some(36));
        assert_eq!(&data[8..16], b"Gecko   ");
        check_status(&mut disk, 28, 0);
    }

    #[test]
    fn split_write_and_read() {
        let mut disk = Disk::new(Cursor::new(vec![0; 1536]), false).unwrap();
        let mut write = command(WRITE_10, 1024);
        write[20] = 1;
        write[23] = 2;
        disk.bulk_out(&write).unwrap();
        disk.bulk_out(&[1; 512]).unwrap();
        disk.bulk_out(&[2; 512]).unwrap();
        check_status(&mut disk, 0, 0);
        assert_eq!(disk.image.get_ref()[..512], [0; 512]);
        let mut read = write;
        read[12] = 0x80;
        read[15] = READ_10;
        disk.bulk_out(&read).unwrap();
        let mut data = [0; 512];
        for byte in [1, 2] {
            assert_eq!(disk.bulk_in(&mut data), Some(512));
            assert_eq!(data, [byte; 512]);
        }
        check_status(&mut disk, 0, 0);
    }

    #[test]
    fn reset_and_out_of_range_sense() {
        let mut disk = Disk::new(Cursor::new(vec![0; 512]), false).unwrap();
        assert_eq!(disk.bulk_out(&[0; 31]), None);
        assert_eq!(disk.bulk_out(&command(0, 0)), None);
        disk.reset();
        let mut read = command(READ_10, 512);
        read[17..21].fill(0xff);
        read[23] = 1;
        disk.bulk_out(&read).unwrap();
        assert_eq!(disk.bulk_in(&mut [0; 512]), Some(0));
        check_status(&mut disk, 512, 1);
        assert_eq!(request_sense(&mut disk), (5, 0x21));
    }

    fn request_sense(disk: &mut Disk) -> (u8, u8) {
        let mut sense = command(3, 18);
        sense[19] = 18;
        disk.bulk_out(&sense).unwrap();
        let mut data = [0; 18];
        assert_eq!(disk.bulk_in(&mut data), Some(18));
        check_status(disk, 0, 0);
        (data[2], data[12])
    }

    #[test]
    fn write_protection_is_visible_and_preserves_the_image() {
        let mut disk = Disk::new(Cursor::new(vec![42; 512]), true).unwrap();
        let mut mode = command(0x1a, 4);
        mode[19] = 4;
        disk.bulk_out(&mode).unwrap();
        let mut header = [0; 4];
        assert_eq!(disk.bulk_in(&mut header), Some(4));
        assert_eq!(header[2], 0x80);
        check_status(&mut disk, 0, 0);

        let mut write = command(WRITE_10, 512);
        write[23] = 1;
        disk.bulk_out(&write).unwrap();
        assert_eq!(disk.bulk_out(&[1; 512]), Some(512));
        check_status(&mut disk, 512, 1);
        assert_eq!(request_sense(&mut disk), (7, 0x27));
        assert_eq!(disk.image.get_ref()[..], [42; 512]);
    }

    #[test]
    fn failed_out_drains_only_the_declared_data_before_status() {
        let mut disk = Disk::new(Cursor::new(vec![0; 512]), false).unwrap();
        for (opcode, result) in [(WRITE_10, 1), (0xff, 1), (READ_10, 2)] {
            let mut wrapper = command(opcode, 1024);
            wrapper[12] = 0;
            wrapper[23] = 2;
            disk.bulk_out(&wrapper).unwrap();
            assert_eq!(disk.bulk_out(&[1; 512]), Some(512));
            assert_eq!(disk.bulk_in(&mut [0; 13]), None);
            assert_eq!(disk.bulk_out(&[2; 513]), Some(512));
            check_status(&mut disk, 1024, result);
        }
        assert_eq!(disk.image.get_ref()[..], [0; 512]);
    }

    #[test]
    fn success_and_reset_clear_previous_sense() {
        let mut disk = Disk::new(Cursor::new(vec![0; 512]), false).unwrap();
        for reset in [false, true] {
            disk.bulk_out(&command(0xff, 0)).unwrap();
            check_status(&mut disk, 0, 1);
            if reset {
                disk.reset();
            } else {
                disk.bulk_out(&command(0, 0)).unwrap();
                check_status(&mut disk, 0, 0);
            }
            assert_eq!(request_sense(&mut disk), (0, 0));
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn host_write_error_consumes_the_failing_chunk_and_drains_the_rest() {
        let image = tempfile::NamedTempFile::new().unwrap();
        image.as_file().set_len(1024).unwrap();
        let file = std::fs::File::open(image.path()).unwrap();
        let mut disk = Storage::new(file, false).unwrap();
        let mut write = command(WRITE_10, 1024);
        write[23] = 2;
        disk.bulk_out(&write).unwrap();
        assert_eq!(disk.bulk_out(&[1; 512]), Some(512));
        assert_eq!(disk.bulk_out(&[2; 512]), Some(512));
        check_status(&mut disk, 1024, 1);
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn synchronize_cache_on_native_image() {
        let file = tempfile::tempfile().unwrap();
        file.set_len(512).unwrap();
        let mut disk = Storage::new(file, false).unwrap();
        disk.bulk_out(&command(0x35, 0)).unwrap();
        check_status(&mut disk, 0, 0);
    }
}
