mod floating_point;
mod integer;
mod memory;
mod quantized;
mod system;

use std::cell::{Cell, RefCell};

use jit_gir::{
    Condition, Endian, Frontend, FunctionBuilder, Guest, GuestLayoutBuilder, GuestMem, GuestMemory, HostFunctions,
    Location, Slot, SlotSet, Type, Value,
};

use crate::gekko::condition::ConditionField;
use crate::gekko::instruction::{Instruction, opcode};
use crate::gekko::msr::Msr;
use crate::gekko::spr::Xer;
use crate::system::{System, SystemId};

use super::{abi, block, idle};

const REGISTER_NAMES: [&str; 32] = [
    "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15", "r16", "r17",
    "r18", "r19", "r20", "r21", "r22", "r23", "r24", "r25", "r26", "r27", "r28", "r29", "r30", "r31",
];
const FLOAT_REGISTER_NAMES: [[&str; 2]; 32] = [
    ["f0", "ps1_0"],
    ["f1", "ps1_1"],
    ["f2", "ps1_2"],
    ["f3", "ps1_3"],
    ["f4", "ps1_4"],
    ["f5", "ps1_5"],
    ["f6", "ps1_6"],
    ["f7", "ps1_7"],
    ["f8", "ps1_8"],
    ["f9", "ps1_9"],
    ["f10", "ps1_10"],
    ["f11", "ps1_11"],
    ["f12", "ps1_12"],
    ["f13", "ps1_13"],
    ["f14", "ps1_14"],
    ["f15", "ps1_15"],
    ["f16", "ps1_16"],
    ["f17", "ps1_17"],
    ["f18", "ps1_18"],
    ["f19", "ps1_19"],
    ["f20", "ps1_20"],
    ["f21", "ps1_21"],
    ["f22", "ps1_22"],
    ["f23", "ps1_23"],
    ["f24", "ps1_24"],
    ["f25", "ps1_25"],
    ["f26", "ps1_26"],
    ["f27", "ps1_27"],
    ["f28", "ps1_28"],
    ["f29", "ps1_29"],
    ["f30", "ps1_30"],
    ["f31", "ps1_31"],
];
const XER_CARRY: u32 = Xer::zeroed().with_ca(true).raw();
const XER_OVERFLOW: u32 = Xer::zeroed().with_ov(true).raw();
const XER_SUMMARY_OVERFLOW: u32 = Xer::zeroed().with_so(true).raw();
const XER_CONDITION_FLAGS: u32 = XER_SUMMARY_OVERFLOW | XER_OVERFLOW | XER_CARRY;
const CONDITION_FIELD_BITS: u32 = 4;
const CONDITION_FIELD_MASK: u32 = 0xF;
const CONDITION_TOP_FIELD_SHIFT: u32 = 7 * CONDITION_FIELD_BITS;
const CONDITION_LESS: u32 = ConditionField::zeroed().with_lt(true).raw() as u32;
const CONDITION_GREATER: u32 = ConditionField::zeroed().with_gt(true).raw() as u32;
const CONDITION_EQUAL: u32 = ConditionField::zeroed().with_eq(true).raw() as u32;
const CONDITION_SUMMARY: u32 = ConditionField::zeroed().with_so(true).raw() as u32;
const MSR_EXTERNAL_INTERRUPT: u32 = Msr::zeroed().with_ee(true).raw();
const BRANCH_IGNORE_CONDITION: u8 = 0x10;
const BRANCH_CONDITION_TRUE: u8 = 0x08;
const BRANCH_IGNORE_COUNT: u8 = 0x04;
const BRANCH_COUNT_ZERO: u8 = 0x02;
const MAX_INLINE_BRANCH_DISTANCE: i32 = 32;

const _: () = assert!(XER_SUMMARY_OVERFLOW == 1 << 31 && CONDITION_SUMMARY == 1);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct CodeLocation {
    pub pc: u32,
    pub quantization: Option<u32>,
}

