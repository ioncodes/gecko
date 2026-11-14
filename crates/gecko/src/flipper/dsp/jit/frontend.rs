mod arithmetic;
mod control;
mod memory;

use std::cell::{Cell, RefCell};
use std::mem::offset_of;

use jit_gir::{
    Condition, Effects, Frontend, FunctionBuilder, Guest, GuestLayoutBuilder, GuestMem, HostFunctionId, HostFunctions,
    Slot, Type, Value,
};

use crate::flipper::dsp::core::regs::StatusRegister;
use crate::flipper::dsp::core::stack::DspStack;
use crate::flipper::dsp::core::{self, reg};
use crate::flipper::dsp::instruction::{Instruction, opcode};
use crate::flipper::dsp::regs::{ControlStatus, MailboxToCpuHi, MailboxToDspHi};
use crate::flipper::dsp::{self, Dsp, WaitCondition};
use crate::system::{System, SystemId};

const MASK_40: u64 = 0xFF_FFFF_FFFF;
const SIGN_40: u64 = 1 << 39;
const WORD_MASK: u64 = 0xFFFF;
const STACK_MASK: u64 = DspStack::<32>::MASK as u64;
const IMEM_WORDS: u16 = 0x1000;
const IROM_BASE: u16 = 0x8000;
const RAISED_FLAG: u32 = 1 << 16;

const CARRY: u64 = StatusRegister::zeroed().with_carry(true).raw() as u64;
const OVERFLOW: u64 = StatusRegister::zeroed().with_overflow(true).raw() as u64;
const ZERO: u64 = StatusRegister::zeroed().with_arithmetic_zero(true).raw() as u64;
const SIGN: u64 = StatusRegister::zeroed().with_sign(true).raw() as u64;
const ABOVE_S32: u64 = StatusRegister::zeroed().with_above_s32(true).raw() as u64;
const TOP_BITS_EQUAL: u64 = StatusRegister::zeroed().with_top_two_bits_equal(true).raw() as u64;
const LOGICAL_ZERO: u64 = StatusRegister::zeroed().with_logical_zero(true).raw() as u64;
const OVERFLOW_STICKY: u64 = StatusRegister::zeroed().with_overflow_sticky(true).raw() as u64;
const INTERRUPT_ENABLE: u64 = StatusRegister::zeroed().with_interrupt_enable(true).raw() as u64;
const EXTERNAL_INTERRUPT_ENABLE: u64 = StatusRegister::zeroed().with_external_interrupt_enable(true).raw() as u64;
const MULTIPLY_UNSCALED: u64 = StatusRegister::zeroed().with_product_multiply_result_by_2(true).raw() as u64;
const SIGN_EXTEND_40: u64 = StatusRegister::SIGN_EXTENSION_MODE_MASK as u64;
const UNSIGNED_OPERANDS: u64 = StatusRegister::zeroed()
    .with_multiplication_operands_are_signed(true)
    .raw() as u64;
const STATUS_UNREADABLE: u64 = 1 << 8;
const PI_INTERRUPT: u64 = ControlStatus::from_raw(0).with_pi_interrupt(true).raw() as u64;
const HALTED: u64 = ControlStatus::from_raw(0).with_halt(true).raw() as u64;
const DSP_MAIL_BUSY: u64 = MailboxToDspHi::from_raw(0).with_busy(true).raw() as u64;
const CPU_MAIL_BUSY: u64 = MailboxToCpuHi::from_raw(0).with_busy(true).raw() as u64;
const NONZERO_WAIT_LOOP_DISTANCE: u64 = 6;
const COMPARISON_WAIT_LOOP_DISTANCE: u64 = 9;

const CALL_STACK: usize = 0;
const DATA_STACK: usize = 1;
const LOOP_ADDRESS_STACK: usize = 2;
const LOOP_COUNTER_STACK: usize = 3;

const ADDRESS_NAMES: [&str; 4] = ["ar0", "ar1", "ar2", "ar3"];
const INDEX_NAMES: [&str; 4] = ["ix0", "ix1", "ix2", "ix3"];
const WRAP_NAMES: [&str; 4] = ["wr0", "wr1", "wr2", "wr3"];
const STACK_NAMES: [&str; 4] = ["st0_ptr", "st1_ptr", "st2_ptr", "st3_ptr"];
const ACCUMULATOR_NAMES: [[&str; 3]; 2] = [["ac0.h", "ac0.m", "ac0.l"], ["ac1.h", "ac1.m", "ac1.l"]];
const AX_NAMES: [[&str; 2]; 2] = [["ax0.l", "ax0.h"], ["ax1.l", "ax1.h"]];
const POINTER_NAMES: [&str; 4] = ["iram", "irom", "dram", "coef"];

#[derive(Clone, Copy)]
struct Accumulator {
    high: Slot,
    mid: Slot,
    low: Slot,
}

#[derive(Clone, Copy)]
struct AssembledRegister<const PARTS: usize> {
    parts: [Value; PARTS],
    value: Value,
}

struct Registers {
    pc: Slot,
    address: [Slot; 4],
    index: [Slot; 4],
    wrap: [Slot; 4],
    stack_pointers: [Slot; 4],
    accumulators: [Accumulator; 2],
    ax: [[Slot; 2]; 2],
    config: Slot,
    status: Slot,
    product_low: Slot,
    product_mid1: Slot,
    product_high: Slot,
    product_mid2: Slot,
    control_status: Slot,
    mailbox_to_dsp: Slot,
    mailbox_to_cpu: Slot,
    pending_exceptions: Slot,
    remaining: Slot,
    iram: Slot,
    irom: Slot,
    dram: Slot,
    coef: Slot,
}

