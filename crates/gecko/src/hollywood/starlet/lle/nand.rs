mod filesystem;

use super::bus::Memory;
use super::regs::{NAND_ADDR0, NAND_ADDR1, NAND_CONFIG, NAND_CTRL, NAND_DATABUF, NAND_ECCBUF, NandCtrl};
use crate::system::SystemId;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};

const PAGE_SIZE: usize = 0x800;
const SPARE_SIZE: usize = 0x40;
const RAW_PAGE_SIZE: usize = PAGE_SIZE + SPARE_SIZE;
const PAGES_PER_BLOCK: u32 = 64;
const STEPS_PER_MICROSECOND: u64 = 243;
const COMMAND_SETUP_DELAY_STEPS: u64 = 1;
const READ_DELAY_STEPS: u64 = 25 * STEPS_PER_MICROSECOND;
const PROGRAM_DELAY_STEPS: u64 = 200 * STEPS_PER_MICROSECOND;
const ERASE_DELAY_STEPS: u64 = 1_500 * STEPS_PER_MICROSECOND;
const RESET_DELAY_STEPS: u64 = 5 * STEPS_PER_MICROSECOND;

const HW_ECC_OFFSET: u32 = 0x40;
const SPARE_ECC_OFFSET: usize = 0x30;

const CMD_READ_START: u8 = 0x30;
const CMD_PROGRAM: u8 = 0x80;
const CMD_PROGRAM_COLUMN: u8 = 0x85;
const CMD_PROGRAM_CONFIRM: u8 = 0x10;
const CMD_ERASE: u8 = 0x60;
const CMD_ERASE_CONFIRM: u8 = 0xD0;
const CMD_STATUS: u8 = 0x70;
const CMD_READ_ID: u8 = 0x90;
const CMD_RESET: u8 = 0xFF;
const STATUS_READY: u8 = 0xE0;

const MAKER_ID: u8 = 0xEC;
const DEVICE_ID: u8 = 0xDC;

const CHIP_ID: [u8; 64] = {
    let mut id = [0x69; 64];
    id[0] = MAKER_ID;
    id[1] = DEVICE_ID;
    id
};

pub(super) struct Nand {
    file: File,
    read_only: bool,
    pages: BTreeMap<u32, Vec<u8>>,
    program: Option<(u32, Vec<u8>)>,
    erase: Option<u32>,
    deadline: Option<u64>,

    ctrl: NandCtrl,
    config: u32,
    addr0: u32,
    addr1: u32,
    databuf: u32,
    eccbuf: u32,
}

impl Nand {
    pub(super) fn new(file: File, read_only: bool) -> Self {
        Self {
            file,
            read_only,
            pages: BTreeMap::new(),
            program: None,
            erase: None,
            deadline: None,

            ctrl: NandCtrl::zeroed(),
            config: 0,
            addr0: 0,
            addr1: 0,
            databuf: 0,
            eccbuf: 0,
        }
    }

    pub(super) fn read(&self, offset: u32) -> u32 {
        match offset {
            NAND_CTRL => self.ctrl.raw(),
            NAND_CONFIG => self.config,
            NAND_ADDR0 => self.addr0,
            NAND_ADDR1 => self.addr1,
            NAND_DATABUF => self.databuf,
            NAND_ECCBUF => self.eccbuf,
            _ => 0,
        }
    }

    pub(super) fn deadline(&self) -> Option<u64> {
        self.deadline
    }

    pub(super) fn write<const SYSTEM: SystemId>(
        &mut self,
        offset: u32,
        value: u32,
        now: u64,
        memory: &mut Memory<SYSTEM>,
    ) {
        match offset {
            NAND_CTRL => {
                // Error is controller status, not a writable command flag.
                self.ctrl = NandCtrl::from_raw(value).with_error(self.ctrl.error());
                if self.ctrl.exec() {
                    assert!(self.deadline.is_none(), "NAND command submitted while busy");
                    self.execute(memory);
                    self.deadline = Some(now + command_delay_steps(self.ctrl.command()));
                }
            }
            NAND_CONFIG => self.config = value,
            NAND_ADDR0 => self.addr0 = value,
            NAND_ADDR1 => self.addr1 = value,
            NAND_DATABUF => self.databuf = value,
            NAND_ECCBUF => self.eccbuf = value,
            _ => tracing::error!(offset, value = format!("{value:08X}"), "unhandled NAND register write"),
        }
    }

    pub(super) fn complete(&mut self, now: u64) -> bool {
        if self.deadline.is_none_or(|deadline| now < deadline) {
            return false;
        }

        self.deadline = None;
        self.ctrl.set_exec(false);
        self.ctrl.irq()
    }

