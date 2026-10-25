use super::bus::Memory;
use super::regs::{ArmInterrupts, NAND_ADDR0, NAND_ADDR1, NAND_CONFIG, NAND_CTRL, NAND_DATABUF, NAND_ECCBUF, NandCtrl};
use crate::system::SystemId;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

const PAGE_SIZE: usize = 0x800;
const SPARE_SIZE: usize = 0x40;
const RAW_PAGE_SIZE: u64 = (PAGE_SIZE + SPARE_SIZE) as u64;

const HW_ECC_OFFSET: u32 = 0x40;
const SPARE_ECC_OFFSET: usize = 0x30;

const CMD_READ_START: u8 = 0x30;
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

    ctrl: NandCtrl,
    config: u32,
    addr0: u32,
    addr1: u32,
    databuf: u32,
    eccbuf: u32,
}

impl Nand {
    pub(super) fn open(path: &str) -> Self {
        Self {
            file: File::open(path).unwrap_or_else(|err| panic!("failed to open {path}: {err}")),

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

    pub(super) fn write<const SYSTEM: SystemId>(
        &mut self,
        offset: u32,
        value: u32,
        memory: &mut Memory<SYSTEM>,
        interrupts: &mut ArmInterrupts,
    ) {
        match offset {
            NAND_CTRL => {
                // Error is controller status, not a writable command flag.
                self.ctrl = NandCtrl::from_raw(value).with_error(self.ctrl.error());
                if self.ctrl.exec() {
                    self.execute(memory, interrupts);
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

    fn execute<const SYSTEM: SystemId>(&mut self, memory: &mut Memory<SYSTEM>, interrupts: &mut ArmInterrupts) {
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
            CMD_RESET => tracing::info!("NAND_Reset()"),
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
                CMD_READ_START => self.read_page(len),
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

        self.ctrl.set_exec(false);

        if self.ctrl.irq() {
            interrupts.set_nand(true);
        }
    }

    fn read_page(&mut self, len: usize) -> Vec<u8> {
        let mut data = vec![0xFF; len];
        let offset = self.addr1 as u64 * RAW_PAGE_SIZE + self.addr0 as u64;

        if let Err(err) = self
            .file
            .seek(SeekFrom::Start(offset))
            .and_then(|_| self.file.read_exact(&mut data))
        {
            tracing::error!(page = self.addr1, column = self.addr0, %err, "NAND read failed");
        }

        data
    }
}
