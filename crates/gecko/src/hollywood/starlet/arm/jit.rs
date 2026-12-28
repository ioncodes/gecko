mod arm;
mod shift;
mod thumb;

use std::collections::HashSet;
use std::mem::offset_of;
use std::{fmt, ptr};

use crate::jit_backend::{Config, Jit};
use chapa::BitField;
use jit_gir::{
    CodeDependency, Condition, Effects, Endian, Frontend, FunctionBuilder, Guest, GuestLayoutBuilder, GuestMem,
    GuestMemory, HostFunctions, Location, Slot, SlotSet, Type, Value,
};
use jit_rt::{DataMemory, Direct, Fastmem, MemoryAccess, MemoryAccessCallbacks};

use self::arm::ArmCondition;
use super::cp15::FaultStatus;
use super::{
    Bus, Cpu, DATA_ABORT_RETURN_OFFSET, DATA_ABORT_VECTOR, Mode, Psr, SOFTWARE_INTERRUPT_VECTOR, cp15, decoder,
};
use crate::mmio::fastmem::{AddressSpace, RESERVATION_BYTES};

const REGISTER_NAMES: [&str; 16] = [
    "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "sp", "lr", "pc",
];
const SPSR_NAMES: [&str; BANKS] = ["spsr_fiq", "spsr_irq", "spsr_svc", "spsr_abt", "spsr_und"];
const BANK_NAMES: [[&str; 2]; BANKS] = [
    ["sp_fiq", "lr_fiq"],
    ["sp_irq", "lr_irq"],
    ["sp_svc", "lr_svc"],
    ["sp_abt", "lr_abt"],
    ["sp_und", "lr_und"],
];
const USER_BANK_NAMES: [&str; 2] = ["sp_usr", "lr_usr"];
const FIQ_REGISTER_NAMES: [&str; 5] = ["r8_fiq", "r9_fiq", "r10_fiq", "r11_fiq", "r12_fiq"];
const USER_REGISTER_NAMES: [&str; 5] = ["r8_usr", "r9_usr", "r10_usr", "r11_usr", "r12_usr"];
const BANKS: usize = 5;
const FIQ_BANK: usize = 0;
const R8: usize = 8;
const SP: usize = 13;
const LR: usize = 14;
const PC: usize = 15;
const MODE_SHIFT: u32 = u32::BITS;

#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Exit {
    Budget,
    Coprocessor,
    DataAbort,
    Dispatch,
    Semihosting,
    Unsupported,
}

impl Exit {
    const ALL: [Self; 6] = [
        Self::Budget,
        Self::Coprocessor,
        Self::DataAbort,
        Self::Dispatch,
        Self::Semihosting,
        Self::Unsupported,
    ];

    fn decode(raw: u32) -> Self {
        Self::ALL
            .into_iter()
            .find(|&exit| exit as u32 == raw)
            .unwrap_or_else(|| unreachable!("invalid Starlet JIT exit {raw}"))
    }
}

#[repr(C)]
#[derive(Default)]
struct Context {
    registers: [u32; 16],
    cpsr: Psr,
    remaining: i32,
    exit: u32,
    instruction: u32,
    vector_base: u32,
    dispatched: u32,
    data_abort: u32,
    pending_irq: Psr,
    spsr: [Psr; BANKS],
    banks: [[u32; 16]; BANKS],
    user_bank: [u32; 16],
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct CodeLocation {
    address: u32,
    thumb: bool,
    mode: Mode,
}

impl Location for CodeLocation {
    fn key(self) -> u64 {
        u64::from(self.address | self.thumb as u32) | u64::from(self.mode as u32) << MODE_SHIFT
    }

    fn from_key(key: u64) -> Self {
        let address = key as u32;

        Self {
            address: address & !1,
            thumb: address & 1 != 0,
            mode: Mode::from_raw((key >> MODE_SHIFT) as u8),
        }
    }
}

impl CodeLocation {
    fn width(self) -> u32 {
        if self.thumb { 2 } else { 4 }
    }

    fn pc(self) -> u32 {
        let offset = if self.thumb { 4 } else { 8 };
        self.address.wrapping_add(offset)
    }

    fn aligned_pc(self) -> u32 {
        self.pc() & !3
    }

