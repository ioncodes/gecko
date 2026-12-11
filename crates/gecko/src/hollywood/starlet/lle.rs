mod aes;
mod bootmii;
mod bus;
mod internal_memory;
mod memory_controller;
mod modules;
mod nand;
mod regs;
mod scheduler;
mod seeprom;
mod sha;
mod skip;

use crate::dvd::DvdInterface;
use crate::flipper::exi::ExternalInterface;
use crate::hollywood::ipc::Ipc;
use crate::hollywood::irq::Irq;
use crate::hollywood::starlet::arm::Cpu;
use crate::hollywood::starlet::hle::usb::SensorBarPosition;
use crate::mmio::Mmio;
use crate::sdcard::SdCard;
use crate::system::SystemId;
use crate::vfs::OpenOptions;
use bus::{Bus, Hardware};
pub(crate) use regs::EXI_BOOT_SIZE;
use std::fmt;
use std::path::{Path, PathBuf};

const OTP_SIZE: usize = 128;
const NAND_KEY_OFFSET: usize = 0x58;
const NAND_KEY_SIZE: usize = 16;

const RESET_VECTOR: u32 = 0xFFFF_0000;
const BROADWAY_CYCLES_PER_STEP: u64 = 3;

#[derive(Clone, Debug)]
#[cfg_attr(feature = "clap", derive(clap::Args), group(id = "console_files"))]
pub struct ConsoleFiles {
    #[cfg_attr(
        feature = "clap",
        arg(
            long,
            required = false,
            requires = "otp",
            requires = "nand",
            help = "Starlet boot ROM for Starlet LLE"
        )
    )]
    pub boot0: PathBuf,

    #[cfg_attr(
        feature = "clap",
        arg(
            long,
            required = false,
            requires = "boot0",
            requires = "nand",
            help = "Console OTP dump for Starlet LLE"
        )
    )]
    pub otp: PathBuf,

    #[cfg_attr(
        feature = "clap",
        arg(long, requires = "boot0", help = "Console SEEPROM dump for Starlet LLE")
    )]
    pub seeprom: Option<PathBuf>,

    #[cfg_attr(
        feature = "clap",
        arg(
            long,
            required = false,
            requires = "boot0",
            requires = "otp",
            help = "NAND image for Starlet LLE"
        )
    )]
    pub nand: PathBuf,

    #[cfg_attr(
        feature = "clap",
        arg(
            long,
            requires = "nand",
            help = "Keep NAND writes in memory without modifying the image"
        )
    )]
    pub nand_read_only: bool,
}

impl ConsoleFiles {
    fn read_boot0(&self) -> Vec<u8> {
        read(&self.boot0)
    }

    fn read_otp(&self) -> [u8; OTP_SIZE] {
        read_exact(&self.otp)
    }

    fn open_nand(&self) -> nand::Nand {
        let file = OpenOptions::new()
            .read(true)
            .write(!self.nand_read_only)
            .open(&self.nand)
            .unwrap_or_else(|err| panic!("failed to open {}: {err}", self.nand.display()));
        nand::Nand::new(file, self.nand_read_only)
    }

    fn read_seeprom(&self) -> seeprom::Seeprom {
        let data = self.seeprom.as_deref().map_or([0; seeprom::SIZE], read_exact);
        seeprom::Seeprom::new(&data)
    }
}

fn read(path: &Path) -> Vec<u8> {
    crate::vfs::read(path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()))
}

fn read_exact<const N: usize>(path: &Path) -> [u8; N] {
    read(path)
        .try_into()
        .unwrap_or_else(|data: Vec<u8>| panic!("{} must be {N} bytes, not {}", path.display(), data.len()))
}

pub struct StarletLle {
    cpu: Cpu,
    pub(super) bluetooth: modules::Bluetooth,
    hw: Hardware,
    pending_cycles: u64,
    bootmii: Option<bootmii::BootMii>,
    counter_bias: u32,
    #[cfg(all(feature = "jit", any(target_arch = "x86_64", target_arch = "aarch64")))]
    jit: Option<(internal_memory::Mapping, super::arm::jit::StarletJit)>,
}

impl StarletLle {
    pub fn new(files: &ConsoleFiles) -> Self {
        let otp = files.read_otp();
        let mut hw = Hardware::new(files.read_boot0(), &otp, files.read_seeprom(), files.open_nand());

        let nand_key = otp[NAND_KEY_OFFSET..].first_chunk::<NAND_KEY_SIZE>().unwrap();
        let sysconf = hw.nand.read_sysconf(nand_key);
        let wiimote_address = super::hle::sysconf::paired_wiimote_address(&sysconf).unwrap_or_else(|| {
            tracing::warn!("NAND SYSCONF has no paired Wiimote, using the default address");
            super::hle::usb::WIIMOTE_ADDR
        });
        let sensor_bar = super::hle::sysconf::sensor_bar_position(&sysconf).unwrap_or(SensorBarPosition::Below);

        Self {
            cpu: Cpu::new(),
            bluetooth: modules::Bluetooth::new(wiimote_address, sensor_bar),
            hw,
            pending_cycles: 0,
            bootmii: None,
            counter_bias: super::hle::sysconf::counter_bias(&sysconf).unwrap_or(0),
            #[cfg(all(feature = "jit", any(target_arch = "x86_64", target_arch = "aarch64")))]
            jit: None,
        }
    }

