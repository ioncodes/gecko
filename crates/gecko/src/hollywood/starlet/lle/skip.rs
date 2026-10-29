use super::bus::Bus;
use crate::hollywood::starlet::arm::{Bus as _, Cpu};
use crate::system::SystemId;

const IOS80_IDLE_BRANCH: u32 = 0xFFFF_0C6E;
const IOS80_DEBUG_REQUESTS: u32 = 0xFFFF_9ECC;
const IOS35_IDLE_BRANCH: u32 = 0xFFFF_0C50;
const IOS35_DEBUG_REQUESTS: u32 = 0xFFFF_9BCC;
const IDLE_BRANCH_INSTRUCTION: u32 = 0xD0FC;
const IDLE_LOOP_STEPS: u64 = 5;

const WL_DELAY_FIRST: u32 = 0x13F0_AA7C;
const WL_DELAY_SECOND: u32 = 0x13F0_AA98;

const INVALIDATE_LINES: u32 = 0xFFFF_2460;
const CLEAN_LINES: u32 = 0xFFFF_2474;
const INVALIDATE_INSTRUCTION: u32 = 0xEE07_0F36;
const CLEAN_INSTRUCTION: u32 = 0xEE07_0F3A;
const LINE_SIZE: u32 = 32;
const CACHE_LOOP_STEPS: u64 = 6;

pub(super) fn firmware_loop<const SYSTEM: SystemId>(cpu: &mut Cpu, bus: &mut Bus<SYSTEM>, budget: u64) -> u64 {
    match cpu.pipeline.pending()[0] {
        Some((IOS80_IDLE_BRANCH, IDLE_BRANCH_INSTRUCTION)) => idle(cpu, bus, budget, IOS80_DEBUG_REQUESTS),
        Some((IOS35_IDLE_BRANCH, IDLE_BRANCH_INSTRUCTION)) => idle(cpu, bus, budget, IOS35_DEBUG_REQUESTS),
        Some((WL_DELAY_FIRST | WL_DELAY_SECOND, _)) => delay(cpu, bus, budget),
        Some((INVALIDATE_LINES, INVALIDATE_INSTRUCTION) | (CLEAN_LINES, CLEAN_INSTRUCTION)) => {
            cache_lines(cpu, bus, budget)
        }
        _ => 0,
    }
}

fn idle<const SYSTEM: SystemId>(cpu: &Cpu, bus: &mut Bus<SYSTEM>, budget: u64, debug_requests: u32) -> u64 {
    if budget < IDLE_LOOP_STEPS || !cpu.is_thumb() || cpu.cpsr.i() || !cpu.cpsr.z() || bus.read32(debug_requests) != 0 {
        return 0;
    }

    bus.hw.skip_idle(budget, IDLE_LOOP_STEPS)
}

fn delay<const SYSTEM: SystemId>(cpu: &Cpu, bus: &mut Bus<SYSTEM>, budget: u64) -> u64 {
    if cpu.is_thumb() || cpu.cpsr.i() {
        return 0;
    }

    let start = cpu.registers[4];
    match start.checked_add(cpu.registers[5]) {
        Some(deadline) if deadline <= i32::MAX as u32 => bus.hw.skip_delay(budget, start, deadline),
        _ => 0,
    }
}

fn cache_lines<const SYSTEM: SystemId>(cpu: &mut Cpu, bus: &mut Bus<SYSTEM>, budget: u64) -> u64 {
    let count = cpu.registers[1];
    if cpu.pipeline.stages[0].is_some() || !(2..=i32::MAX as u32).contains(&count) {
        return 0;
    }

    let skipped = bus
        .hw
        .skip_idle(budget.min(u64::from(count - 1) * CACHE_LOOP_STEPS), CACHE_LOOP_STEPS);
    if skipped != 0 {
        let lines = (skipped / CACHE_LOOP_STEPS) as u32;
        cpu.registers[0] = cpu.registers[0].wrapping_add(lines.wrapping_mul(LINE_SIZE));
        cpu.registers[1] -= lines;
        cpu.cpsr.set_n(false);
        cpu.cpsr.set_z(false);
        cpu.cpsr.set_c(true);
        cpu.cpsr.set_v(false);
    }

    skipped
}