    fn return_address(self) -> u32 {
        self.address.wrapping_add(self.width()) | self.thumb as u32
    }
}

impl fmt::Display for CodeLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = if self.thumb { "thumb" } else { "arm" };
        let mode = self.mode.name().to_ascii_lowercase();
        write!(f, "starlet_{state}_{mode}_{:08X}", self.address)
    }
}

#[derive(Clone, Copy, Debug)]
enum Instruction {
    Arm(decoder::arm::Instruction),
    Thumb(decoder::thumb::Instruction),
}

impl Instruction {
    fn raw(self) -> u32 {
        match self {
            Self::Arm(instruction) => instruction.0,
            Self::Thumb(instruction) => instruction.0.into(),
        }
    }

    fn condition(self) -> Option<ArmCondition> {
        let Self::Arm(instruction) = self else {
            return None;
        };

        let condition = ArmCondition::decode(instruction.cond());
        if condition.is_always() {
            return None;
        }

        Some(condition)
    }
}

impl fmt::Display for Instruction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Arm(instruction) => write!(
                f,
                "ARM {:?} ({})",
                instruction.mnemonic(),
                disasm::starlet_arm::Instruction(instruction.0)
            ),
            Self::Thumb(instruction) => write!(
                f,
                "Thumb {:?} ({})",
                instruction.mnemonic(),
                disasm::starlet_thumb::Instruction(instruction.0)
            ),
        }
    }
}

#[derive(Clone, Copy)]
struct FlagUpdate {
    negative: Value,
    zero: Value,
    carry: Option<Value>,
    overflow: Option<Value>,
}

#[derive(Clone, Copy)]
struct BankSlots {
    sp: Slot,
    lr: Slot,
}

impl BankSlots {
    fn add(layout: &mut GuestLayoutBuilder, [sp, lr]: [&'static str; 2], bank: usize) -> Self {
        Self {
            sp: layout.add_slot(sp, Type::I32, bank + SP * size_of::<u32>()),
            lr: layout.add_slot(lr, Type::I32, bank + LR * size_of::<u32>()),
        }
    }
}

struct StarletFrontend {
    guest: Guest,
    registers: [Slot; 16],
    remaining: Slot,
    cpsr: Slot,
    exit: Slot,
    instruction: Slot,
    vector_base: Slot,
    dispatched: Slot,
    data_abort: Slot,
    pending_irq: Slot,
    spsr: [Slot; BANKS],
    banks: [BankSlots; BANKS],
    user: BankSlots,
    fiq_registers: [Slot; SP - R8],
    user_registers: [Slot; SP - R8],
    mode: Mode,
    entry: u32,
    dispatch: fn(u32) -> bool,
}

impl StarletFrontend {
    fn new(dispatch: fn(u32) -> bool) -> Self {
        let mut layout = GuestLayoutBuilder::new();
        let registers = std::array::from_fn(|index| {
            layout.add_slot(
                REGISTER_NAMES[index],
                Type::I32,
                offset_of!(Context, registers) + index * size_of::<u32>(),
            )
        });
        let cpsr = layout.add_slot("cpsr", Type::I32, offset_of!(Context, cpsr));
        let remaining = layout.add_slot("remaining", Type::I32, offset_of!(Context, remaining));
        let exit = layout.add_slot("exit", Type::I32, offset_of!(Context, exit));
        let instruction = layout.add_slot("instruction", Type::I32, offset_of!(Context, instruction));
        let vector_base = layout.add_slot("vector_base", Type::I32, offset_of!(Context, vector_base));
        let dispatched = layout.add_slot("dispatched", Type::I32, offset_of!(Context, dispatched));
        let data_abort = layout.add_slot("data_abort", Type::I32, offset_of!(Context, data_abort));
        let pending_irq = layout.add_slot("pending_irq", Type::I32, offset_of!(Context, pending_irq));
        let spsr = std::array::from_fn(|index| {
            layout.add_slot(
                SPSR_NAMES[index],
                Type::I32,
                offset_of!(Context, spsr) + index * size_of::<Psr>(),
            )
        });
        let bank_offset = |bank: usize| offset_of!(Context, banks) + bank * size_of::<[u32; 16]>();
        let banks = std::array::from_fn(|index| BankSlots::add(&mut layout, BANK_NAMES[index], bank_offset(index)));
        let user = BankSlots::add(&mut layout, USER_BANK_NAMES, offset_of!(Context, user_bank));
        let fiq_registers = std::array::from_fn(|index| {
            layout.add_slot(
                FIQ_REGISTER_NAMES[index],
                Type::I32,
                bank_offset(FIQ_BANK) + (R8 + index) * size_of::<u32>(),
            )
        });
        let user_registers = std::array::from_fn(|index| {
            layout.add_slot(
                USER_REGISTER_NAMES[index],
                Type::I32,
                offset_of!(Context, user_bank) + (R8 + index) * size_of::<u32>(),
            )
        });

        let guest = Guest {
            layout: layout.build(),
            host_functions: HostFunctions::new(),
            memory: Some(GuestMemory {
                endian: Endian::Big,
                address_bits: u32::BITS as u8,
            }),
        };

        Self {
            guest,
            registers,
            remaining,
            cpsr,
            exit,
            instruction,
            vector_base,
            dispatched,
            data_abort,
            pending_irq,
            spsr,
            banks,
            user,
            fiq_registers,
            user_registers,
            mode: Mode::Supervisor,
            entry: 0,
            dispatch,
        }
    }