struct Functions {
    read: HostFunctionId,
    write: HostFunctionId,
}

pub(super) struct Decoded {
    instruction: Instruction,
    size: u16,
    skipped: u16,
    loop_end: bool,
}

pub(super) struct DspFrontend<const SYSTEM: SystemId> {
    guest: Guest,
    registers: Registers,
    stacks: [u64; 4],
    functions: Functions,
    loop_ends: RefCell<Box<[bool]>>,
    pub(super) wait: Cell<WaitCondition>,
    discard: Box<Cell<u16>>,
    entry: u16,
    pub(super) words: u16,
    exit_request: Option<Value>,
    accumulator_values: [Cell<Option<AssembledRegister<3>>>; 2],
    product_value: Cell<Option<AssembledRegister<4>>>,
}

extern "C" fn read_interface<const SYSTEM: SystemId>(system: &mut System<SYSTEM>, address: u32) -> u32 {
    let pending = system.dsp.pending_exceptions;
    let value = dsp::read_dmem(system, address as u16) as u32;

    if system.dsp.pending_exceptions != pending {
        value | RAISED_FLAG
    } else {
        value
    }
}

extern "C" fn write_interface<const SYSTEM: SystemId>(system: &mut System<SYSTEM>, address: u32, value: u32) -> u32 {
    dsp::write_dmem(system, address as u16, value as u16);
    (system.dsp.jit_stale || address as u16 == dsp::addr::IFX_DMBL) as u32
}

impl<const SYSTEM: SystemId> DspFrontend<SYSTEM> {
    pub(super) fn new() -> Self {
        let dsp = offset_of!(System<SYSTEM>, dsp);
        let registers = dsp + offset_of!(Dsp, registers);
        let stack_offsets = [
            offset_of!(core::Registers, call_stack),
            offset_of!(core::Registers, data_stack),
            offset_of!(core::Registers, loop_addr),
            offset_of!(core::Registers, loop_counter),
        ];
        let word = size_of::<u16>();
        let mut layout = GuestLayoutBuilder::new();

        let slots = Registers {
            pc: layout.add_narrow_slot("pc", Type::I32, 2, registers + offset_of!(core::Registers, pc)),
            address: std::array::from_fn(|index| {
                let offset = registers + offset_of!(core::Registers, ar) + index * word;
                layout.add_narrow_slot(ADDRESS_NAMES[index], Type::I32, 2, offset)
            }),
            index: std::array::from_fn(|index| {
                let offset = registers + offset_of!(core::Registers, ix) + index * word;
                layout.add_narrow_slot(INDEX_NAMES[index], Type::I32, 2, offset)
            }),
            wrap: std::array::from_fn(|index| {
                let offset = registers + offset_of!(core::Registers, wr) + index * word;
                layout.add_narrow_slot(WRAP_NAMES[index], Type::I32, 2, offset)
            }),
            stack_pointers: std::array::from_fn(|index| {
                let offset = registers + stack_offsets[index] + DspStack::<32>::ptr_offset();
                layout.add_narrow_slot(STACK_NAMES[index], Type::I32, 1, offset)
            }),
            accumulators: std::array::from_fn(|index| {
                let [high, mid, low] = [
                    [
                        offset_of!(core::Registers, ac0_high),
                        offset_of!(core::Registers, ac1_high),
                    ],
                    [
                        offset_of!(core::Registers, ac0_mid),
                        offset_of!(core::Registers, ac1_mid),
                    ],
                    [
                        offset_of!(core::Registers, ac0_low),
                        offset_of!(core::Registers, ac1_low),
                    ],
                ]
                .map(|offsets| registers + offsets[index]);
                let [high_name, mid_name, low_name] = ACCUMULATOR_NAMES[index];

                Accumulator {
                    high: layout.add_narrow_slot(high_name, Type::I32, 2, high),
                    mid: layout.add_narrow_slot(mid_name, Type::I32, 2, mid),
                    low: layout.add_narrow_slot(low_name, Type::I32, 2, low),
                }
            }),
            ax: std::array::from_fn(|index| {
                let low = registers + offset_of!(core::Registers, ax) + index * word;
                let high = registers + offset_of!(core::Registers, axh) + index * word;

                [
                    layout.add_narrow_slot(AX_NAMES[index][0], Type::I32, 2, low),
                    layout.add_narrow_slot(AX_NAMES[index][1], Type::I32, 2, high),
                ]
            }),
            config: layout.add_narrow_slot("cr", Type::I32, 2, registers + offset_of!(core::Registers, config)),
            status: layout.add_narrow_slot("sr", Type::I32, 2, registers + offset_of!(core::Registers, status)),
            product_low: layout.add_narrow_slot(
                "prod.l",
                Type::I32,
                2,
                registers + offset_of!(core::Registers, product_low),
            ),
            product_mid1: layout.add_narrow_slot(
                "prod.m1",
                Type::I32,
                2,
                registers + offset_of!(core::Registers, product_mid1),
            ),
            product_high: layout.add_narrow_slot(
                "prod.h",
                Type::I32,
                2,
                registers + offset_of!(core::Registers, product_high),
            ),
            product_mid2: layout.add_narrow_slot(
                "prod.m2",
                Type::I32,
                2,
                registers + offset_of!(core::Registers, product_mid2),
            ),
            control_status: layout.add_narrow_slot("csr", Type::I32, 2, dsp + offset_of!(Dsp, csr)),
            mailbox_to_dsp: layout.add_narrow_slot(
                "mailbox_to_dsp_hi",
                Type::I32,
                2,
                dsp + offset_of!(Dsp, mailbox_to_dsp_hi),
            ),
            mailbox_to_cpu: layout.add_narrow_slot(
                "mailbox_to_cpu_hi",
                Type::I32,
                2,
                dsp + offset_of!(Dsp, mailbox_to_cpu_hi),
            ),
            pending_exceptions: layout.add_narrow_slot(
                "pending_exceptions",
                Type::I32,
                1,
                dsp + offset_of!(Dsp, pending_exceptions),
            ),
            remaining: layout.add_slot("remaining", Type::I32, dsp + offset_of!(Dsp, jit_remaining)),
            iram: layout.add_slot(POINTER_NAMES[0], Type::I64, dsp + offset_of!(Dsp, iram)),
            irom: layout.add_slot(POINTER_NAMES[1], Type::I64, dsp + offset_of!(Dsp, irom)),
            dram: layout.add_slot(POINTER_NAMES[2], Type::I64, dsp + offset_of!(Dsp, dram)),
            coef: layout.add_slot(POINTER_NAMES[3], Type::I64, dsp + offset_of!(Dsp, coef)),
        };

        let mut host_functions = HostFunctions::new();
        let functions = Functions {
            read: host_functions.register(
                "read_interface",
                read_interface::<SYSTEM> as extern "C" fn(&mut System<SYSTEM>, u32) -> u32,
                Effects::NONE,
            ),
            write: host_functions.register(
                "write_interface",
                write_interface::<SYSTEM> as extern "C" fn(&mut System<SYSTEM>, u32, u32) -> u32,
                Effects::NONE,
            ),
        };

        Self {
            guest: Guest {
                layout: layout.build(),
                host_functions,
                memory: None,
            },
            registers: slots,
            stacks: stack_offsets.map(|offset| (registers + offset + DspStack::<32>::data_offset()) as u64),
            functions,
            loop_ends: RefCell::new(vec![false; 1 << u16::BITS].into_boxed_slice()),
            wait: Cell::new(WaitCondition::None),
            discard: Box::default(),
            entry: 0,
            words: 0,
            exit_request: None,
            accumulator_values: [const { Cell::new(None) }; 2],
            product_value: Cell::new(None),
        }
    }