    pub(crate) fn with_bootmii(files: &ConsoleFiles, armboot: Vec<u8>) -> Self {
        let mut lle = Self::new(files);
        lle.bootmii = Some(bootmii::BootMii::new(armboot));
        lle
    }

    pub(crate) fn initialize(&mut self) {
        self.cpu = Cpu::new();
        self.cpu.cpsr.set_i(true);
        self.cpu.cpsr.set_f(true);
        self.cpu.set_pc(RESET_VECTOR);
    }

    pub(crate) fn initialize_exi(&self, exi: &mut ExternalInterface) {
        use crate::flipper::exi::macronix::ExiMacronix;

        let mut rtc = ExiMacronix::new(Vec::new());
        rtc.set_counter_bias(self.counter_bias);
        exi.attach_device(ExiMacronix::CHANNEL, ExiMacronix::DEVICE, Box::new(rtc));
    }

    pub(super) fn unimplemented(&self) -> ! {
        unimplemented!("Starlet LLE is not implemented yet")
    }

    pub(super) fn take_broadway_boot(&mut self) -> Option<[u8; EXI_BOOT_SIZE]> {
        self.hw.broadway_boot.take()
    }

    pub(super) fn broadway_reset_held(&self) -> bool {
        self.hw.broadway_reset_held()
    }

    pub(super) fn read_broadway_word(&self, address: u32) -> Option<u32> {
        self.hw.read_broadway_word(address)
    }

    pub(super) fn write_broadway_word(&mut self, address: u32, value: u32) -> bool {
        self.hw.write_broadway_word(address, value)
    }

    pub(super) fn run<const SYSTEM: SystemId>(
        &mut self,
        mmio: &mut Mmio<SYSTEM>,
        ipc: &mut Ipc,
        irq: &mut Irq,
        di: &mut DvdInterface,
        exi: &mut ExternalInterface,
        sd_card: &mut SdCard,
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
            exi,
            sd_card,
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
            self.cpu.update_irq(bus.hw.irq_pending());

            self.bootmii.take_if(|bootmii| bootmii.entering_boot2(&self.cpu, &bus));

            if let Some(bootmii) = &mut self.bootmii {
                bootmii.dispatch(&mut self.cpu, &mut bus);
            } else {
                let skipped = skip::firmware_loop(&mut self.cpu, &mut bus, remaining);
                if skipped != 0 {
                    remaining -= skipped;
                    continue;
                }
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

            if self.bootmii.is_none() {
                self.bluetooth.dispatch(&mut self.cpu, bus.mmio);

                if let Some(entry) = bus.hw.disc_interface.entry(&self.cpu) {
                    let request = self.cpu.translate(&mut bus, self.cpu.registers[0]);
                    bus.hw
                        .disc_interface
                        .dispatch(&mut self.cpu, bus.mmio, di, entry, request);
                }

                bus.hw.sdio.dispatch(&mut self.cpu);
            }

            #[cfg(all(feature = "jit", any(target_arch = "x86_64", target_arch = "aarch64")))]
            let executed = {
                let instruction_limit = i32::try_from(remaining).unwrap_or(i32::MAX);
                let mapping = bus.hw.mapping();
                let jit = match &mut self.jit {
                    Some((current, jit)) if *current == mapping => jit,
                    slot => {
                        let fastmem = bus
                            .mmio
                            .starlet_fastmem(|space| bus.hw.internal_memory.map_fastmem(space, mapping));
                        let jit = super::arm::jit::StarletJit::new(
                            |address| {
                                modules::Bluetooth::dispatch_address(address)
                                    || modules::DiscInterface::dispatch_address(address)
                                    || modules::Sdio::dispatch_address(address)
                                    || skip::dispatch_address(address)
                            },
                            fastmem,
                        );

                        &mut slot.insert((mapping, jit)).1
                    }
                };

                jit.run(&mut self.cpu, &mut bus, instruction_limit)
            };

            #[cfg(not(all(feature = "jit", any(target_arch = "x86_64", target_arch = "aarch64"))))]
            let executed = {
                self.cpu.step(&mut bus);
                1
            };

            remaining = remaining.saturating_sub(executed);
            bus.hw.advance(executed);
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
