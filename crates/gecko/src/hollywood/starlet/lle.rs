mod bus;

use crate::hollywood::starlet::arm::Cpu;
use bus::Bus;

static BOOT0: &[u8] = include_bytes!("../../../../../private/boot0.bin");

const RESET_VECTOR: u32 = 0xFFFF_0000;
const BROADWAY_CYCLES_PER_STEP: u64 = 3;

pub struct StarletLle {
    cpu: Cpu,
    bus: Bus,
}

impl StarletLle {
    pub fn new() -> Self {
        Self {
            cpu: Cpu::new(),
            bus: Bus::new(BOOT0),
        }
    }

    pub(crate) fn initialize(&mut self) {
        self.cpu = Cpu::new();
        self.cpu.cpsr.set_i(true);
        self.cpu.cpsr.set_f(true);
        self.cpu.set_pc(RESET_VECTOR);
    }

    pub(crate) fn run(&mut self, broadway_cycles: u64) {
        for _ in 0..broadway_cycles / BROADWAY_CYCLES_PER_STEP {
            self.cpu.step(&mut self.bus);
        }
    }

    pub(super) fn unimplemented(&self) -> ! {
        unimplemented!("Starlet LLE is not implemented yet")
    }
}
