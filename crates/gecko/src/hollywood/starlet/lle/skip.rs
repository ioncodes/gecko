use super::bus::Bus;
use crate::hollywood::starlet::arm::{Bus as _, Cpu};
use crate::system::SystemId;

const IDLE_BRANCHES: [u32; 4] = [0xFFFF_0C40, 0xFFFF_0C50, 0xFFFF_0C52, 0xFFFF_0C6E];
const IDLE_BRANCH_INSTRUCTION: u32 = 0xD0FC;
const IDLE_LOOP_BODY: u32 = 0x6823_2B00;
const IDLE_LOOP_BODY_OFFSET: u32 = 4;
const IDLE_LOOP_STEPS: u64 = 5;
const DEBUG_REQUESTS_REGISTER: usize = 4;

const WL_DELAY_FIRST: u32 = 0x13F0_AA7C;
const WL_DELAY_FIRST_INSTRUCTION: u32 = 0xEB00_7714;
const WL_DELAY_SECOND: u32 = 0x13F0_AA98;
const WL_DELAY_SECOND_INSTRUCTION: u32 = 0xEB00_770D;

const INVALIDATE_LINES: [u32; 5] = [0xFFFF_1E40, 0xFFFF_1E70, 0xFFFF_2250, 0xFFFF_22A0, 0xFFFF_2460];
const CLEAN_LINES: [u32; 5] = [0xFFFF_1E54, 0xFFFF_1E84, 0xFFFF_2264, 0xFFFF_22B4, 0xFFFF_2474];
const INVALIDATE_INSTRUCTION: u32 = 0xEE07_0F36;
const CLEAN_INSTRUCTION: u32 = 0xEE07_0F3A;
const LINE_SIZE: u32 = 32;
const CACHE_LOOP_STEPS: u64 = 6;

#[cfg(feature = "jit")]
pub(super) fn dispatch_address(address: u32) -> bool {
    IDLE_BRANCHES.contains(&address)
        || matches!(address, WL_DELAY_FIRST | WL_DELAY_SECOND)
        || INVALIDATE_LINES.contains(&address)
        || CLEAN_LINES.contains(&address)
}

pub(super) fn firmware_loop<const SYSTEM: SystemId>(cpu: &mut Cpu, bus: &mut Bus<SYSTEM>, budget: u64) -> u64 {
    match cpu.pipeline.pending()[0] {
        Some((address, IDLE_BRANCH_INSTRUCTION)) if IDLE_BRANCHES.contains(&address) => idle(cpu, bus, budget, address),
        Some((WL_DELAY_FIRST, WL_DELAY_FIRST_INSTRUCTION) | (WL_DELAY_SECOND, WL_DELAY_SECOND_INSTRUCTION)) => {
            delay(cpu, bus, budget)
        }
        Some((address, instruction)) if is_cache_loop(address, instruction) => cache_lines(cpu, bus, budget),
        _ => 0,
    }
}

fn is_cache_loop(address: u32, instruction: u32) -> bool {
    match instruction {
        INVALIDATE_INSTRUCTION => INVALIDATE_LINES.contains(&address),
        CLEAN_INSTRUCTION => CLEAN_LINES.contains(&address),
        _ => false,
    }
}

fn idle<const SYSTEM: SystemId>(cpu: &Cpu, bus: &mut Bus<SYSTEM>, budget: u64, branch: u32) -> u64 {
    if budget < IDLE_LOOP_STEPS || !cpu.is_thumb() || cpu.cpsr.i() || !cpu.cpsr.z() {
        return 0;
    }

    if bus.read32(branch - IDLE_LOOP_BODY_OFFSET) != IDLE_LOOP_BODY {
        return 0;
    }

    if bus.read32(cpu.registers[DEBUG_REQUESTS_REGISTER]) != 0 {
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