    fn unsupported(&self, builder: &FunctionBuilder, instruction: &Instruction, at: CodeLocation) -> ! {
        unimplemented!(
            "Starlet JIT cannot translate {instruction} at {:08X}\n{}",
            at.address,
            builder.function().display(&self.guest.host_functions)
        )
    }

    fn record_exit(&self, builder: &mut FunctionBuilder, instruction: Instruction, at: CodeLocation, exit: Value) {
        let pc = builder.iconst(Type::I32, at.address.into());
        let instruction = builder.iconst(Type::I32, instruction.raw().into());

        builder.set_state(self.registers[PC], pc);
        builder.set_state(self.instruction, instruction);
        builder.set_state(self.exit, exit);
    }

    fn leave(&self, builder: &mut FunctionBuilder, instruction: Instruction, at: CodeLocation, exit: Exit) {
        let exit = builder.iconst(Type::I32, exit as u64);
        self.record_exit(builder, instruction, at, exit);
        builder.exit();
    }

    fn leave_if(
        &self,
        builder: &mut FunctionBuilder,
        condition: Value,
        instruction: Instruction,
        at: CodeLocation,
        exit: Exit,
    ) {
        let taken = builder.iconst(Type::I32, exit as u64);
        let budget = builder.iconst(Type::I32, Exit::Budget as u64);
        let exit = builder.select(condition, taken, budget);

        self.record_exit(builder, instruction, at, exit);
        builder.exit_if(condition);
    }

    fn leave_on_data_abort(&self, builder: &mut FunctionBuilder, instruction: Instruction, at: CodeLocation) {
        let aborted = builder.get_state_after_memory(self.data_abort);
        let zero = builder.iconst(Type::I32, 0);
        let aborted = builder.icmp(Condition::Ne, aborted, zero);

        self.leave_if(builder, aborted, instruction, at, Exit::DataAbort);
    }

    fn leave_on_unmasked_irq(&self, builder: &mut FunctionBuilder, target: Value) {
        let cpsr = builder.get_state(self.cpsr);
        let pending = builder.get_state(self.pending_irq);
        let unmasked = builder.bnot(cpsr);
        let deliverable = builder.band(unmasked, pending);
        let zero = builder.iconst(Type::I32, 0);
        let deliverable = builder.icmp(Condition::Ne, deliverable, zero);

        builder.set_state(self.registers[PC], target);
        builder.exit_if(deliverable);
    }
}

impl Frontend for StarletFrontend {
    type State = Context;
    type Location = CodeLocation;
    type Decoded = Instruction;

    fn guest(&self) -> &Guest {
        &self.guest
    }

    fn decode(&self, memory: &dyn GuestMem, at: CodeLocation) -> Option<Instruction> {
        if at.address != self.entry && (self.dispatch)(at.address) {
            return None;
        }

        let mut bytes = [0; 4];

        if !memory.read(at.address as u64, &mut bytes[..at.width() as usize]) {
            return None;
        }

        let instruction = if at.thumb {
            let [first, second, ..] = bytes;
            Instruction::Thumb(decoder::thumb::Instruction(u16::from_be_bytes([first, second])))
        } else {
            Instruction::Arm(decoder::arm::Instruction(u32::from_be_bytes(bytes)))
        };

        Some(instruction)
    }