    pub(super) fn scan_loops(&self, dsp: &Dsp) {
        let mut loop_ends = self.loop_ends.borrow_mut();
        loop_ends.fill(false);

        for base in [0, IROM_BASE] {
            for address in base..base + IMEM_WORDS {
                let instruction = Instruction::from_words(dsp.read_imem(address), dsp.read_imem(address + 1));

                match instruction.opcode() {
                    opcode::LOOP_REG | opcode::LOOPI => loop_ends[address as usize + 1] = true,
                    opcode::BLOOP | opcode::BLOOPI => {
                        let end = instruction.imm16();
                        loop_ends[end as usize] = true;
                        loop_ends[end.wrapping_sub(1) as usize] = true;
                    }
                    _ => {}
                }
            }
        }
    }

    fn request_exit(&mut self, builder: &mut FunctionBuilder, condition: Value) {
        self.exit_request = Some(match self.exit_request {
            Some(previous) => builder.bor(previous, condition),
            None => condition,
        });
    }

    fn stack_address(&self, builder: &mut FunctionBuilder, stack: usize, pointer: Value) -> Value {
        let state = builder.state_address();
        let pointer = builder.zext(Type::I64, pointer);
        let one = builder.iconst(Type::I64, 1);
        let offset = builder.shl(pointer, one);
        let data = builder.iconst(Type::I64, self.stacks[stack]);
        let offset = builder.iadd(offset, data);
        builder.iadd(state, offset)
    }

    fn stack_top(&self, builder: &mut FunctionBuilder, stack: usize) -> Value {
        let pointer = builder.get_state(self.registers.stack_pointers[stack]);
        let address = self.stack_address(builder, stack, pointer);
        builder.load_host(Type::I32, 2, address)
    }

    fn push_if(&self, builder: &mut FunctionBuilder, condition: Value, stack: usize, value: Value) {
        if builder.const_value(condition) == Some(0) {
            return;
        }

        let slot = self.registers.stack_pointers[stack];
        let pointer = builder.get_state(slot);
        let one = builder.iconst(Type::I32, 1);
        let mask = builder.iconst(Type::I32, STACK_MASK);
        let next = builder.iadd(pointer, one);
        let next = builder.band(next, mask);
        let address = self.stack_address(builder, stack, next);

        let value = if builder.const_value(condition).is_some() {
            value
        } else {
            let previous = builder.load_host(Type::I32, 2, address);
            builder.select(condition, value, previous)
        };

        builder.store_host(2, address, value);

        let pointer = builder.select(condition, next, pointer);
        builder.set_state(slot, pointer);
    }

    fn push(&self, builder: &mut FunctionBuilder, stack: usize, value: Value) {
        let always = builder.bconst(true);
        self.push_if(builder, always, stack, value);
    }