    fn execute<const SYSTEM: SystemId>(&mut self, memory: &mut Memory<SYSTEM>) {
        let command = self.ctrl.command();
        let len = self.ctrl.len() as usize;

        tracing::debug!(
            command = format!("{command:02X}"),
            page = self.addr1,
            column = self.addr0,
            len,
            "NAND command"
        );

        match command {
            CMD_RESET => {
                self.program = None;
                self.erase = None;
                tracing::info!("NAND_Reset()");
            }
            CMD_PROGRAM => {
                self.program = Some((self.addr1, vec![0xFF; RAW_PAGE_SIZE]));
                self.program_column(memory, len);
            }
            CMD_PROGRAM_COLUMN => self.program_column(memory, len),
            CMD_PROGRAM_CONFIRM => {
                let (page, data) = self.program.take().expect("NAND program confirm without page setup");
                let mut stored = self.read_page(page, 0, RAW_PAGE_SIZE);
                for (byte, programmed) in stored.iter_mut().zip(data) {
                    *byte &= programmed;
                }
                self.store_page(page, stored);
            }
            CMD_ERASE => self.erase = Some(self.addr1 / PAGES_PER_BLOCK * PAGES_PER_BLOCK),
            CMD_ERASE_CONFIRM => {
                let first = self.erase.take().expect("NAND erase confirm without block setup");
                for page in first..first + PAGES_PER_BLOCK {
                    self.store_page(page, vec![0xFF; RAW_PAGE_SIZE]);
                }
            }
            CMD_READ_START => tracing::info!(
                "NAND_ReadPage(page={:#X}, column={:#X}, len={:#X}, data={:#010X}, spare={:#010X}, ecc={})",
                self.addr1,
                self.addr0,
                len,
                self.databuf,
                self.eccbuf,
                self.ctrl.ecc()
            ),
            CMD_STATUS => tracing::info!("NAND_ReadStatus()"),
            CMD_READ_ID => tracing::info!("NAND_ReadId()"),
            _ => {}
        }

        if self.ctrl.read() && len > 0 {
            let data = match command {
                CMD_STATUS => vec![STATUS_READY; len],
                CMD_READ_ID => {
                    assert_eq!(self.addr0, 0, "unsupported NAND Read ID address {:#X}", self.addr0);
                    assert!(len <= CHIP_ID.len(), "unsupported NAND Read ID length {len:#X}");
                    CHIP_ID[..len].to_vec()
                }
                CMD_READ_START => self.read_page(self.addr1, self.addr0, len),
                _ => unimplemented!("unsupported NAND read command {command:#04X}, length {len:#X}"),
            };

            let (page, spare) = data.split_at(len.min(PAGE_SIZE));
            memory.write(self.databuf, page);

            if !spare.is_empty() {
                memory.write(self.eccbuf, spare);
            }

            if self.ctrl.ecc() && spare.len() == SPARE_SIZE {
                memory.write(self.eccbuf ^ HW_ECC_OFFSET, &spare[SPARE_ECC_OFFSET..]);
            }
        }
    }

    fn program_column<const SYSTEM: SystemId>(&mut self, memory: &mut Memory<SYSTEM>, len: usize) {
        assert!(
            self.ctrl.write(),
            "NAND program without write flag: {:#010X}",
            self.ctrl.raw()
        );
        let (_, data) = self.program.as_mut().expect("NAND column program without page setup");
        let column = self.addr0 as usize;
        assert!(
            column + len <= data.len(),
            "NAND program exceeds page: {column:#X} + {len:#X}"
        );
        let count = len.min(PAGE_SIZE);
        data[column..column + count].copy_from_slice(&memory.read(self.databuf, count));
        if len > count {
            data[column + count..column + len].copy_from_slice(&memory.read(self.eccbuf, len - count));
        }
    }

    fn store_page(&mut self, page: u32, data: Vec<u8>) {
        if self.read_only {
            self.pages.insert(page, data);
            return;
        }

        let offset = page as u64 * RAW_PAGE_SIZE as u64;
        let size = self.file.metadata().expect("failed to read NAND image size").len();
        assert!(
            offset + data.len() as u64 <= size,
            "NAND write exceeds image at page {page:#X}"
        );
        self.file
            .seek(SeekFrom::Start(offset))
            .and_then(|_| self.file.write_all(&data))
            .unwrap_or_else(|err| panic!("NAND write failed at page {page:#X}: {err}"));
    }

    fn read_page(&mut self, page: u32, column: u32, len: usize) -> Vec<u8> {
        if let Some(data) = self.pages.get(&page) {
            return data[column as usize..column as usize + len].to_vec();
        }
        let mut data = vec![0xFF; len];
        let offset = page as u64 * RAW_PAGE_SIZE as u64 + column as u64;

        if let Err(err) = self
            .file
            .seek(SeekFrom::Start(offset))
            .and_then(|_| self.file.read_exact(&mut data))
        {
            tracing::error!(page, column, %err, "NAND read failed");
        }

        data
    }
}

fn command_delay_steps(command: u8) -> u64 {
    match command {
        CMD_READ_START => READ_DELAY_STEPS,
        CMD_PROGRAM_CONFIRM => PROGRAM_DELAY_STEPS,
        CMD_ERASE_CONFIRM => ERASE_DELAY_STEPS,
        CMD_RESET => RESET_DELAY_STEPS,
        _ => COMMAND_SETUP_DELAY_STEPS,
    }
}