impl CodeLocation {
    pub const fn at(pc: u32) -> Self {
        Self {
            pc: pc & !3,
            quantization: None,
        }
    }

    const fn next(self) -> Self {
        Self {
            pc: self.pc.wrapping_add(4),
            quantization: self.quantization,
        }
    }
}

impl Location for CodeLocation {
    fn key(self) -> u64 {
        let specialization = self.quantization.map_or(0, |packed| {
            quantized::SPECIALIZATION_FLAG | ((packed as u64) << quantized::SPECIALIZATION_SHIFT)
        });

        self.pc as u64 | specialization
    }

    fn from_key(key: u64) -> Self {
        let quantization = if key & quantized::SPECIALIZATION_FLAG != 0 {
            Some((key >> quantized::SPECIALIZATION_SHIFT) as u32)
        } else {
            None
        };

        Self {
            pc: key as u32 & !3,
            quantization,
        }
    }
}

struct Registers {
    general: [Slot; 32],
    floating: [[Slot; 2]; 32],
    fpscr: Slot,
    msr: Slot,
    srr0: Slot,
    srr1: Slot,
    condition: Slot,
    xer: Slot,
    link: Slot,
    count: Slot,
    pc: Slot,
    cia: Slot,
    nia: Slot,
    cycles: Slot,
    deadline: Slot,
    dirty: Slot,
    reservation: Slot,
    exception: Slot,
    gqr_load_ids: Slot,
    gqr_store_ids: Slot,
    special: [Option<Slot>; 1024],
    segment: [Slot; 16],
    timebase_offset: Slot,
    decrementer_cycle: Slot,
    decrementer_value: Slot,
    decrementer_pending: Slot,
    interrupt_status: Slot,
    interrupt_mask: Slot,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct HostMemory {
    ram: usize,
    mem2: usize,
    code_refcount: usize,
    page_generations: usize,
}

impl HostMemory {
    pub(super) fn new<const SYSTEM: SystemId>(mmio: &crate::mmio::Mmio<SYSTEM>) -> Self {
        Self {
            ram: mmio.ram_ptr,
            mem2: mmio.mem2.as_ptr() as usize,
            code_refcount: mmio.code_refcount_ptr,
            page_generations: mmio.memory_page_generations.as_ptr() as usize,
        }
    }
}

pub struct GekkoFrontend<const SYSTEM: SystemId> {
    guest: Guest,
    registers: Registers,
    runtime: system::RuntimeFunctions,
    pub(super) cache_ready: Option<usize>,
    pub(super) host_memory: HostMemory,
    discarded_line: Box<[u64; 4]>,
    block: block::BlockSpec,
    floating_guard: bool,
    observable: SlotSet,
    gqr_tables: Box<RefCell<quantized::GqrTables>>,
    pairs: RefCell<Vec<usize>>,
    dispatch_pending: Cell<bool>,
    specialized: bool,
    #[cfg(feature = "jit-stats")]
    executions: rustc_hash::FxHashMap<CodeLocation, Box<u64>>,
    #[cfg(feature = "jit-stats")]
    idle_statistics: Box<[u64; 2]>,
}

impl<const SYSTEM: SystemId> GekkoFrontend<SYSTEM> {
    pub(super) fn new(cache_ready: Option<usize>, host_memory: HostMemory) -> Self {
        const { abi::assert_state_window::<SYSTEM>() };

        let mut layout = GuestLayoutBuilder::new();
        let mut registers = Registers {
            decrementer_pending: layout.add_slot(
                "decrementer_pending",
                Type::Bool,
                abi::dec_interrupt_pending_offset::<SYSTEM>(),
            ),
            interrupt_status: layout.add_slot("interrupt_status", Type::I32, abi::pi_intsr_offset::<SYSTEM>()),
            interrupt_mask: layout.add_slot("interrupt_mask", Type::I32, abi::pi_intmr_offset::<SYSTEM>()),
            special: [None; 1024],
            segment: std::array::from_fn(|index| {
                layout.add_slot(
                    system::SEGMENT_NAMES[index],
                    Type::I32,
                    abi::sr_base_offset::<SYSTEM>() + index * size_of::<u32>(),
                )
            }),
            timebase_offset: layout.add_slot("timebase_offset", Type::I64, abi::timebase_offset_offset::<SYSTEM>()),
            decrementer_cycle: layout.add_slot("decrementer_cycle", Type::I64, abi::dec_start_cycle_offset::<SYSTEM>()),
            decrementer_value: layout.add_slot("decrementer_value", Type::I32, abi::dec_start_value_offset::<SYSTEM>()),
            general: std::array::from_fn(|index| {
                layout.add_slot(
                    REGISTER_NAMES[index],
                    Type::I32,
                    abi::gpr_base_offset::<SYSTEM>() + index * size_of::<u32>(),
                )
            }),
            floating: std::array::from_fn(|index| {
                std::array::from_fn(|lane| {
                    layout.add_slot(
                        FLOAT_REGISTER_NAMES[index][lane],
                        Type::F64,
                        abi::fpr_base_offset::<SYSTEM>() + (index * 2 + lane) * size_of::<f64>(),
                    )
                })
            }),
            fpscr: layout.add_slot("fpscr", Type::I32, abi::fpscr_offset::<SYSTEM>()),
            msr: layout.add_slot("msr", Type::I32, abi::msr_offset::<SYSTEM>()),
            srr0: layout.add_slot(
                "srr0",
                Type::I32,
                abi::spr_field_offset::<SYSTEM>(26).expect("SRR0 offset"),
            ),
            srr1: layout.add_slot(
                "srr1",
                Type::I32,
                abi::spr_field_offset::<SYSTEM>(27).expect("SRR1 offset"),
            ),
            condition: layout.add_slot("cr", Type::I32, abi::cr_offset::<SYSTEM>()),
            xer: layout.add_slot("xer", Type::I32, abi::xer_offset::<SYSTEM>()),
            link: layout.add_slot("lr", Type::I32, abi::lr_offset::<SYSTEM>()),
            count: layout.add_slot("ctr", Type::I32, abi::ctr_offset::<SYSTEM>()),
            pc: layout.add_slot("pc", Type::I32, abi::pc_offset::<SYSTEM>()),
            cia: layout.add_slot("cia", Type::I32, abi::cia_offset::<SYSTEM>()),
            nia: layout.add_slot("nia", Type::I32, abi::nia_offset::<SYSTEM>()),
            cycles: layout.add_slot("cycles", Type::I64, abi::cycles_offset::<SYSTEM>()),
            deadline: layout.add_slot("deadline", Type::I64, abi::next_deadline_offset::<SYSTEM>()),
            reservation: layout.add_slot("reservation", Type::I32, abi::reserve_addr_offset::<SYSTEM>()),
            exception: layout.add_slot("jit_exception", Type::I32, abi::jit_exception_offset::<SYSTEM>()),
            gqr_load_ids: layout.add_slot("gqr_load_ids", Type::I64, abi::gqr_load_ids_offset::<SYSTEM>()),
            gqr_store_ids: layout.add_slot("gqr_store_ids", Type::I64, abi::gqr_store_ids_offset::<SYSTEM>()),
            dirty: layout.add_slot("dirty", Type::Bool, abi::jit_dirty_offset::<SYSTEM>()),
        };

        let mut observable = SlotSet::empty();

        for slot in [registers.cycles, registers.pc, registers.nia] {
            observable.insert(slot);
        }

        for &(number, name) in system::SPECIAL_NAMES {
            let slot = match number {
                1 => registers.xer,
                8 => registers.link,
                9 => registers.count,
                26 => registers.srr0,
                27 => registers.srr1,
                _ => layout.add_slot(
                    name,
                    Type::I32,
                    abi::spr_field_offset::<SYSTEM>(number).expect("SPR offset"),
                ),
            };
            registers.special[number as usize] = Some(slot);
        }

        let mut host_functions = HostFunctions::new();
        let runtime = system::RuntimeFunctions::register::<SYSTEM>(&mut host_functions, &registers);
        let guest = Guest {
            layout: layout.build(),
            host_functions,
            memory: Some(GuestMemory {
                endian: Endian::Big,
                address_bits: 32,
            }),
        };

        Self {
            guest,
            registers,
            runtime,
            cache_ready,
            host_memory,
            discarded_line: Box::default(),
            floating_guard: false,
            observable,
            gqr_tables: Box::default(),
            pairs: RefCell::new(Vec::new()),
            dispatch_pending: Cell::new(false),
            specialized: false,
            block: block::BlockSpec {
                start_pc: 0,
                instrs: Vec::new(),
                addresses: Vec::new(),
                terminator: block::TermKind::LengthCap,
            },
            #[cfg(feature = "jit-stats")]
            executions: rustc_hash::FxHashMap::default(),
            #[cfg(feature = "jit-stats")]
            idle_statistics: Box::new([0; 2]),
        }
    }