    fn pop_if(&self, builder: &mut FunctionBuilder, condition: Value, stack: usize) -> Value {
        let slot = self.registers.stack_pointers[stack];
        let value = self.stack_top(builder, stack);
        let pointer = builder.get_state(slot);
        let one = builder.iconst(Type::I32, 1);
        let mask = builder.iconst(Type::I32, STACK_MASK);
        let previous = builder.isub(pointer, one);
        let previous = builder.band(previous, mask);
        let pointer = builder.select(condition, previous, pointer);
        builder.set_state(slot, pointer);
        value
    }

    fn pop(&self, builder: &mut FunctionBuilder, stack: usize) -> Value {
        let always = builder.bconst(true);
        self.pop_if(builder, always, stack)
    }

    fn dram_word(&self, builder: &mut FunctionBuilder, address: u16) -> Value {
        let dram = builder.get_state(self.registers.dram);
        let offset = builder.iconst(Type::I64, address as u64 * size_of::<u16>() as u64);
        let pointer = builder.iadd(dram, offset);
        let raw = builder.load_host(Type::I32, 2, pointer);
        builder.bswap(raw, 2)
    }

    fn loop_ends_within(&self, builder: &mut FunctionBuilder, distance: u64) -> Value {
        let zero = builder.iconst(Type::I32, 0);
        let depth = builder.get_state(self.registers.stack_pointers[LOOP_ADDRESS_STACK]);
        let active = builder.icmp(Condition::Ne, depth, zero);
        let end = self.stack_top(builder, LOOP_ADDRESS_STACK);
        let entry = builder.iconst(Type::I32, self.entry as u64);
        let remaining = builder.isub(end, entry);
        let word = builder.iconst(Type::I32, WORD_MASK);
        let remaining = builder.band(remaining, word);
        let distance = builder.iconst(Type::I32, distance);
        let near = builder.icmp(Condition::Ule, remaining, distance);
        builder.band(active, near)
    }

    fn parked(&self, builder: &mut FunctionBuilder) -> Option<Value> {
        let zero = builder.iconst(Type::I32, 0);

        let waiting = match self.wait.get() {
            WaitCondition::None => return None,
            WaitCondition::CpuMailbox => {
                let mailbox = builder.get_state(self.registers.mailbox_to_dsp);
                let busy = builder.test_bits(mailbox, DSP_MAIL_BUSY);
                return Some(builder.not(busy));
            }
            WaitCondition::DspMailbox => {
                let mailbox = builder.get_state(self.registers.mailbox_to_cpu);
                return Some(builder.test_bits(mailbox, CPU_MAIL_BUSY));
            }
            WaitCondition::InterruptZero { addr } => {
                let depth = builder.get_state(self.registers.stack_pointers[LOOP_ADDRESS_STACK]);
                let idle = builder.icmp(Condition::Eq, depth, zero);
                let word = self.dram_word(builder, addr);
                let cleared = builder.icmp(Condition::Eq, word, zero);
                builder.band(idle, cleared)
            }
            WaitCondition::InterruptNonzero { addr } => {
                let near = self.loop_ends_within(builder, NONZERO_WAIT_LOOP_DISTANCE);
                let word = self.dram_word(builder, addr);
                let set = builder.icmp(Condition::Ne, word, zero);
                let far = builder.not(near);
                builder.band(set, far)
            }
            WaitCondition::InterruptComparison { lhs, rhs } => {
                let near = self.loop_ends_within(builder, COMPARISON_WAIT_LOOP_DISTANCE);
                let lhs = self.dram_word(builder, lhs);
                let rhs = self.dram_word(builder, rhs);
                let unsigned = builder.icmp(Condition::Ule, lhs, rhs);
                let lhs = builder.sign_extend_inreg(lhs, 16);
                let rhs = builder.sign_extend_inreg(rhs, 16);
                let signed = builder.icmp(Condition::Sle, lhs, rhs);
                let extended = self.status_bit(builder, SIGN_EXTEND_40);
                let below = builder.select(extended, signed, unsigned);
                let far = builder.not(near);
                builder.band(below, far)
            }
        };

        let enabled = self.status_bit(builder, EXTERNAL_INTERRUPT_ENABLE);
        Some(builder.band(waiting, enabled))
    }

    fn status_bit(&self, builder: &mut FunctionBuilder, mask: u64) -> Value {
        let status = builder.get_state(self.registers.status);
        builder.test_bits(status, mask)
    }

    fn write_status(&self, builder: &mut FunctionBuilder, flags: &[(u64, Value)]) {
        let mut status = builder.get_state(self.registers.status);
        let zero = builder.iconst(Type::I32, 0);

        for &(mask, predicate) in flags {
            let bit = builder.iconst(Type::I32, mask);
            let positioned = builder.select(predicate, bit, zero);
            status = builder.insert_bits(status, positioned, mask);
        }

        builder.set_state(self.registers.status, status);
    }

    fn set_sticky_overflow(&self, builder: &mut FunctionBuilder, overflow: Value) {
        let sticky = self.status_bit(builder, OVERFLOW_STICKY);
        let sticky = builder.bor(sticky, overflow);
        self.write_status(builder, &[(OVERFLOW_STICKY, sticky)]);
    }

