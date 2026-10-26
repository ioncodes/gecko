mod aes;
mod bus;
mod internal_memory;
mod memory_controller;
mod modules;
mod nand;
mod regs;
mod sha;
mod skip;

use crate::dvd::DvdInterface;
use crate::hollywood::ipc::Ipc;
use crate::hollywood::irq::Irq;
use crate::hollywood::starlet::arm::Cpu;
use crate::mmio::Mmio;
use crate::system::SystemId;
use bus::{Bus, Hardware};
pub(crate) use regs::EXI_BOOT_SIZE;
use std::fmt;

static BOOT0: &[u8] = include_bytes!("../../../../../private/boot0.bin");
static OTP: &[u8; 128] = include_bytes!("../../../../../private/otp.bin");
const NAND_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../private/nand.nand");
const NAND_KEY_OFFSET: usize = 0x58;
const NAND_KEY_SIZE: usize = 16;

const RESET_VECTOR: u32 = 0xFFFF_0000;
const BROADWAY_CYCLES_PER_STEP: u64 = 3;

pub struct StarletLle {
    cpu: Cpu,
    pub(super) bluetooth: modules::Bluetooth,
    hw: Hardware,
    pending_cycles: u64,
}

impl StarletLle {
    pub fn new() -> Self {
        let mut hw = Hardware::new(BOOT0, OTP, NAND_PATH);

        let nand_key = OTP[NAND_KEY_OFFSET..].first_chunk::<NAND_KEY_SIZE>().unwrap();
        let sysconf = hw.nand.read_sysconf(nand_key);
        let wiimote_address = super::hle::sysconf::paired_wiimote_address(&sysconf)
            .expect("NAND SYSCONF has no paired Wiimote for the Bluetooth bridge");

        Self {
            cpu: Cpu::new(),
            bluetooth: modules::Bluetooth::new(wiimote_address),
            hw,
            pending_cycles: 0,
        }
    }

    pub(crate) fn initialize(&mut self) {
        self.cpu = Cpu::new();
        self.cpu.cpsr.set_i(true);
        self.cpu.cpsr.set_f(true);
        self.cpu.set_pc(RESET_VECTOR);
    }

    pub(super) fn unimplemented(&self) -> ! {
        unimplemented!("Starlet LLE is not implemented yet")
    }

    pub(super) fn take_broadway_boot(&mut self) -> Option<[u8; EXI_BOOT_SIZE]> {
        self.hw.broadway_boot.take()
    }

    pub(super) fn run<const SYSTEM: SystemId>(
        &mut self,
        mmio: &mut Mmio<SYSTEM>,
        ipc: &mut Ipc,
        irq: &mut Irq,
        di: &mut DvdInterface,
        broadway_cycles: u64,
    ) {
        self.pending_cycles += broadway_cycles;
        let steps = self.pending_cycles / BROADWAY_CYCLES_PER_STEP;
        self.pending_cycles %= BROADWAY_CYCLES_PER_STEP;

        let mut bus = Bus {
            hw: &mut self.hw,
            mmio,
            ipc,
            irq,
        };

        bus.hw.update_ipc_interrupt(bus.ipc);
        if std::mem::take(&mut bus.hw.usb_reset_pending) {
            self.bluetooth.reset_driver();
        }
        bus.hw.disc_interface.transfer(bus.mmio, di);
        bus.hw
            .disc_interface
            .set_cover(di.dvd.is_none() || di.cover.cover_status());
        bus.hw.update_disc_interrupt();

        let mut remaining = steps;
        while remaining != 0 {
            if !self.cpu.cpsr.i() && bus.hw.irq_pending() {
                self.cpu.take_irq();
            }

            let skipped = skip::firmware_loop(&mut self.cpu, &mut bus, remaining);
            if skipped != 0 {
                remaining -= skipped;
                continue;
            }

            if let [Some((address, word)), _] = self.cpu.pipeline.pending() {
                tracing::trace!(
                    "{}",
                    Trace {
                        cpu: &self.cpu,
                        address,
                        word
                    }
                );
            }

            self.bluetooth.dispatch(&mut self.cpu, bus.mmio);
            if let Some(entry) = bus.hw.disc_interface.entry(&self.cpu) {
                let request = self.cpu.translate(&mut bus, self.cpu.registers[0]);
                bus.hw
                    .disc_interface
                    .dispatch(&mut self.cpu, bus.mmio, di, entry, request);
            }
            bus.hw.sdio.dispatch(&mut self.cpu);
            self.cpu.step(&mut bus);
            remaining -= 1;
            bus.hw.tick();
        }
    }
}

struct Trace<'a> {
    cpu: &'a Cpu,
    address: u32,
    word: u32,
}

impl fmt::Display for Trace<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.cpu.is_thumb() {
            let instr = disasm::starlet_thumb::Instruction(self.word as u16).to_string();
            write!(f, "{:08X}  {:04X}      {instr:<40}", self.address, self.word)?;
        } else {
            let instr = disasm::starlet_arm::Instruction(self.word).to_string();
            write!(f, "{:08X}  {:08X}  {instr:<40}", self.address, self.word)?;
        }
        for (i, value) in self.cpu.registers[..15].iter().enumerate() {
            write!(f, "  r{i}={value:08X}")?;
        }
        write!(f, "  cpsr={:08X}", self.cpu.cpsr.raw())
    }
}