    fn next(&self, at: CodeLocation, _: &Instruction) -> Option<CodeLocation> {
        let address = at.address.checked_add(at.width())?;
        Some(CodeLocation { address, ..at })
    }

    fn ends_block(&self, instruction: &Instruction) -> bool {
        use decoder::arm::Mnemonic as ArmMnemonic;
        use decoder::thumb::{Form as ThumbForm, Mnemonic as ThumbMnemonic};

        if instruction.condition().is_some() {
            return true;
        }

        match instruction {
            Instruction::Arm(instruction) => match instruction.mnemonic() {
                ArmMnemonic::Invalid | ArmMnemonic::B | ArmMnemonic::Bx | ArmMnemonic::Swi | ArmMnemonic::Msr => true,
                ArmMnemonic::Mrc => !cp15::cache_test(*instruction, self.mode),
                ArmMnemonic::Mcr => !cp15::data_cache_operation(*instruction, self.mode),
                ArmMnemonic::Ldm => instruction.list() & (1 << PC) != 0,
                ArmMnemonic::Mrs => {
                    instruction.rd() as usize == PC || instruction.psr() != 0 && self.mode.index().is_none()
                }
                ArmMnemonic::Ldr
                | ArmMnemonic::Ldrh
                | ArmMnemonic::Ldrsb
                | ArmMnemonic::Ldrsh
                | ArmMnemonic::Mov
                | ArmMnemonic::Mvn
                | ArmMnemonic::Add
                | ArmMnemonic::Sub
                | ArmMnemonic::Rsb
                | ArmMnemonic::Adc
                | ArmMnemonic::Sbc
                | ArmMnemonic::Rsc => instruction.rd() as usize == PC,
                _ => false,
            },
            Instruction::Thumb(instruction) => match instruction.mnemonic() {
                ThumbMnemonic::B | ThumbMnemonic::Bx | ThumbMnemonic::Blx | ThumbMnemonic::Bll | ThumbMnemonic::Swi => {
                    true
                }
                ThumbMnemonic::Pop => instruction.extra(),
                ThumbMnemonic::Mov | ThumbMnemonic::Add if instruction.form() == ThumbForm::High => {
                    instruction.high_dest() as usize == PC
                }
                _ => false,
            },
        }
    }

    fn begin_block(&mut self, builder: &mut FunctionBuilder, at: CodeLocation) {
        builder.set_name(at.to_string());
        builder.assume(self.registers[PC], at.address.into());
        self.mode = at.mode;
        self.entry = at.address;

        let cpsr = builder.get_state(self.cpsr);
        let keep = builder.iconst(Type::I32, (!Psr::STATE_MASK).into());
        let state = builder.iconst(Type::I32, Psr::zeroed().with_t(at.thumb).raw().into());
        let cpsr = builder.band(cpsr, keep);
        let cpsr = builder.bor(cpsr, state);
        builder.set_state(self.cpsr, cpsr);

        let remaining = builder.get_state(self.remaining);
        let zero = builder.iconst(Type::I32, 0);
        let exhausted = builder.icmp(Condition::Sle, remaining, zero);

        builder.exit_if(exhausted);
    }

    fn translate(&mut self, builder: &mut FunctionBuilder, instruction: &Instruction, at: CodeLocation) {
        if at.address == self.entry && (self.dispatch)(at.address) {
            let dispatched = builder.get_state(self.dispatched);
            let zero = builder.iconst(Type::I32, 0);
            let pending = builder.icmp(Condition::Eq, dispatched, zero);
            self.leave_if(builder, pending, *instruction, at, Exit::Dispatch);
            builder.set_state(self.dispatched, zero);
        }

        let one = builder.iconst(Type::I32, 1);
        let remaining = builder.get_state(self.remaining);
        let remaining = builder.isub(remaining, one);
        builder.set_state(self.remaining, remaining);

        let condition = instruction.condition();
        let next = CodeLocation {
            address: at.address.wrapping_add(at.width()),
            ..at
        };

        if let Some(condition) = condition {
            let skip = self.condition(builder, condition.inverted());
            builder.jump_if(skip, next);
        }

        match instruction {
            Instruction::Arm(instruction) => self.arm(builder, *instruction, at),
            Instruction::Thumb(instruction) => self.thumb(builder, *instruction, at),
        }

        if condition.is_some() && !builder.is_terminated() {
            builder.jump(next);
        }
    }