    fn saturated_mid(&self, builder: &mut FunctionBuilder, accumulator: usize) -> Value {
        let slots = self.registers.accumulators[accumulator];
        let high = builder.get_state(slots.high);
        let mid = builder.get_state(slots.mid);
        let extended = builder.sign_extend_inreg(mid, 16);
        let fifteen = builder.iconst(Type::I32, 15);
        let extension = builder.ashr(extended, fifteen);
        let word = builder.iconst(Type::I32, WORD_MASK);
        let extension = builder.band(extension, word);
        let overflowed = builder.icmp(Condition::Ne, high, extension);
        let negative = builder.test_bits(high, 0x80);
        let minimum = builder.iconst(Type::I32, i16::MIN as u16 as u64);
        let maximum = builder.iconst(Type::I32, i16::MAX as u64);
        let saturated = builder.select(negative, minimum, maximum);
        let saturated = builder.select(overflowed, saturated, mid);
        let enabled = self.status_bit(builder, SIGN_EXTEND_40);
        builder.select(enabled, saturated, mid)
    }

    fn read_register(&self, builder: &mut FunctionBuilder, index: u8) -> Value {
        let slots = &self.registers;

        match index {
            reg::AR0..=reg::AR3 => builder.get_state(slots.address[(index - reg::AR0) as usize]),
            reg::IX0..=reg::IX3 => builder.get_state(slots.index[(index - reg::IX0) as usize]),
            reg::WR0..=reg::WR3 => builder.get_state(slots.wrap[(index - reg::WR0) as usize]),
            reg::ST0..=reg::ST3 => self.pop(builder, (index - reg::ST0) as usize),
            reg::AC0H | reg::AC1H => builder.get_state(slots.accumulators[(index - reg::AC0H) as usize].high),
            reg::CONFIG => builder.get_state(slots.config),
            reg::SR => {
                let status = builder.get_state(slots.status);
                let mask = builder.iconst(Type::I32, !STATUS_UNREADABLE & WORD_MASK);
                builder.band(status, mask)
            }
            reg::PRODL => builder.get_state(slots.product_low),
            reg::PRODM1 => builder.get_state(slots.product_mid1),
            reg::PRODH => {
                let high = builder.get_state(slots.product_high);
                let mask = builder.iconst(Type::I32, u8::MAX as u64);
                builder.band(high, mask)
            }
            reg::PRODM2 => builder.get_state(slots.product_mid2),
            reg::AX0L | reg::AX1L => builder.get_state(slots.ax[(index - reg::AX0L) as usize][0]),
            reg::AX0H | reg::AX1H => builder.get_state(slots.ax[(index - reg::AX0H) as usize][1]),
            reg::AC0L | reg::AC1L => builder.get_state(slots.accumulators[(index - reg::AC0L) as usize].low),
            reg::AC0M | reg::AC1M => self.saturated_mid(builder, (index - reg::AC0M) as usize),
            _ => unreachable!("DSP register {index}"),
        }
    }

    fn write_register(&self, builder: &mut FunctionBuilder, index: u8, value: Value) {
        let slots = &self.registers;

        let slot = match index {
            reg::AR0..=reg::AR3 => slots.address[(index - reg::AR0) as usize],
            reg::IX0..=reg::IX3 => slots.index[(index - reg::IX0) as usize],
            reg::WR0..=reg::WR3 => slots.wrap[(index - reg::WR0) as usize],
            reg::ST0..=reg::ST3 => return self.push(builder, (index - reg::ST0) as usize, value),
            reg::AC0H | reg::AC1H => {
                let extended = builder.sign_extend_inreg(value, 8);
                return builder.set_state(slots.accumulators[(index - reg::AC0H) as usize].high, extended);
            }
            reg::CONFIG => slots.config,
            reg::SR => slots.status,
            reg::PRODL => slots.product_low,
            reg::PRODM1 => slots.product_mid1,
            reg::PRODH => slots.product_high,
            reg::PRODM2 => slots.product_mid2,
            reg::AX0L | reg::AX1L => slots.ax[(index - reg::AX0L) as usize][0],
            reg::AX0H | reg::AX1H => slots.ax[(index - reg::AX0H) as usize][1],
            reg::AC0L | reg::AC1L => slots.accumulators[(index - reg::AC0L) as usize].low,
            reg::AC0M | reg::AC1M => {
                let accumulator = slots.accumulators[(index - reg::AC0M) as usize];
                let enabled = self.status_bit(builder, SIGN_EXTEND_40);
                let extended = builder.sign_extend_inreg(value, 16);
                let fifteen = builder.iconst(Type::I32, 15);
                let extension = builder.ashr(extended, fifteen);
                let high = builder.get_state(accumulator.high);
                let high = builder.select(enabled, extension, high);
                let zero = builder.iconst(Type::I32, 0);
                let low = builder.get_state(accumulator.low);
                let low = builder.select(enabled, zero, low);

                builder.set_state(accumulator.mid, value);
                builder.set_state(accumulator.high, high);
                builder.set_state(accumulator.low, low);
                return;
            }
            _ => unreachable!("DSP register {index}"),
        };

        builder.set_state(slot, value);
    }

