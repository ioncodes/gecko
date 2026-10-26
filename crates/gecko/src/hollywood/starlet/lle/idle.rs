use super::bus::Bus;
use crate::hollywood::starlet::arm::{Bus as _, Cpu};
use crate::system::SystemId;

// TODO: This is hardcoded for my particular NAND
const IDLE_BRANCH: u32 = 0xFFFF_0C6E;
const DEBUG_REQUESTS: u32 = 0xFFFF_9ECC;

pub(super) fn skip<const SYSTEM: SystemId>(cpu: &Cpu, bus: &mut Bus<SYSTEM>, budget: u64) -> u64 {
    if budget < 5
        || cpu.pipeline.pending()[0].map(|(address, _)| address) != Some(IDLE_BRANCH)
        || !cpu.is_thumb()
        || cpu.cpsr.i()
        || !cpu.cpsr.z()
        || bus.hw.irq_pending()
    {
        return 0;
    }

    if bus.read32(DEBUG_REQUESTS) != 0 {
        return 0;
    }

    bus.hw.skip_idle(budget, 5)
}