    fn finish_block(&mut self, builder: &mut FunctionBuilder, next: CodeLocation) {
        builder.jump(next);
    }

    fn write_location(&self, state: &mut Context, at: CodeLocation) {
        state.registers[PC] = at.address;
        state.cpsr.set_t(at.thumb);
    }
}

struct Memory<B> {
    cpu: *mut Cpu,
    bus: *mut B,
}

impl<B> Memory<B> {
    unsafe fn split<'a>(memory: *const Self) -> (&'a mut Cpu, &'a mut B) {
        unsafe {
            let memory = &*memory;
            (&mut *memory.cpu, &mut *memory.bus)
        }
    }
}

impl<B: Bus> GuestMem for Memory<B> {
    fn read(&self, address: u64, buffer: &mut [u8]) -> bool {
        let (cpu, bus) = unsafe { Self::split(self) };
        let address = cpu.translate(bus, address as u32);

        match buffer.len() {
            2 => buffer.copy_from_slice(&bus.fetch16(address).to_be_bytes()),
            4 => buffer.copy_from_slice(&bus.fetch32(address).to_be_bytes()),
            _ => return false,
        }

        true
    }

    fn code_dependencies(&self, address: u64, length: usize, output: &mut Vec<CodeDependency>) {
        if length == 0 {
            return;
        }

        let (cpu, bus) = unsafe { Self::split(self) };
        let page_bytes = super::mmu::PAGE_BYTES as u64;
        let start = address & !(page_bytes - 1);
        let end = address + length as u64 - 1;

        for page in (start..=end).step_by(page_bytes as usize) {
            if let Some(token) = cpu.code_page(bus, page as u32) {
                output.push(CodeDependency(token));
            }
        }
    }
}

type BusRead = unsafe fn(&BusContext, u64, u32) -> u64;
type BusWrite = unsafe fn(&BusContext, u64, u32, u64);

struct BusContext {
    cpu: *mut Cpu,
    bus: *mut u8,
    data_abort: *mut u32,
    read: Option<BusRead>,
    write: Option<BusWrite>,
}

unsafe extern "C" fn read(context: *mut u8, address: u64, size: u32) -> u64 {
    let context = unsafe { &*context.cast::<BusContext>() };
    let read = context.read.expect("the Starlet JIT has no bus attached");
    unsafe { read(context, address, size) }
}

unsafe extern "C" fn write(context: *mut u8, address: u64, size: u32, value: u64) {
    let context = unsafe { &*context.cast::<BusContext>() };
    let write = context.write.expect("the Starlet JIT has no bus attached");
    unsafe { write(context, address, size, value) }
}

#[cold]
#[inline(never)]
unsafe fn data_abort(context: &BusContext, cpu: &mut Cpu, status: FaultStatus, address: u32) {
    cpu.cp15.data_fault(status, address);
    unsafe { *context.data_abort = 1 };
}

unsafe fn read_bus<B: Bus>(context: &BusContext, address: u64, size: u32) -> u64 {
    let (cpu, bus) = unsafe { (&mut *context.cpu, &mut *context.bus.cast::<B>()) };
    let address = match cpu.try_translate(bus, address as u32) {
        Ok(address) => address,
        Err(status) => {
            unsafe { data_abort(context, cpu, status, address as u32) };
            return 0;
        }
    };
    let aligned = address & !(size - 1);
    let rotation = (address & (size - 1)) * u8::BITS;

    match size {
        1 => bus.read8(address).into(),
        2 => u32::from(bus.read16(aligned)).rotate_right(rotation).into(),
        4 => bus.read32(aligned).rotate_right(rotation).into(),
        _ => unreachable!("Starlet JIT cannot read {size} bytes at {address:08X}"),
    }
}

unsafe fn write_bus<B: Bus>(context: &BusContext, address: u64, size: u32, value: u64) {
    let (cpu, bus) = unsafe { (&mut *context.cpu, &mut *context.bus.cast::<B>()) };
    let address = match cpu.try_translate(bus, address as u32) {
        Ok(address) => address,
        Err(status) => {
            unsafe { data_abort(context, cpu, status, address as u32) };
            return;
        }
    };

    match size {
        1 => bus.write8(address, value as u8),
        2 => bus.write16(address, value as u16),
        4 => bus.write32(address, value as u32),
        _ => unreachable!("Starlet JIT cannot write {size} bytes at {address:08X}"),
    }
}