    pub(super) fn block(&self) -> &block::BlockSpec {
        &self.block
    }

    #[cfg(feature = "jit-stats")]
    pub(super) fn execution_counts(&self) -> impl Iterator<Item = (CodeLocation, u64)> + '_ {
        self.executions.iter().map(|(&key, count)| (key, **count))
    }

    #[cfg(feature = "jit-stats")]
    pub(super) fn idle_counts(&self) -> (u64, u64) {
        let [calls, cycles] = *self.idle_statistics;
        (calls, cycles)
    }

    pub(super) fn interrupt_pending(&self, builder: &mut FunctionBuilder) -> Value {
        let msr = builder.get_state(self.registers.msr);
        let enabled = builder.test_bits(msr, MSR_EXTERNAL_INTERRUPT as u64);
        let status = builder.get_state(self.registers.interrupt_status);
        let mask = builder.get_state(self.registers.interrupt_mask);
        let pending = builder.band(status, mask);
        let zero = builder.iconst(Type::I32, 0);
        let external = builder.icmp(Condition::Ne, pending, zero);
        let decrementer = builder.get_state(self.registers.decrementer_pending);
        let pending = builder.bor(external, decrementer);
        builder.band(enabled, pending)
    }

    fn is_join(&self, pc: u32) -> bool {
        self.block
            .addresses
            .iter()
            .zip(&self.block.instrs)
            .any(|(&address, &word)| {
                let instruction = Instruction(word);

                instruction.opcode() == opcode::BCX
                    && !instruction.aa()
                    && address.wrapping_add_signed(instruction.bd() as i32) == pc
            })
    }

