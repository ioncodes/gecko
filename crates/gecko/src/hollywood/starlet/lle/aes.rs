use super::bus::Memory;
use super::regs::{AES_CTRL, AES_DEST, AES_IV, AES_KEY, AES_SRC, AesCtrl, ArmInterrupts};
use crate::system::SystemId;
use aes::Aes128;
use aes::cipher::{Block, BlockDecryptMut, BlockEncryptMut, KeyIvInit};

pub(super) const BLOCK_SIZE: usize = 16;

enum Cbc {
    Decrypt(cbc::Decryptor<Aes128>),
    Encrypt(cbc::Encryptor<Aes128>),
}

pub(super) struct Aes {
    ctrl: AesCtrl,
    src: u32,
    dest: u32,

    key: [u8; 16],
    iv: [u8; 16],
    cbc: Option<Cbc>,
}

impl Aes {
    pub(super) fn new() -> Self {
        Self {
            ctrl: AesCtrl::zeroed(),
            src: 0,
            dest: 0,

            key: [0; 16],
            iv: [0; 16],
            cbc: None,
        }
    }

    pub(super) fn read(&self, offset: u32) -> u32 {
        match offset {
            AES_CTRL => self.ctrl.raw(),
            AES_SRC => self.src,
            AES_DEST => self.dest,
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
            AES_CTRL => {
                self.ctrl = AesCtrl::from_raw(value);
                if self.ctrl.exec() {
                    self.execute(memory, interrupts);
                }
            }
            AES_SRC => self.src = value,
            AES_DEST => self.dest = value,
            AES_KEY => push(&mut self.key, value),
            AES_IV => push(&mut self.iv, value),
            _ => tracing::error!(offset, value = format!("{value:08X}"), "unhandled AES register write"),
        }
    }

    fn execute<const SYSTEM: SystemId>(&mut self, memory: &mut Memory<SYSTEM>, interrupts: &mut ArmInterrupts) {
        let len = (self.ctrl.blocks() as usize + 1) * BLOCK_SIZE;
        let mut data = memory.read(self.src, len);

        if self.ctrl.enable() {
            let reuse = self.ctrl.chain()
                && matches!(
                    (&self.cbc, self.ctrl.decrypt()),
                    (Some(Cbc::Decrypt(_)), true) | (Some(Cbc::Encrypt(_)), false)
                );

            if !reuse {
                let (key, iv) = (&self.key.into(), &self.iv.into());

                self.cbc = Some(if self.ctrl.decrypt() {
                    Cbc::Decrypt(cbc::Decryptor::new(key, iv))
                } else {
                    Cbc::Encrypt(cbc::Encryptor::new(key, iv))
                });
            }

            let blocks = data.chunks_exact_mut(BLOCK_SIZE).map(Block::<Aes128>::from_mut_slice);

            match self.cbc.as_mut().unwrap() {
                Cbc::Decrypt(cbc) => blocks.for_each(|block| cbc.decrypt_block_mut(block)),
                Cbc::Encrypt(cbc) => blocks.for_each(|block| cbc.encrypt_block_mut(block)),
            }
        }

        tracing::info!(
            "{}(dst={:#010X}, src={:#010X}, len={:#X}, iv={})",
            match (self.ctrl.enable(), self.ctrl.decrypt()) {
                (false, _) => "AES_Copy",
                (true, true) => "AES_Decrypt",
                (true, false) => "AES_Encrypt",
            },
            self.dest,
            self.src,
            len,
            if self.ctrl.chain() { "chained" } else { "IV register" }
        );

        memory.write(self.dest, &data);

        self.src = self.src.wrapping_add(len as u32);
        self.dest = self.dest.wrapping_add(len as u32);
        self.ctrl.set_exec(false);

        if self.ctrl.irq() {
            interrupts.set_aes(true);
        }
    }
}

fn push(fifo: &mut [u8; 16], value: u32) {
    fifo.copy_within(4.., 0);
    fifo[12..].copy_from_slice(&value.to_be_bytes());
}