fn coprocessor(cpu: &mut Cpu, instruction: decoder::arm::Instruction) {
    let address = cpu.pc();
    let rd = instruction.rd() as usize;

    if instruction.mnemonic() == decoder::arm::Mnemonic::Mcr {
        cpu.write_coprocessor(instruction, cpu.registers[rd], address);
    } else {
        cpu.registers[rd] = cpu.read_coprocessor(instruction, address);
    }

    cpu.set_pc(address.wrapping_add(4));
}

fn unsupported(cpu: &Cpu, raw: u32) -> ! {
    let instruction = if cpu.is_thumb() {
        Instruction::Thumb(decoder::thumb::Instruction(raw as u16))
    } else {
        Instruction::Arm(decoder::arm::Instruction(raw))
    };

    unimplemented!(
        "Starlet JIT cannot execute {instruction} at {:08X} in {} mode",
        cpu.pc(),
        cpu.cpsr.mode().name()
    )
}

pub struct StarletJit {
    jit: Jit<'static, StarletFrontend>,
    context: Context,
    bus: Box<BusContext>,
    fastmem: Option<AddressSpace>,
    verified_flushes: Option<u64>,
    mapping: Vec<u8>,
    scratch: Vec<u8>,
    listed: HashSet<CodeLocation>,
    dispatched: Option<CodeLocation>,
}

unsafe impl Send for StarletJit {}

impl StarletJit {
    pub(crate) fn new(dispatch: fn(u32) -> bool, fastmem: Option<AddressSpace>) -> Self {
        let frontend = StarletFrontend::new(dispatch);
        let mut bus = Box::new(BusContext {
            cpu: ptr::null_mut(),
            bus: ptr::null_mut(),
            data_abort: ptr::null_mut(),
            read: None,
            write: None,
        });
        let callbacks = MemoryAccessCallbacks {
            user_context: ptr::from_mut(bus.as_mut()).cast(),
            read,
            write,
        };

        let (access, memory) = match &fastmem {
            Some(space) => {
                let direct = unsafe { Direct::from_raw_parts(space.base() as *mut u8, RESERVATION_BYTES) };
                let fastmem = Fastmem {
                    direct,
                    callbacks,
                    page_table: None,
                };

                (MemoryAccess::Fastmem, DataMemory::Fastmem(fastmem))
            }
            None => (MemoryAccess::Callbacks, DataMemory::Callbacks(callbacks)),
        };
        let config = Config {
            access,
            memory_effects: Effects::NONE,
            pinned: SlotSet::from_iter([frontend.remaining]),
            ..Config::default()
        };
        let jit =
            Jit::new(frontend, config, memory).unwrap_or_else(|error| panic!("cannot create the Starlet JIT: {error}"));

        Self {
            jit,
            context: Context::default(),
            bus,
            fastmem,
            verified_flushes: None,
            mapping: Vec::new(),
            scratch: Vec::new(),
            listed: HashSet::new(),
            dispatched: None,
        }
    }

    pub fn run<B: Bus>(&mut self, cpu: &mut Cpu, bus: &mut B, instruction_limit: i32) -> u64 {
        let flushes = cpu.cp15.translations.flushes();

        if let Some(fastmem) = &self.fastmem
            && self.verified_flushes != Some(flushes)
        {
            self.scratch.clear();
            let captured = fastmem
                .ranges()
                .all(|range| cpu.collect_mapping_tables(range, &mut self.scratch, |ea, len| fastmem.slice(ea, len)));

            if !captured || self.scratch != self.mapping {
                for range in fastmem.ranges() {
                    cpu.verify_identity_mapping(bus, range);
                }

                std::mem::swap(&mut self.mapping, &mut self.scratch);
            }

            self.verified_flushes = Some(flushes);
        }

        let executed = self.execute(cpu, bus, instruction_limit);

        if cpu.cp15.translations.flushes() != flushes {
            self.jit
                .retain_dependencies(|dependency| cpu.code_page_mapped(bus, dependency.0))
                .unwrap_or_else(|error| panic!("cannot invalidate remapped Starlet JIT blocks: {error}"));
        }

        executed
    }