    pub(super) fn pinned_slots(&self) -> SlotSet {
        SlotSet::from_iter([self.registers.cycles, self.registers.deadline])
    }

    fn set_next_pc(&self, builder: &mut FunctionBuilder, value: Value) {
        builder.set_state(self.registers.pc, value);
        builder.set_state(self.registers.nia, value);
    }

    fn general_or_zero(&self, builder: &mut FunctionBuilder, register: u8) -> Value {
        if register == 0 {
            builder.iconst(Type::I32, 0)
        } else {
            builder.get_state(self.registers.general[register as usize])
        }
    }

    fn write_condition_field(&self, builder: &mut FunctionBuilder, field: u8, value: Value) {
        let shift = (7 - field as u32) * CONDITION_FIELD_BITS;
        let old = builder.get_state(self.registers.condition);
        let position = builder.iconst(Type::I32, shift as u64);
        let positioned = builder.shl(value, position);
        let result = builder.insert_bits(old, positioned, (CONDITION_FIELD_MASK << shift) as u64);
        builder.set_state(self.registers.condition, result);
    }

    fn write_condition_predicates(&self, builder: &mut FunctionBuilder, field: u8, predicates: [Value; 4]) {
        let zero = builder.iconst(Type::I32, 0);
        let mut result = zero;

        for (mask, predicate) in [CONDITION_LESS, CONDITION_GREATER, CONDITION_EQUAL, CONDITION_SUMMARY]
            .into_iter()
            .zip(predicates)
        {
            let mask = builder.iconst(Type::I32, mask as u64);
            let bit = builder.select(predicate, mask, zero);
            result = builder.bor(result, bit);
        }

        self.write_condition_field(builder, field, result);
    }

