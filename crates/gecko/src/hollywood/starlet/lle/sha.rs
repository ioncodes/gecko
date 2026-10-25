use super::bus::Memory;
use super::regs::{ArmInterrupts, SHA_CTRL, SHA_H0, SHA_H4, SHA_SRC, ShaCtrl};
use crate::system::SystemId;

const BLOCK_SIZE: usize = 64;

pub(super) struct Sha {
    ctrl: ShaCtrl,
    src: u32,
    h: [u32; 5],
}

impl Sha {
    pub(super) fn new() -> Self {
        Self {
            ctrl: ShaCtrl::zeroed(),
            src: 0,
            h: [0; 5],
        }
    }

    pub(super) fn read(&self, offset: u32) -> u32 {
        match offset {
            SHA_CTRL => self.ctrl.raw(),
            SHA_SRC => self.src,
            SHA_H0..=SHA_H4 => self.h[(offset - SHA_H0) as usize / 4],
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
            SHA_CTRL => {
                self.ctrl = ShaCtrl::from_raw(value);
                if self.ctrl.exec() {
                    self.execute(memory, interrupts);
                }
            }
            SHA_SRC => self.src = value,
            SHA_H0..=SHA_H4 => self.h[(offset - SHA_H0) as usize / 4] = value,
            _ => tracing::error!(offset, value = format!("{value:08X}"), "unhandled SHA-1 register write"),
        }
    }

    fn execute<const SYSTEM: SystemId>(&mut self, memory: &mut Memory<SYSTEM>, interrupts: &mut ArmInterrupts) {
        let len = (self.ctrl.blocks() as usize + 1) * BLOCK_SIZE;
        let data = memory.read(self.src, len);
        let (blocks, _) = data.as_chunks::<BLOCK_SIZE>();

        sha1::block_api::compress(&mut self.h, blocks);

        tracing::info!("SHA1_Update(src={:#010X}, len={:#X})", self.src, len);

        self.src = self.src.wrapping_add(len as u32);
        self.ctrl.set_exec(false);

        if self.ctrl.irq() {
            interrupts.set_sha(true);
        }
    }
}