    fn execute<B: Bus>(&mut self, cpu: &mut Cpu, bus: &mut B, instruction_limit: i32) -> u64 {
        if cpu.waiting_for_interrupt {
            return instruction_limit as u64;
        }

        let address = cpu.next_address();
        let at = CodeLocation {
            address,
            thumb: cpu.is_thumb(),
            mode: cpu.cpsr.mode(),
        };

        self.context.registers = cpu.registers;
        self.context.registers[PC] = address;
        self.context.cpsr = cpu.cpsr;
        self.context.remaining = instruction_limit;
        self.context.exit = Exit::Budget as u32;
        self.context.vector_base = cpu.cp15.vector_base();
        self.context.dispatched = (self.dispatched.take() == Some(at)) as u32;
        self.context.data_abort = 0;
        self.context.pending_irq = Psr::zeroed().with_i(cpu.irq_pending);
        self.context.spsr = cpu.spsr;
        self.context.banks = cpu.banks;
        self.context.user_bank = cpu.user_bank;

        #[cfg(unix)]
        if self.fastmem.is_some() {
            assert!(
                crate::mmio::fastmem::fault::prepare_thread(),
                "cannot prepare the Starlet JIT fault stack"
            );
        }

        let memory = Memory {
            cpu: ptr::from_mut(cpu),
            bus: ptr::from_mut(bus),
        };
        self.bus.cpu = ptr::from_mut(cpu);
        self.bus.bus = ptr::from_mut(bus).cast();
        self.bus.data_abort = ptr::from_mut(&mut self.context.data_abort);
        self.bus.read = Some(read_bus::<B>);
        self.bus.write = Some(write_bus::<B>);

        let active = crate::mmio::fastmem::fault::enter(&self.jit);
        self.jit
            .run(&memory, at, &mut self.context)
            .unwrap_or_else(|error| panic!("Starlet JIT failed at {address:08X}: {error}"));
        drop(active);

        //self.print_listings(&memory);
        cpu.registers = self.context.registers;
        cpu.cpsr = self.context.cpsr;
        cpu.spsr = self.context.spsr;
        cpu.banks = self.context.banks;
        cpu.user_bank = self.context.user_bank;
        cpu.set_pc(self.context.registers[PC]);

        match Exit::decode(self.context.exit) {
            Exit::Budget => {}
            Exit::Coprocessor => {
                let instruction = decoder::arm::Instruction(self.context.instruction);
                coprocessor(cpu, instruction);

                if cp15::invalidates_instruction_cache(instruction) {
                    self.jit
                        .clear()
                        .unwrap_or_else(|error| panic!("cannot clear the Starlet JIT: {error}"));
                }
            }
            Exit::DataAbort => {
                let return_address = cpu.pc().wrapping_add(DATA_ABORT_RETURN_OFFSET);
                cpu.enter_exception(Mode::Abort, DATA_ABORT_VECTOR, return_address);
            }
            Exit::Dispatch => {
                cpu.fill_pipeline(bus);
                self.dispatched = Some(CodeLocation {
                    address: cpu.next_address(),
                    thumb: cpu.is_thumb(),
                    mode: cpu.cpsr.mode(),
                });
            }
            Exit::Semihosting => {
                let return_address = cpu.pc().wrapping_add(cpu.instruction_width());

                if cpu.semihosting(bus) {
                    cpu.set_pc(return_address);
                } else {
                    cpu.enter_exception(Mode::Supervisor, SOFTWARE_INTERRUPT_VECTOR, return_address);
                }
            }
            Exit::Unsupported => unsupported(cpu, self.context.instruction),
        }

        (instruction_limit as i64 - self.context.remaining as i64) as u64
    }

    #[allow(dead_code)]
    fn print_listings<B: Bus>(&mut self, memory: &Memory<B>) {
        let mut locations: Vec<_> = self.jit.locations().collect();
        locations.sort_unstable_by_key(|location| location.key());

        for location in locations {
            if !self.listed.insert(location) {
                continue;
            }

            let listing = self
                .jit
                .listing(memory, location)
                .unwrap_or_else(|error| panic!("cannot list Starlet JIT block at {:08X}: {error}", location.address));
            let code = self
                .jit
                .code(location)
                .unwrap_or_else(|| panic!("Starlet JIT block at {:08X} has no code", location.address));
            let code_address = code.as_ptr() as u64;

            eprintln!("{}", listing.gir);
            eprintln!("{}", listing.mir);
            eprintln!(
                "jit func {location} {{
{}}}
",
                crate::jit_backend::disassemble_at(&listing.code, code_address)
            );
        }
    }
}