    fn compare(&self, builder: &mut FunctionBuilder, field: u8, a: Value, b: Value, signed: bool) {
        let less = builder.icmp(if signed { Condition::Slt } else { Condition::Ult }, a, b);
        let greater = builder.icmp(if signed { Condition::Sgt } else { Condition::Ugt }, a, b);
        let equal = builder.icmp(Condition::Eq, a, b);
        let summary = self.read_xer_flag(builder, XER_SUMMARY_OVERFLOW);

        let less_mask = builder.iconst(Type::I32, CONDITION_LESS as u64);
        let greater_mask = builder.iconst(Type::I32, CONDITION_GREATER as u64);
        let equal_mask = builder.iconst(Type::I32, CONDITION_EQUAL as u64);
        let not_less = builder.select(greater, greater_mask, equal_mask);
        let ordered = builder.select(less, less_mask, not_less);
        let xer = builder.get_state(self.registers.xer);
        let shift = builder.iconst(Type::I32, XER_SUMMARY_OVERFLOW.trailing_zeros() as u64);
        let overflow = builder.lshr(xer, shift);
        let result = builder.bor(ordered, overflow);

        for (mask, predicate) in [CONDITION_LESS, CONDITION_GREATER, CONDITION_EQUAL, CONDITION_SUMMARY]
            .into_iter()
            .zip([less, greater, equal, summary])
        {
            builder.define_bit_predicate(result, mask.trailing_zeros(), predicate);
        }

        self.write_condition_field(builder, field, result);
    }

    fn condition_bit(&self, builder: &mut FunctionBuilder, bit: u8, set: bool) -> Value {
        let packed = builder.get_state(self.registers.condition);
        let predicate = builder.test_bits(packed, 1u64 << (31 - bit));
        if set { predicate } else { builder.not(predicate) }
    }

    fn read_xer_flag(&self, builder: &mut FunctionBuilder, flag: u32) -> Value {
        let packed = builder.get_state(self.registers.xer);
        builder.test_bits(packed, flag as u64)
    }

    fn write_xer_flag(&self, builder: &mut FunctionBuilder, flag: u32, condition: Value) {
        let xer = builder.get_state(self.registers.xer);
        let mask = builder.iconst(Type::I32, flag as u64);
        let zero = builder.iconst(Type::I32, 0);
        let positioned = builder.select(condition, mask, zero);
        let result = builder.insert_bits(xer, positioned, flag as u64);
        builder.set_state(self.registers.xer, result);
    }

    fn write_overflow(&self, builder: &mut FunctionBuilder, condition: Value) {
        self.write_xer_flag(builder, XER_OVERFLOW, condition);
        let previous = self.read_xer_flag(builder, XER_SUMMARY_OVERFLOW);
        let summary = builder.bor(previous, condition);
        self.write_xer_flag(builder, XER_SUMMARY_OVERFLOW, summary);
    }

    fn branch_condition(&self, builder: &mut FunctionBuilder, instruction: Instruction, use_count: bool) -> Value {
        let options = instruction.bo();
        let mut take = builder.bconst(true);

        if use_count && options & BRANCH_IGNORE_COUNT == 0 {
            let count = builder.get_state(self.registers.count);
            let one = builder.iconst(Type::I32, 1);
            let count = builder.isub(count, one);
            builder.set_state(self.registers.count, count);

            let zero = builder.iconst(Type::I32, 0);
            take = builder.icmp(
                if options & BRANCH_COUNT_ZERO != 0 {
                    Condition::Eq
                } else {
                    Condition::Ne
                },
                count,
                zero,
            );
        }

        if options & BRANCH_IGNORE_CONDITION == 0 {
            let satisfied = self.condition_bit(builder, instruction.bi(), options & BRANCH_CONDITION_TRUE != 0);
            take = builder.band(take, satisfied);
        }

        take
    }