    fn accumulator(&self, builder: &mut FunctionBuilder, index: usize) -> Value {
        let slots = self.registers.accumulators[index];

        if let Some(cached) = self.accumulator_values[index].get()
            && cached.parts == [slots.high, slots.mid, slots.low].map(|slot| builder.get_state(slot))
        {
            return cached.value;
        }

        let high = builder.get_state(slots.high);
        let high = builder.sign_extend_inreg(high, 8);
        let high = builder.sext(Type::I64, high);
        let mid = builder.get_state(slots.mid);
        let mid = builder.zext(Type::I64, mid);
        let low = builder.get_state(slots.low);
        let low = builder.zext(Type::I64, low);
        let thirty_two = builder.iconst(Type::I64, 32);
        let sixteen = builder.iconst(Type::I64, 16);
        let high = builder.shl(high, thirty_two);
        let mid = builder.shl(mid, sixteen);
        let value = builder.bor(high, mid);
        let value = builder.bor(value, low);
        self.accumulator_values[index].set(Some(AssembledRegister {
            parts: [slots.high, slots.mid, slots.low].map(|slot| builder.get_state(slot)),
            value,
        }));
        value
    }

    fn set_accumulator(&self, builder: &mut FunctionBuilder, index: usize, value: Value) {
        let slots = self.registers.accumulators[index];
        let thirty_two = builder.iconst(Type::I64, 32);
        let sixteen = builder.iconst(Type::I64, 16);
        let high = builder.lshr(value, thirty_two);
        let high = builder.trunc(Type::I32, high);
        let high = builder.sign_extend_inreg(high, 8);
        let mid = builder.lshr(value, sixteen);
        let mid = builder.trunc(Type::I32, mid);
        let low = builder.trunc(Type::I32, value);

        builder.set_state(slots.high, high);
        builder.set_state(slots.mid, mid);
        builder.set_state(slots.low, low);
    }

    fn product(&self, builder: &mut FunctionBuilder) -> Value {
        let slots = [
            self.registers.product_high,
            self.registers.product_mid1,
            self.registers.product_mid2,
            self.registers.product_low,
        ];

        if let Some(cached) = self.product_value.get()
            && cached.parts == slots.map(|slot| builder.get_state(slot))
        {
            return cached.value;
        }

        let high = builder.get_state(self.registers.product_high);
        let high = builder.sign_extend_inreg(high, 8);
        let high = builder.sext(Type::I64, high);
        let mid1 = builder.get_state(self.registers.product_mid1);
        let mid1 = builder.zext(Type::I64, mid1);
        let mid2 = builder.get_state(self.registers.product_mid2);
        let mid2 = builder.zext(Type::I64, mid2);
        let low = builder.get_state(self.registers.product_low);
        let low = builder.zext(Type::I64, low);
        let thirty_two = builder.iconst(Type::I64, 32);
        let sixteen = builder.iconst(Type::I64, 16);
        let high = builder.shl(high, thirty_two);
        let mid = builder.iadd(mid1, mid2);
        let mid = builder.shl(mid, sixteen);
        let value = builder.iadd(high, mid);
        let value = builder.iadd(value, low);
        self.product_value.set(Some(AssembledRegister {
            parts: slots.map(|slot| builder.get_state(slot)),
            value,
        }));
        value
    }

    fn product_flags(&self, builder: &mut FunctionBuilder) -> (Value, Value) {
        let mid1 = builder.get_state(self.registers.product_mid1);
        let mid2 = builder.get_state(self.registers.product_mid2);
        let mid = builder.iadd(mid1, mid2);
        let sixteen = builder.iconst(Type::I32, 16);
        let mid_carry = builder.lshr(mid, sixteen);
        let high = builder.get_state(self.registers.product_high);
        let byte = builder.iconst(Type::I32, u8::MAX as u64);
        let high = builder.band(high, byte);
        let sum = builder.iadd(high, mid_carry);
        let carry = builder.icmp(Condition::Ugt, sum, byte);
        let positive_limit = builder.iconst(Type::I32, i8::MAX as u64);
        let at_limit = builder.icmp(Condition::Eq, high, positive_limit);
        let zero = builder.iconst(Type::I32, 0);
        let carried = builder.icmp(Condition::Ne, mid_carry, zero);
        let overflow = builder.band(at_limit, carried);
        (carry, overflow)
    }

    fn set_product(&self, builder: &mut FunctionBuilder, value: Value) {
        let thirty_two = builder.iconst(Type::I64, 32);
        let sixteen = builder.iconst(Type::I64, 16);
        let high = builder.lshr(value, thirty_two);
        let high = builder.trunc(Type::I32, high);
        let high = builder.sign_extend_inreg(high, 8);
        let mid = builder.lshr(value, sixteen);
        let mid = builder.trunc(Type::I32, mid);
        let low = builder.trunc(Type::I32, value);
        let zero = builder.iconst(Type::I32, 0);

        builder.set_state(self.registers.product_high, high);
        builder.set_state(self.registers.product_mid1, mid);
        builder.set_state(self.registers.product_low, low);
        builder.set_state(self.registers.product_mid2, zero);
    }

    fn result_flags(&self, builder: &mut FunctionBuilder, result: Value) -> [(u64, Value); 4] {
        let sign = builder.test_bits(result, SIGN_40);
        let mask = builder.iconst(Type::I64, MASK_40);
        let bits = builder.band(result, mask);
        let zero = builder.iconst(Type::I64, 0);
        let is_zero = builder.icmp(Condition::Eq, bits, zero);
        let twenty_four = builder.iconst(Type::I64, 24);
        let fifty_five = builder.iconst(Type::I64, 55);
        let upper = builder.shl(result, twenty_four);
        let upper = builder.ashr(upper, fifty_five);
        let one = builder.iconst(Type::I64, 1);
        let biased = builder.iadd(upper, one);
        let above = builder.icmp(Condition::Ugt, biased, one);
        let shifted = builder.shl(result, one);
        let differing = builder.bxor(result, shifted);
        let top_differ = builder.test_bits(differing, 1 << 31);
        let top_equal = builder.not(top_differ);

        [
            (SIGN, sign),
            (ZERO, is_zero),
            (ABOVE_S32, above),
            (TOP_BITS_EQUAL, top_equal),
        ]
    }