    fn branch(&self, builder: &mut FunctionBuilder, instruction: Instruction, pc: u32) {
        let operation = instruction.opcode();
        let fallthrough = CodeLocation::at(pc).next();
        let fall = builder.iconst(Type::I32, fallthrough.pc as u64);

        let displacement = match operation {
            opcode::BX => Some(instruction.li() as i32),
            opcode::BCX => Some(instruction.bd() as i32),
            _ => None,
        };
        let static_target = displacement.map(|displacement| {
            if instruction.aa() {
                displacement as u32
            } else {
                pc.wrapping_add_signed(displacement)
            }
        });
        let target = match static_target {
            Some(target) => builder.iconst(Type::I32, target as u64),
            None => {
                let slot = if operation == opcode::BCLRX {
                    self.registers.link
                } else {
                    self.registers.count
                };
                let address = builder.get_state(slot);
                let mask = builder.iconst(Type::I32, !3u32 as u64);
                builder.band(address, mask)
            }
        };
        let take = if operation == opcode::BX {
            builder.bconst(true)
        } else {
            self.branch_condition(builder, instruction, operation != opcode::BCCTRX)
        };

        if instruction.lk() {
            builder.set_state(self.registers.link, fall);
        }

        let mut next = builder.select(take, target, fall);
        let idle = idle::classify(&self.block);

        match idle {
            idle::IdleClass::BranchToSelf | idle::IdleClass::PollingLoop => {
                let cycles = builder.get_state(self.registers.cycles);
                let deadline = builder.get_state(self.registers.deadline);
                let pending = builder.icmp(Condition::Ult, cycles, deadline);
                let advance = builder.band(take, pending);
                let advanced = builder.select(advance, deadline, cycles);
                builder.set_state(self.registers.cycles, advanced);

                #[cfg(feature = "jit-stats")]
                {
                    let calls = builder.iconst(Type::I64, std::ptr::from_ref(&self.idle_statistics[0]) as u64);
                    let total = builder.load_host(Type::I64, 8, calls);
                    let one = builder.iconst(Type::I64, 1);
                    let zero = builder.iconst(Type::I64, 0);
                    let increment = builder.select(take, one, zero);
                    let total = builder.iadd(total, increment);
                    builder.store_host(8, calls, total);

                    let elapsed = builder.isub(advanced, cycles);
                    let skipped = builder.iconst(Type::I64, std::ptr::from_ref(&self.idle_statistics[1]) as u64);
                    let total = builder.load_host(Type::I64, 8, skipped);
                    let total = builder.iadd(total, elapsed);
                    builder.store_host(8, skipped, total);
                }
            }
            idle::IdleClass::PointerIterLoop { gpr, stride } => {
                let remaining = builder.get_state(self.registers.count);
                let value = builder.get_state(self.registers.general[gpr as usize]);
                let stride = builder.iconst(Type::I32, stride as u32 as u64);
                let delta = builder.imul(remaining, stride);
                let value = builder.iadd(value, delta);
                builder.set_state(self.registers.general[gpr as usize], value);

                let zero = builder.iconst(Type::I32, 0);
                builder.set_state(self.registers.count, zero);

                let remaining = builder.zext(Type::I64, remaining);
                let cost = builder.iconst(Type::I64, self.block.cycles());
                let elapsed = builder.imul(remaining, cost);
                let cycles = builder.get_state(self.registers.cycles);
                let cycles = builder.iadd(cycles, elapsed);
                builder.set_state(self.registers.cycles, cycles);

                next = fall;
            }
            idle::IdleClass::CacheRangeLoop { gpr, flush } if self.cache_ready.is_none() => {
                let count = builder.get_state(self.registers.count);
                let address = builder.get_state(self.registers.general[gpr as usize]);
                let cost = builder.iconst(Type::I32, self.block.cycles());
                let range = if flush {
                    self.runtime.flush_range
                } else {
                    self.runtime.invalidate_range
                };
                let skipped = builder.call(range, &[address, count, cost]).unwrap();
                let left = builder.isub(count, skipped);
                builder.set_state(self.registers.count, left);

                let stride = builder.iconst(Type::I32, crate::mmio::CODE_LINE_BYTES as u64);
                let bytes = builder.imul(skipped, stride);
                let address = builder.iadd(address, bytes);
                builder.set_state(self.registers.general[gpr as usize], address);

                let skipped = builder.zext(Type::I64, skipped);
                let cost = builder.iconst(Type::I64, self.block.cycles());
                let elapsed = builder.imul(skipped, cost);
                let cycles = builder.get_state(self.registers.cycles);
                let cycles = builder.iadd(cycles, elapsed);
                builder.set_state(self.registers.cycles, cycles);

                let zero = builder.iconst(Type::I32, 0);
                let repeat = builder.icmp(Condition::Ne, left, zero);
                builder.branch(repeat, CodeLocation::at(self.block.start_pc), fallthrough);
                return;
            }
            idle::IdleClass::CacheRangeLoop { .. } | idle::IdleClass::None => {}
        }

        if static_target.is_none() {
            self.set_next_pc(builder, next);
        }

        if instruction.lk() {
            builder.push_return(fallthrough);
        }

        if matches!(idle, idle::IdleClass::PointerIterLoop { .. }) {
            builder.jump(fallthrough);
            return;
        }

        match (operation, static_target) {
            (opcode::BX, Some(_)) if !self.ends_block(&instruction) => {}
            (opcode::BX, Some(target)) => builder.jump(CodeLocation::at(target)),
            (opcode::BCX, Some(target)) if !self.ends_block(&instruction) => {
                builder.jump_if(take, CodeLocation::at(target));
            }
            (opcode::BCX, Some(target)) => builder.branch(take, CodeLocation::at(target), fallthrough),
            (opcode::BCLRX, _) if !instruction.lk() => builder.jump_return(next),
            _ => builder.jump_indirect(next),
        }
    }
}

impl<const SYSTEM: SystemId> Frontend for GekkoFrontend<SYSTEM> {
    type State = System<SYSTEM>;
    type Location = CodeLocation;
    type Decoded = Instruction;

    fn guest(&self) -> &Guest {
        &self.guest
    }

    fn decode(&self, memory: &dyn GuestMem, at: CodeLocation) -> Option<Instruction> {
        let mut bytes = [0; 4];

        if !memory.read(at.pc as u64, &mut bytes) {
            return None;
        }

        let instruction = Instruction(u32::from_be_bytes(bytes));
        self.prepare_quantized(memory, instruction, at);

        Some(instruction)
    }

    fn next(&self, at: CodeLocation, instruction: &Instruction) -> Option<CodeLocation> {
        if self.is_join(at.pc) && !self.ends_block(instruction) {
            return None;
        }

        if instruction.opcode() == opcode::BX && !self.ends_block(instruction) {
            Some(CodeLocation {
                pc: at.pc.wrapping_add_signed(instruction.li() as i32),
                ..at
            })
        } else {
            Some(at.next())
        }
    }

    fn ends_block(&self, instruction: &Instruction) -> bool {
        if instruction.opcode() == opcode::BX
            && !instruction.lk()
            && !instruction.aa()
            && (4..=MAX_INLINE_BRANCH_DISTANCE).contains(&(instruction.li() as i32))
        {
            return false;
        }

        if instruction.opcode() == opcode::BCX
            && !instruction.lk()
            && !instruction.aa()
            && (instruction.bd() as i32) > 0
            && instruction.bo() & BRANCH_IGNORE_COUNT != 0
            && instruction.bo() & BRANCH_IGNORE_CONDITION == 0
        {
            return false;
        }

        block::classify_terminator(*instruction).is_some()
            || self.dispatches(*instruction)
            || quantized::writes_gqr(*instruction)
    }