    fn update_result_flags(&self, builder: &mut FunctionBuilder, result: Value, carry: Value, overflow: Value) {
        let flags = self.result_flags(builder, result);
        self.write_status(builder, &flags);
        self.write_status(builder, &[(CARRY, carry), (OVERFLOW, overflow)]);
    }

    fn add_flags(&self, builder: &mut FunctionBuilder, a: Value, b: Value, result: Value) -> (Value, Value) {
        let mask = builder.iconst(Type::I64, MASK_40);
        let result_bits = builder.band(result, mask);
        let a_bits = builder.band(a, mask);
        let carry = builder.icmp(Condition::Ult, result_bits, a_bits);
        let a_changed = builder.bxor(a, result);
        let b_changed = builder.bxor(b, result);
        let changed = builder.band(a_changed, b_changed);
        let overflow = builder.test_bits(changed, SIGN_40);
        (carry, overflow)
    }

    fn sub_flags(&self, builder: &mut FunctionBuilder, a: Value, b: Value, result: Value) -> (Value, Value) {
        let mask = builder.iconst(Type::I64, MASK_40);
        let result_bits = builder.band(result, mask);
        let a_bits = builder.band(a, mask);
        let carry = builder.icmp(Condition::Uge, a_bits, result_bits);
        let operands = builder.bxor(a, b);
        let changed = builder.bxor(a, result);
        let changed = builder.band(operands, changed);
        let overflow = builder.test_bits(changed, SIGN_40);
        (carry, overflow)
    }

    fn update_add_flags(&self, builder: &mut FunctionBuilder, a: Value, b: Value, result: Value) {
        let (carry, overflow) = self.add_flags(builder, a, b, result);
        self.update_result_flags(builder, result, carry, overflow);
        self.set_sticky_overflow(builder, overflow);
    }

    fn update_sub_flags(&self, builder: &mut FunctionBuilder, a: Value, b: Value, result: Value) {
        let (carry, overflow) = self.sub_flags(builder, a, b, result);
        self.update_result_flags(builder, result, carry, overflow);
        self.set_sticky_overflow(builder, overflow);
    }

    fn condition(&self, builder: &mut FunctionBuilder, code: u8) -> Value {
        let overflow = self.status_bit(builder, OVERFLOW);
        let sign = self.status_bit(builder, SIGN);
        let zero = self.status_bit(builder, ZERO);
        let less = builder.bxor(overflow, sign);
        let not_less = builder.not(less);
        let not_zero = builder.not(zero);
        let above = self.status_bit(builder, ABOVE_S32);
        let top_equal = self.status_bit(builder, TOP_BITS_EQUAL);

        match code {
            0x0 => not_less,
            0x1 => less,
            0x2 => builder.band(not_less, not_zero),
            0x3 => builder.bor(less, zero),
            0x4 => not_zero,
            0x5 => zero,
            0x6 => {
                let carry = self.status_bit(builder, CARRY);
                builder.not(carry)
            }
            0x7 => self.status_bit(builder, CARRY),
            0x8 => builder.not(above),
            0x9 => above,
            0xA => {
                let extended = builder.bor(above, top_equal);
                builder.band(extended, not_zero)
            }
            0xB => {
                let extended = builder.bor(above, top_equal);
                let normal = builder.not(extended);
                builder.bor(normal, zero)
            }
            0xC => {
                let logical = self.status_bit(builder, LOGICAL_ZERO);
                builder.not(logical)
            }
            0xD => self.status_bit(builder, LOGICAL_ZERO),
            0xE => overflow,
            _ => builder.bconst(true),
        }
    }

    fn writes_interrupt_enable(instruction: Instruction) -> bool {
        match instruction.opcode() {
            opcode::SBSET => {
                let bit = 1 << (6 + instruction.bit3() as u64);
                bit & (INTERRUPT_ENABLE | EXTERNAL_INTERRUPT_ENABLE) != 0
            }
            opcode::LRI | opcode::LR | opcode::LRR | opcode::LRRD | opcode::LRRI | opcode::LRRN => {
                instruction.r5() == reg::SR
            }
            opcode::MRR => instruction.rdst() == reg::SR,
            _ => false,
        }
    }

    fn is_control(operation: usize) -> bool {
        matches!(
            operation,
            opcode::JCC
                | opcode::IFCC
                | opcode::CALLCC
                | opcode::RETCC
                | opcode::RTICC
                | opcode::JRCC
                | opcode::CALLRCC
                | opcode::HALT
                | opcode::LOOP_REG
                | opcode::LOOPI
                | opcode::BLOOP
                | opcode::BLOOPI
        )
    }
}

impl<const SYSTEM: SystemId> Frontend for DspFrontend<SYSTEM> {
    type State = System<SYSTEM>;
    type Location = u64;
    type Decoded = Decoded;