    fn begin_block(&mut self, builder: &mut FunctionBuilder, at: CodeLocation) {
        self.floating_guard = false;
        self.specialized = at.quantization.is_some();
        self.pairs.borrow_mut().clear();
        self.dispatch_pending.set(false);
        self.block.start_pc = at.pc;
        self.block.instrs.clear();
        self.block.addresses.clear();
        self.block.terminator = block::TermKind::LengthCap;

        builder.set_transient(SlotSet::from_iter([
            self.registers.pc,
            self.registers.nia,
            self.registers.cia,
        ]));

        let pc = builder.iconst(Type::I32, at.pc as u64);
        self.set_next_pc(builder, pc);

        let cycles = builder.get_state(self.registers.cycles);
        let deadline = builder.get_state(self.registers.deadline);
        let exhausted = builder.icmp(Condition::Uge, cycles, deadline);
        builder.exit_if(exhausted);

        #[cfg(feature = "jit-stats")]
        if at.quantization.is_none() {
            let counter = self.executions.entry(at).or_default();
            let address = builder.iconst(Type::I64, std::ptr::from_ref(counter.as_ref()) as u64);
            let count = builder.load_host(Type::I64, 8, address);
            let one = builder.iconst(Type::I64, 1);
            let next = builder.iadd(count, one);
            builder.store_host(8, address, next);
        }
    }

    fn translate(&mut self, builder: &mut FunctionBuilder, instruction: &Instruction, at: CodeLocation) {
        self.block.instrs.push(instruction.0);
        self.block.addresses.push(at.pc);
        self.block.terminator = block::classify_terminator(*instruction).unwrap_or(block::TermKind::LengthCap);

        let operation = instruction.opcode();

        if self.dispatches(*instruction) {
            self.quantized_dispatch(builder, at.pc);
            return;
        }

        let pc = builder.iconst(Type::I32, at.pc as u64);
        builder.set_state(self.registers.cia, pc);

        let cycles = builder.get_state(self.registers.cycles);
        let cost = builder.iconst(Type::I64, crate::gekko::cycles::cycles_for_op(operation) as u64);
        let cycles = builder.iadd(cycles, cost);
        builder.set_state(self.registers.cycles, cycles);

        if quantized::is_quantized(operation) {
            self.quantized(builder, *instruction, at);
        } else if matches!(operation, opcode::BX | opcode::BCX | opcode::BCLRX | opcode::BCCTRX) {
            self.branch(builder, *instruction, at.pc);
        } else if !self.integer(builder, *instruction)
            && !self.floating_point(builder, *instruction, at.pc)
            && !self.memory(builder, *instruction, at.pc)
            && !self.system(builder, *instruction, at.pc)
        {
            unimplemented!(
                "PowerPC jitastic instruction {:#010X} at {:#010X}",
                instruction.0,
                at.pc
            );
        }

        if quantized::writes_gqr(*instruction) {
            self.refresh_gqr_ids_call(builder);
        }

        if self.ends_block(instruction) && !builder.is_terminated() {
            self.finish_block(builder, at.next());
        }
    }

    fn finish_block(&mut self, builder: &mut FunctionBuilder, next: CodeLocation) {
        let pc = builder.iconst(Type::I32, next.pc as u64);
        self.set_next_pc(builder, pc);

        builder.jump(CodeLocation::at(next.pc));
    }

    fn write_location(&self, state: &mut System<SYSTEM>, at: CodeLocation) {
        state.gekko.pc = at.pc;
        state.gekko.nia = at.pc;
    }
}