    fn guest(&self) -> &Guest {
        &self.guest
    }

    fn decode(&self, memory: &dyn GuestMem, at: u64) -> Option<Decoded> {
        let read = |address: u16| {
            let mut bytes = [0; 2];
            memory
                .read(address as u64, &mut bytes)
                .then(|| u16::from_be_bytes(bytes))
        };

        let pc = at as u16;
        let instruction = Instruction::from_words(read(pc)?, read(pc.wrapping_add(1))?);

        if instruction.opcode() == opcode::INVALID {
            return None;
        }

        let skipped = if instruction.opcode() == opcode::IFCC {
            Instruction::from_words(read(pc.wrapping_add(1))?, 0).size()
        } else {
            0
        };

        Some(Decoded {
            instruction,
            size: instruction.size(),
            skipped,
            loop_end: self.loop_ends.borrow()[pc as usize],
        })
    }

    fn next(&self, at: u64, decoded: &Decoded) -> Option<u64> {
        Some((at as u16).wrapping_add(decoded.size) as u64)
    }

    fn ends_block(&self, decoded: &Decoded) -> bool {
        decoded.loop_end
            || Self::is_control(decoded.instruction.opcode())
            || Self::writes_interrupt_enable(decoded.instruction)
    }

    fn begin_block(&mut self, builder: &mut FunctionBuilder, at: u64) {
        self.entry = at as u16;
        self.words = 0;
        self.accumulator_values.iter().for_each(|cached| cached.set(None));
        self.product_value.set(None);

        builder.assume(self.registers.pc, at);

        let remaining = builder.get_state(self.registers.remaining);
        let zero = builder.iconst(Type::I32, 0);
        let exhausted = builder.icmp(Condition::Sle, remaining, zero);

        let pending = builder.get_state(self.registers.pending_exceptions);
        let pending = builder.icmp(Condition::Ne, pending, zero);
        let enabled = self.status_bit(builder, INTERRUPT_ENABLE);
        let internal = builder.band(pending, enabled);
        let control_status = builder.get_state(self.registers.control_status);
        let requested = builder.test_bits(control_status, PI_INTERRUPT);
        let enabled = self.status_bit(builder, EXTERNAL_INTERRUPT_ENABLE);
        let external = builder.band(requested, enabled);
        let interrupt = builder.bor(internal, external);
        let mut stop = builder.bor(exhausted, interrupt);

        if let Some(parked) = self.parked(builder) {
            stop = builder.bor(stop, parked);
        }

        builder.exit_if(stop);
    }

    fn translate(&mut self, builder: &mut FunctionBuilder, decoded: &Decoded, at: u64) {
        let pc = at as u16;
        let instruction = decoded.instruction;
        let operation = instruction.opcode();
        let natural = pc.wrapping_add(decoded.size);

        self.words += decoded.size;
        self.exit_request = None;

        let remaining = builder.get_state(self.registers.remaining);
        let one = builder.iconst(Type::I32, 1);
        let remaining = builder.isub(remaining, one);
        builder.set_state(self.registers.remaining, remaining);

        if Self::is_control(operation) {
            self.control(builder, decoded, natural);
            return;
        }

        let extension = instruction.ext_opcode();
        let source = extension.and_then(|extension| self.extension_source(builder, extension));

        match operation {
            opcode::NOP | opcode::NX_0 | opcode::NX_1 => {}
            opcode::DAR | opcode::IAR | opcode::SUBARN | opcode::ADDARN => self.address_register(builder, instruction),
            opcode::LRI
            | opcode::LR
            | opcode::SR
            | opcode::MRR
            | opcode::SI
            | opcode::LRR
            | opcode::LRRD
            | opcode::LRRI
            | opcode::LRRN
            | opcode::SRR
            | opcode::SRRD
            | opcode::SRRI
            | opcode::SRRN
            | opcode::LRS
            | opcode::SRSH
            | opcode::SRS
            | opcode::ILRR
            | opcode::ILRRD
            | opcode::ILRRI
            | opcode::ILRRN => self.load_store(builder, instruction),
            opcode::MUL
            | opcode::MULX
            | opcode::MULC
            | opcode::MULAXH
            | opcode::MULMV
            | opcode::MULMVZ
            | opcode::MULAC
            | opcode::MULXMV
            | opcode::MULXMVZ
            | opcode::MULXAC
            | opcode::MULCMV
            | opcode::MULCMVZ
            | opcode::MULCAC
            | opcode::MADD
            | opcode::MSUB
            | opcode::MADDX
            | opcode::MSUBX
            | opcode::MADDC
            | opcode::MSUBC => self.multiply(builder, instruction),
            _ => self.arithmetic(builder, instruction),
        }

        if let Some(extension) = extension {
            self.extension(builder, extension, source);
        }

        if self.ends_block(decoded) {
            let next = builder.iconst(Type::I32, natural as u64);
            self.dispatch(builder, next, &[natural]);
        } else if let Some(request) = self.exit_request.take() {
            let next = builder.iconst(Type::I32, natural as u64);
            builder.set_state(self.registers.pc, next);
            builder.exit_if(request);
        }
    }

    fn finish_block(&mut self, builder: &mut FunctionBuilder, next: u64) {
        builder.jump(next);
    }

    fn write_location(&self, state: &mut System<SYSTEM>, at: u64) {
        state.dsp.registers.pc = at as u16;
    }
}
