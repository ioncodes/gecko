use chapa::BitField;
use jit_gir::{Condition, FlagCondition, FunctionBuilder, Location, Opcode, Slot, Type, Value};

use super::shift::ShiftKind;
use super::{CodeLocation, Exit, FlagUpdate, Instruction, LR, PC, R8, SOFTWARE_INTERRUPT_VECTOR, SP, StarletFrontend};
use crate::hollywood::starlet::arm::decoder::{self, arm};
use crate::hollywood::starlet::arm::semihosting::ARM_SEMIHOSTING;
use crate::hollywood::starlet::arm::shift::Shift;
use crate::hollywood::starlet::arm::{Mode, Psr, UNDEFINED_VECTOR, cp15};

const ARM_STORE_PC_OFFSET: u32 = 12;
const ARM_OPERAND_PC_OFFSET: u32 = 8;
const ARM_REGISTER_SHIFT_PC_OFFSET: u32 = 12;
const CONDITION_FLAGS: u32 = Psr::NEGATIVE_MASK | Psr::ZERO_MASK | Psr::CARRY_MASK | Psr::OVERFLOW_MASK;
const CPSR_CONTROL: u32 = Psr::IRQ_DISABLE_MASK | Psr::FIQ_DISABLE_MASK | Psr::MODE_MASK;
const SPSR_CONTROL: u32 = CPSR_CONTROL | Psr::STATE_MASK;
const BANKED_MODES: [Mode; 5] = [Mode::Fiq, Mode::Irq, Mode::Supervisor, Mode::Abort, Mode::Undefined];
const UNBANKED_MODES: [Mode; 2] = [Mode::User, Mode::System];

fn operand_pc_offset(form: arm::Form) -> u32 {
    match form {
        arm::Form::RegReg => ARM_REGISTER_SHIFT_PC_OFFSET,
        _ => ARM_OPERAND_PC_OFFSET,
    }
}

fn flag_tests(builder: &mut FunctionBuilder, flags: Value) -> FlagUpdate {
    let negative = builder.test_flags(flags, FlagCondition::Negative);
    let zero = builder.test_flags(flags, FlagCondition::Zero);
    let carry = builder.test_flags(flags, FlagCondition::Carry);
    let overflow = builder.test_flags(flags, FlagCondition::Overflow);

    FlagUpdate {
        negative,
        zero,
        carry: Some(carry),
        overflow: Some(overflow),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ConditionTest {
    Equal,
    CarrySet,
    Negative,
    Overflow,
    Higher,
    GreaterEqual,
    Greater,
    Always,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ArmCondition {
    test: ConditionTest,
    inverted: bool,
}

impl ArmCondition {
    pub(super) fn decode(code: u8) -> Self {
        let test = match code >> 1 {
            0 => ConditionTest::Equal,
            1 => ConditionTest::CarrySet,
            2 => ConditionTest::Negative,
            3 => ConditionTest::Overflow,
            4 => ConditionTest::Higher,
            5 => ConditionTest::GreaterEqual,
            6 => ConditionTest::Greater,
            _ => ConditionTest::Always,
        };

        Self {
            test,
            inverted: code & 1 != 0,
        }
    }

    pub(super) fn is_always(self) -> bool {
        self.test == ConditionTest::Always && !self.inverted
    }

    pub(super) fn inverted(self) -> Self {
        Self {
            inverted: !self.inverted,
            ..self
        }
    }
}

impl StarletFrontend {
    pub(super) fn load(
        &self,
        builder: &mut FunctionBuilder,
        address: Value,
        size: u32,
        signed: bool,
        instruction: Instruction,
        at: CodeLocation,
    ) -> Value {
        let value = if signed {
            let address = builder.align_down(address, size as u64);
            let value = builder.load(Type::I32, size, address);
            builder.sign_extend_inreg(value, size * 8)
        } else {
            builder.load(Type::I32, size, address)
        };

        self.leave_on_data_abort(builder, instruction, at);
        value
    }

    pub(super) fn store(
        &self,
        builder: &mut FunctionBuilder,
        address: Value,
        size: u32,
        value: Value,
        instruction: Instruction,
        at: CodeLocation,
    ) {
        let address = builder.align_down(address, size as u64);
        builder.store(size, address, value);
        self.leave_on_data_abort(builder, instruction, at);
    }

    pub(super) fn arm(&mut self, builder: &mut FunctionBuilder, instruction: arm::Instruction, at: CodeLocation) {
        use arm::Mnemonic as M;

        match instruction.mnemonic() {
            M::Ldr | M::Str | M::Ldrh | M::Strh | M::Strd | M::Ldrsb | M::Ldrsh => {
                self.single_transfer(builder, instruction, at)
            }
            M::Ldm | M::Stm => self.block_transfer(builder, instruction, at),
            M::Add | M::Sub | M::Rsb | M::Cmp | M::Cmn => self.add_subtract(builder, instruction, at),
            M::Adc | M::Sbc | M::Rsc => self.add_subtract_carry(builder, instruction, at),
            M::And | M::Eor | M::Orr | M::Bic | M::Tst | M::Teq => self.logical(builder, instruction, at),
            M::Mov | M::Mvn => self.mov(builder, instruction, at),
            M::Multiply | M::Umull | M::Umlal | M::Smull | M::Smlal | M::Smulbb => self.multiply(builder, instruction),
            M::Clz => {
                let value = builder.get_state(self.registers[instruction.rm() as usize]);
                let value = builder.clz(value);
                builder.set_state(self.registers[instruction.rd() as usize], value);
            }
            M::B | M::Bx => self.branch(builder, instruction, at),
            M::Mrs => self.mrs(builder, instruction, at),
            M::Msr => self.msr(builder, instruction, at),
            M::Mcr if cp15::data_cache_operation(instruction, at.mode) => {}
            M::Mcr | M::Mrc => self.coprocessor(builder, instruction, at),
            M::Swi => {
                let semihosting = instruction.comment() == ARM_SEMIHOSTING;
                self.software_interrupt(builder, Instruction::Arm(instruction), semihosting, at);
            }
            M::Invalid => self.undefined(builder, at),
            _ => self.unsupported(builder, &Instruction::Arm(instruction), at),
        }
    }

    fn enter_exception(&mut self, builder: &mut FunctionBuilder, at: CodeLocation, mode: Mode, vector: u32, link: u32) {
        let bank = mode.index().expect("exception modes have an SPSR");
        let cpsr = builder.get_state(self.cpsr);

        self.switch_mode(builder, at.mode, mode);
        builder.set_state(self.spsr[bank], cpsr);

        let link = builder.iconst(Type::I32, link.into());
        builder.set_state(self.registers[LR], link);

        let keep = builder.iconst(Type::I32, (!(Psr::MODE_MASK | Psr::STATE_MASK)).into());
        let entered = Psr::zeroed().with_mode(mode).with_irq_disable(true).raw();
        let entered = builder.iconst(Type::I32, entered.into());
        let cpsr = builder.band(cpsr, keep);
        let cpsr = builder.bor(cpsr, entered);
        builder.set_state(self.cpsr, cpsr);

        let base = builder.get_state(self.vector_base);
        let vector = builder.iconst(Type::I32, vector.into());
        let target = builder.bor(base, vector);
        let mode = builder.iconst(Type::I32, (mode as u32).into());

        self.jump_to(builder, target, mode);
    }

    fn undefined(&mut self, builder: &mut FunctionBuilder, at: CodeLocation) {
        self.enter_exception(
            builder,
            at,
            Mode::Undefined,
            UNDEFINED_VECTOR,
            at.address.wrapping_add(4),
        );
    }

    pub(super) fn software_interrupt(
        &mut self,
        builder: &mut FunctionBuilder,
        instruction: Instruction,
        semihosting: bool,
        at: CodeLocation,
    ) {
        if semihosting {
            self.leave(builder, instruction, at, Exit::Semihosting);
            return;
        }

        let link = at.address.wrapping_add(at.width());
        self.enter_exception(builder, at, Mode::Supervisor, SOFTWARE_INTERRUPT_VECTOR, link);
    }

    fn coprocessor(&mut self, builder: &mut FunctionBuilder, instruction: arm::Instruction, at: CodeLocation) {
        if !cp15::accessible(instruction, at.mode) {
            self.undefined(builder, at);
            return;
        }

        let rd = instruction.rd() as usize;
        if !cp15::cache_test(instruction, at.mode) {
            assert_ne!(rd, PC, "CP15 transfer through PC at {:08X}", at.address);

            self.leave(builder, Instruction::Arm(instruction), at, Exit::Coprocessor);
            return;
        }

        if rd != PC {
            let value = builder.iconst(Type::I32, cp15::CACHE_CLEAN.into());
            builder.set_state(self.registers[rd], value);
            return;
        }

        let cpsr = builder.get_state(self.cpsr);
        let flags = builder.iconst(Type::I32, cp15::CACHE_CLEAN.into());
        let cpsr = Self::merge_psr(builder, cpsr, flags, CONDITION_FLAGS);
        builder.set_state(self.cpsr, cpsr);
    }

    pub(super) fn register_value(
        &self,
        builder: &mut FunctionBuilder,
        register: usize,
        at: CodeLocation,
        pc_offset: u32,
    ) -> Value {
        if register == PC {
            return builder.iconst(Type::I32, at.address.wrapping_add(pc_offset).into());
        }

        builder.get_state(self.registers[register])
    }

    fn operand(
        &self,
        builder: &mut FunctionBuilder,
        instruction: arm::Instruction,
        at: CodeLocation,
    ) -> (Value, Option<Value>) {
        match instruction.form() {
            arm::Form::Imm => {
                let value = builder.iconst(Type::I32, instruction.imm().into());

                if instruction.rotate() == 0 {
                    return (value, None);
                }

                let carry = builder.bconst(instruction.imm() & Psr::NEGATIVE_MASK != 0);

                (value, Some(carry))
            }
            arm::Form::RegImm => {
                let value = self.register_value(builder, instruction.rm() as usize, at, ARM_OPERAND_PC_OFFSET);
                let shift = Shift::decode_immediate(instruction.shift(), instruction.amount().into());

                self.shift_immediate(builder, value, shift)
            }
            arm::Form::RegReg => {
                let value = self.register_value(builder, instruction.rm() as usize, at, ARM_REGISTER_SHIFT_PC_OFFSET);
                let amount = self.register_value(builder, instruction.rs() as usize, at, ARM_OPERAND_PC_OFFSET);
                let (value, carry) =
                    self.shift_register(builder, value, amount, ShiftKind::decode(instruction.shift()));

                (value, Some(carry))
            }
            _ => unimplemented!("ARM operand {:08X} at {:08X}", instruction.0, at.address),
        }
    }

    pub(super) fn arithmetic_flags(
        &self,
        builder: &mut FunctionBuilder,
        base: Value,
        offset: Value,
        add: bool,
    ) -> Value {
        let opcode = if add { Opcode::Iadd } else { Opcode::Isub };
        let (result, flags) = builder.binary_flags(opcode, base, offset);
        let update = flag_tests(builder, flags);
        self.write_flags(builder, update);

        result
    }

    pub(super) fn carry_flags(
        &self,
        builder: &mut FunctionBuilder,
        opcode: Opcode,
        lhs: Value,
        rhs: Value,
        write: bool,
    ) -> Value {
        let cpsr = builder.get_state(self.cpsr);
        let carry = builder.test_bits(cpsr, Psr::CARRY_MASK.into());

        if !write {
            return builder.ternary(opcode, lhs, rhs, carry);
        }

        let (result, flags) = builder.ternary_flags(opcode, lhs, rhs, carry);
        let update = flag_tests(builder, flags);
        self.write_flags(builder, update);

        result
    }

    pub(super) fn logical_flags(
        &self,
        builder: &mut FunctionBuilder,
        opcode: Opcode,
        base: Value,
        operand: Value,
        carry: Option<Value>,
    ) -> Value {
        let (result, flags) = builder.binary_flags(opcode, base, operand);
        let negative = builder.test_flags(flags, FlagCondition::Negative);
        let zero = builder.test_flags(flags, FlagCondition::Zero);
        let update = FlagUpdate {
            negative,
            zero,
            carry,
            overflow: None,
        };
        self.write_flags(builder, update);

        result
    }

    pub(super) fn write_flags(&self, builder: &mut FunctionBuilder, update: FlagUpdate) {
        let zero = builder.iconst(Type::I32, 0);
        let mut positioned = zero;
        let mut written = 0;

        for (mask, predicate) in [
            (Psr::NEGATIVE_MASK, Some(update.negative)),
            (Psr::ZERO_MASK, Some(update.zero)),
            (Psr::CARRY_MASK, update.carry),
            (Psr::OVERFLOW_MASK, update.overflow),
        ] {
            if let Some(predicate) = predicate {
                written |= mask;
                let mask = builder.iconst(Type::I32, mask.into());
                let bit = builder.select(predicate, mask, zero);
                positioned = builder.bor(positioned, bit);
            }
        }

        let cpsr = builder.get_state(self.cpsr);
        let result = builder.insert_bits(cpsr, positioned, written.into());
        builder.set_state(self.cpsr, result);
    }

    pub(super) fn set_nz(&self, builder: &mut FunctionBuilder, result: Value, carry: Option<Value>) {
        let ty = builder.function().value_type(result);
        let zero = builder.iconst(ty, 0);
        let negative = builder.icmp(Condition::Slt, result, zero);
        let equal = builder.icmp(Condition::Eq, result, zero);
        let update = FlagUpdate {
            negative,
            zero: equal,
            carry,
            overflow: None,
        };
        self.write_flags(builder, update);
    }

    fn write_register(&self, builder: &mut FunctionBuilder, register: usize, value: Value) {
        if register != PC {
            builder.set_state(self.registers[register], value);
            return;
        }

        let target = builder.align_down(value, 4);
        self.indirect_jump(builder, target);
    }

    fn jump_to(&self, builder: &mut FunctionBuilder, target: Value, mode: Value) {
        let target = builder.zext(Type::I64, target);
        let mode = builder.zext(Type::I64, mode);
        let shift = builder.iconst(Type::I64, super::MODE_SHIFT.into());
        let mode = builder.shl(mode, shift);
        let key = builder.bor(target, mode);

        match builder.const_value(key) {
            Some(key) => builder.jump(CodeLocation::from_key(key)),
            None => builder.jump_indirect(key),
        }
    }

    pub(super) fn indirect_jump(&self, builder: &mut FunctionBuilder, target: Value) {
        let mode = builder.iconst(Type::I32, (self.mode as u32).into());
        self.jump_to(builder, target, mode);
    }

    pub(super) fn branch_exchange(&self, builder: &mut FunctionBuilder, target: Value) {
        let one = builder.iconst(Type::I32, 1);
        let thumb = builder.shl(target, one);
        let halfword = builder.band(target, thumb);
        let target = builder.insert_bits(target, halfword, 0b10);

        self.indirect_jump(builder, target);
    }

    fn banked_slot(&self, mode: Mode, register: usize) -> Slot {
        let bank = mode.index().map_or(self.user, |bank| self.banks[bank]);

        match register {
            SP => bank.sp,
            LR => bank.lr,
            _ if mode == Mode::Fiq => self.fiq_registers[register - R8],
            _ if mode.index().is_none() => self.user_registers[register - R8],
            _ => unreachable!("{mode:?} mode does not bank r{register}"),
        }
    }

    fn leave_bank(&self, builder: &mut FunctionBuilder, mode: Mode) {
        for register in mode.bank_register_range().into_iter().flatten() {
            let banked = builder.get_state(self.registers[register]);
            let user = builder.get_state(self.banked_slot(Mode::User, register));
            builder.set_state(self.banked_slot(mode, register), banked);
            builder.set_state(self.registers[register], user);
        }
    }

    fn switch_mode(&self, builder: &mut FunctionBuilder, old: Mode, new: Mode) {
        if old == new {
            return;
        }

        self.leave_bank(builder, old);

        for register in new.bank_register_range().into_iter().flatten() {
            let user = builder.get_state(self.registers[register]);
            let banked = builder.get_state(self.banked_slot(new, register));
            builder.set_state(self.banked_slot(Mode::User, register), user);
            builder.set_state(self.registers[register], banked);
        }
    }

    fn saved_mode(&self, builder: &mut FunctionBuilder, at: CodeLocation) -> (Value, Value) {
        let bank = at.mode.index().expect("exception returns require an SPSR");
        let spsr = builder.get_state(self.spsr[bank]);
        let mask = builder.iconst(Type::I32, Psr::MODE_MASK.into());
        let mode = builder.band(spsr, mask);

        (spsr, mode)
    }

    fn unsupported_mode(builder: &mut FunctionBuilder, mode: Value) -> Value {
        let mut unsupported = builder.bconst(true);

        for candidate in BANKED_MODES.into_iter().chain(UNBANKED_MODES) {
            let candidate = builder.iconst(Type::I32, (candidate as u32).into());
            let differs = builder.icmp(Condition::Ne, mode, candidate);
            unsupported = builder.band(unsupported, differs);
        }

        unsupported
    }

    fn check_return_mode(&self, builder: &mut FunctionBuilder, instruction: arm::Instruction, at: CodeLocation) {
        let (_, mode) = self.saved_mode(builder, at);
        let unsupported = Self::unsupported_mode(builder, mode);

        self.leave_if(
            builder,
            unsupported,
            Instruction::Arm(instruction),
            at,
            Exit::Unsupported,
        );
    }

    fn enter_mode(&self, builder: &mut FunctionBuilder, from: Mode, mode: Value) {
        self.leave_bank(builder, from);

        for register in R8..=LR {
            let user = builder.get_state(self.registers[register]);
            let mut value = user;

            for banked in BANKED_MODES.into_iter().filter(|banked| banked.is_banked(register)) {
                let saved = builder.get_state(self.banked_slot(banked, register));
                let banked = builder.iconst(Type::I32, (banked as u32).into());
                let entered = builder.icmp(Condition::Eq, mode, banked);
                value = builder.select(entered, saved, value);
            }

            builder.set_state(self.banked_slot(Mode::User, register), user);
            builder.set_state(self.registers[register], value);
        }
    }

    fn return_from_exception(&mut self, builder: &mut FunctionBuilder, target: Value, at: CodeLocation) {
        let (spsr, mode) = self.saved_mode(builder, at);

        self.enter_mode(builder, at.mode, mode);
        builder.set_state(self.cpsr, spsr);

        let thumb = builder.test_bits(spsr, Psr::STATE_MASK.into());
        let thumb_mask = builder.iconst(Type::I32, (!1u32).into());
        let arm_mask = builder.iconst(Type::I32, (!3u32).into());
        let mask = builder.select(thumb, thumb_mask, arm_mask);
        let address = builder.band(target, mask);
        let one = builder.iconst(Type::I32, 1);
        let zero = builder.iconst(Type::I32, 0);
        let state = builder.select(thumb, one, zero);
        let target = builder.bor(address, state);

        self.leave_on_unmasked_irq(builder, address);
        self.jump_to(builder, target, mode);
    }

    fn exception_return(&self, instruction: arm::Instruction, at: CodeLocation) -> bool {
        instruction.rd() as usize == PC && instruction.s() && at.mode.index().is_some()
    }

    pub(super) fn add_subtract(
        &mut self,
        builder: &mut FunctionBuilder,
        instruction: arm::Instruction,
        at: CodeLocation,
    ) {
        let add = matches!(instruction.mnemonic(), arm::Mnemonic::Add | arm::Mnemonic::Cmn);
        let compare = matches!(instruction.mnemonic(), arm::Mnemonic::Cmn | arm::Mnemonic::Cmp);
        let pc_offset = operand_pc_offset(instruction.form());
        let base = self.register_value(builder, instruction.rn() as usize, at, pc_offset);
        let (offset, _) = self.operand(builder, instruction, at);
        let (base, offset) = if instruction.mnemonic() == arm::Mnemonic::Rsb {
            (offset, base)
        } else {
            (base, offset)
        };
        let exception_return = !compare && self.exception_return(instruction, at);
        let value = if (instruction.s() || compare) && !exception_return {
            self.arithmetic_flags(builder, base, offset, add)
        } else if add {
            builder.iadd(base, offset)
        } else {
            builder.isub(base, offset)
        };

        if exception_return {
            self.check_return_mode(builder, instruction, at);
            self.return_from_exception(builder, value, at);
            return;
        }

        if !compare {
            self.write_register(builder, instruction.rd() as usize, value);
        }
    }

    fn add_subtract_carry(&mut self, builder: &mut FunctionBuilder, instruction: arm::Instruction, at: CodeLocation) {
        let pc_offset = operand_pc_offset(instruction.form());
        let base = self.register_value(builder, instruction.rn() as usize, at, pc_offset);
        let (operand, _) = self.operand(builder, instruction, at);
        let (opcode, lhs, rhs) = match instruction.mnemonic() {
            arm::Mnemonic::Adc => (Opcode::Iadc, base, operand),
            arm::Mnemonic::Sbc => (Opcode::Isbc, base, operand),
            _ => (Opcode::Isbc, operand, base),
        };
        let exception_return = self.exception_return(instruction, at);
        let write = instruction.s() && !exception_return;
        let value = self.carry_flags(builder, opcode, lhs, rhs, write);

        if exception_return {
            self.check_return_mode(builder, instruction, at);
            self.return_from_exception(builder, value, at);
            return;
        }

        self.write_register(builder, instruction.rd() as usize, value);
    }

    fn transfer_slot(&self, register: usize, user_bank: bool) -> Slot {
        if user_bank && self.mode.is_banked(register) {
            return self.banked_slot(Mode::User, register);
        }

        self.registers[register]
    }

    pub(super) fn transfer_block(
        &self,
        builder: &mut FunctionBuilder,
        start: Value,
        list: u16,
        load: bool,
        user_bank: bool,
        instruction: Instruction,
        at: CodeLocation,
    ) -> Option<Value> {
        let start = builder.align_down(start, 4);
        let mut target = None;

        for (index, register) in decoder::registers(list).enumerate() {
            let offset = builder.iconst(Type::I32, (index as u32 * 4).into());
            let address = builder.iadd(start, offset);

            if !load {
                let value = match register {
                    PC => self.register_value(builder, register, at, ARM_STORE_PC_OFFSET),
                    _ => builder.get_state(self.transfer_slot(register, user_bank)),
                };
                builder.store(4, address, value);
                self.leave_on_data_abort(builder, instruction, at);
                continue;
            }

            let value = builder.load(Type::I32, 4, address);
            self.leave_on_data_abort(builder, instruction, at);

            if register == PC {
                target = Some(value);
            } else {
                builder.set_state(self.transfer_slot(register, user_bank), value);
            }
        }

        target
    }

    pub(super) fn block_transfer(
        &mut self,
        builder: &mut FunctionBuilder,
        instruction: arm::Instruction,
        at: CodeLocation,
    ) {
        let rn = instruction.rn() as usize;
        let list = instruction.list();
        let load = instruction.mnemonic() == arm::Mnemonic::Ldm;

        assert!(
            rn != PC && list != 0,
            "unsupported block transfer encoding {:08X} at {:08X}",
            instruction.0,
            at.address
        );

        let restore = instruction.user() && load && list & (1 << PC) != 0;
        let user_bank = instruction.user() && !restore && at.mode.index().is_some();

        if restore {
            self.check_return_mode(builder, instruction, at);
        }

        let base = builder.get_state(self.registers[rn]);
        let size = builder.iconst(Type::I32, (list.count_ones() * 4).into());
        let updated = if instruction.up() {
            builder.iadd(base, size)
        } else {
            builder.isub(base, size)
        };

        let start = if instruction.up() { base } else { updated };
        let start = if instruction.pre() == instruction.up() {
            let word = builder.iconst(Type::I32, 4u32.into());
            builder.iadd(start, word)
        } else {
            start
        };
        let target = self.transfer_block(builder, start, list, load, user_bank, Instruction::Arm(instruction), at);

        if instruction.write() && (!load || decoder::base_written_back(list, rn)) {
            builder.set_state(self.registers[rn], updated);
        }

        match target {
            Some(target) if restore => self.return_from_exception(builder, target, at),
            Some(target) => self.branch_exchange(builder, target),
            None => {}
        }
    }

    pub(super) fn single_transfer(
        &self,
        builder: &mut FunctionBuilder,
        instruction: arm::Instruction,
        at: CodeLocation,
    ) {
        use arm::Mnemonic as M;

        let rd = instruction.rd() as usize;
        let rn = instruction.rn() as usize;
        let base = self.register_value(builder, rn, at, ARM_OPERAND_PC_OFFSET);

        let offset = match instruction.form() {
            arm::Form::MemImm => builder.iconst(Type::I32, instruction.off12().into()),
            arm::Form::HalfImm => builder.iconst(Type::I32, instruction.half_offset().into()),
            arm::Form::HalfReg => self.register_value(builder, instruction.rm() as usize, at, ARM_OPERAND_PC_OFFSET),
            arm::Form::MemReg => {
                let value = self.register_value(builder, instruction.rm() as usize, at, ARM_OPERAND_PC_OFFSET);
                let shift = Shift::decode_immediate(instruction.shift(), instruction.amount().into());

                self.shift_immediate(builder, value, shift).0
            }
            _ => self.unsupported(builder, &Instruction::Arm(instruction), at),
        };

        let updated = if instruction.up() {
            builder.iadd(base, offset)
        } else {
            builder.isub(base, offset)
        };
        let address = if instruction.pre() { updated } else { base };
        let (size, signed) = match instruction.mnemonic() {
            M::Ldrh | M::Strh => (2, false),
            M::Ldrsh => (2, true),
            M::Ldrsb => (1, true),
            _ if instruction.byte() => (1, false),
            _ => (4, false),
        };

        let loaded = if instruction.mnemonic() == M::Strd {
            let list = 0b11 << rd;
            self.transfer_block(builder, address, list, false, false, Instruction::Arm(instruction), at)
        } else if matches!(instruction.mnemonic(), M::Str | M::Strh) {
            let value = self.register_value(builder, rd, at, ARM_STORE_PC_OFFSET);
            self.store(builder, address, size, value, Instruction::Arm(instruction), at);

            None
        } else {
            Some(self.load(builder, address, size, signed, Instruction::Arm(instruction), at))
        };

        if !instruction.pre() || instruction.write() {
            builder.set_state(self.registers[rn], updated);
        }

        match loaded {
            Some(value) if rd == PC && instruction.mnemonic() == M::Ldr => self.branch_exchange(builder, value),
            Some(value) => self.write_register(builder, rd, value),
            None => {}
        }
    }

    pub(super) fn logical(&mut self, builder: &mut FunctionBuilder, instruction: arm::Instruction, at: CodeLocation) {
        let rd = instruction.rd() as usize;
        let rn = instruction.rn() as usize;

        assert!(
            rd != PC && rn != PC,
            "unsupported logical encoding {:08X} at {:08X}",
            instruction.0,
            at.address
        );

        let base = builder.get_state(self.registers[rn]);
        let (operand, carry) = self.operand(builder, instruction, at);

        let (opcode, operand) = match instruction.mnemonic() {
            arm::Mnemonic::And | arm::Mnemonic::Tst => (Opcode::Band, operand),
            arm::Mnemonic::Bic => (Opcode::Band, builder.bnot(operand)),
            arm::Mnemonic::Eor | arm::Mnemonic::Teq => (Opcode::Bxor, operand),
            arm::Mnemonic::Orr => (Opcode::Bor, operand),
            mnemonic => unreachable!("{mnemonic:?} is not a logical operation"),
        };
        let value = if instruction.s() {
            self.logical_flags(builder, opcode, base, operand, carry)
        } else {
            builder.binary(opcode, base, operand)
        };

        if !matches!(instruction.mnemonic(), arm::Mnemonic::Tst | arm::Mnemonic::Teq) {
            builder.set_state(self.registers[rd], value);
        }
    }

    pub(super) fn mov(&mut self, builder: &mut FunctionBuilder, instruction: arm::Instruction, at: CodeLocation) {
        let (operand, carry) = self.operand(builder, instruction, at);
        let value = if instruction.mnemonic() == arm::Mnemonic::Mvn {
            builder.bnot(operand)
        } else {
            operand
        };

        if self.exception_return(instruction, at) {
            self.check_return_mode(builder, instruction, at);
            self.return_from_exception(builder, value, at);
            return;
        }

        if instruction.s() {
            self.set_nz(builder, value, carry);
        }

        self.write_register(builder, instruction.rd() as usize, value);
    }

    fn multiply(&mut self, builder: &mut FunctionBuilder, instruction: arm::Instruction) {
        use arm::Mnemonic as M;

        let rm = builder.get_state(self.registers[instruction.rm() as usize]);
        let rs = builder.get_state(self.registers[instruction.rs() as usize]);

        match instruction.mnemonic() {
            M::Smulbb => {
                let rm = builder.sign_extend_inreg(rm, 16);
                let rs = builder.sign_extend_inreg(rs, 16);
                let product = builder.imul(rm, rs);
                builder.set_state(self.registers[instruction.dest() as usize], product);
            }
            M::Multiply => {
                let product = builder.imul(rm, rs);
                let result = if instruction.a() {
                    let accumulator = builder.get_state(self.registers[instruction.acc() as usize]);
                    builder.iadd(product, accumulator)
                } else {
                    product
                };

                builder.set_state(self.registers[instruction.dest() as usize], result);

                if instruction.s() {
                    self.set_nz(builder, result, None);
                }
            }
            M::Umull | M::Smull | M::Umlal | M::Smlal => self.multiply_long(builder, instruction, rm, rs),
            mnemonic => unreachable!("{mnemonic:?} is not a multiply"),
        }
    }

    fn multiply_long(&mut self, builder: &mut FunctionBuilder, instruction: arm::Instruction, rm: Value, rs: Value) {
        use arm::Mnemonic as M;

        let signed = matches!(instruction.mnemonic(), M::Smull | M::Smlal);
        let accumulate = matches!(instruction.mnemonic(), M::Umlal | M::Smlal);
        let (wide_rm, wide_rs) = if signed {
            (builder.sext(Type::I64, rm), builder.sext(Type::I64, rs))
        } else {
            (builder.zext(Type::I64, rm), builder.zext(Type::I64, rs))
        };
        let product = builder.imul(wide_rm, wide_rs);
        let word = builder.iconst(Type::I64, u32::BITS.into());
        let result = if accumulate {
            let high = builder.get_state(self.registers[instruction.hi() as usize]);
            let low = builder.get_state(self.registers[instruction.lo() as usize]);
            let high = builder.zext(Type::I64, high);
            let low = builder.zext(Type::I64, low);
            let high = builder.shl(high, word);
            let accumulator = builder.bor(high, low);
            builder.iadd(product, accumulator)
        } else {
            product
        };
        let low = builder.trunc(Type::I32, result);
        let high = builder.lshr(result, word);
        let high = builder.trunc(Type::I32, high);

        builder.set_state(self.registers[instruction.lo() as usize], low);
        builder.set_state(self.registers[instruction.hi() as usize], high);

        if instruction.s() {
            self.set_nz(builder, result, None);
        }
    }

    fn psr_slot(&self, instruction: arm::Instruction, at: CodeLocation) -> Option<Slot> {
        if instruction.psr() == 0 {
            return Some(self.cpsr);
        }

        at.mode.index().map(|bank| self.spsr[bank])
    }

    fn mrs(&self, builder: &mut FunctionBuilder, instruction: arm::Instruction, at: CodeLocation) {
        let rd = instruction.rd() as usize;

        match self.psr_slot(instruction, at) {
            Some(slot) if rd != PC => {
                let psr = builder.get_state(slot);
                builder.set_state(self.registers[rd], psr);
            }
            _ => self.leave(builder, Instruction::Arm(instruction), at, Exit::Unsupported),
        }
    }

    fn merge_psr(builder: &mut FunctionBuilder, psr: Value, value: Value, fields: u32) -> Value {
        let keep = builder.iconst(Type::I32, (!fields).into());
        let take = builder.iconst(Type::I32, fields.into());
        let kept = builder.band(psr, keep);
        let taken = builder.band(value, take);

        builder.bor(kept, taken)
    }

    fn msr(&mut self, builder: &mut FunctionBuilder, instruction: arm::Instruction, at: CodeLocation) {
        let value = match instruction.form() {
            arm::Form::PsrImm => builder.iconst(Type::I32, instruction.imm().into()),
            arm::Form::PsrReg => {
                let rm = instruction.rm() as usize;

                assert_ne!(rm, PC, "MSR from PC at {:08X}", at.address);

                builder.get_state(self.registers[rm])
            }
            form => unreachable!("{form:?} is not an MSR operand"),
        };
        let next = CodeLocation {
            address: at.address.wrapping_add(4),
            ..at
        };
        let flags = if instruction.flags() { CONDITION_FLAGS } else { 0 };

        if instruction.psr() != 0 {
            let Some(bank) = at.mode.index() else {
                self.leave(builder, Instruction::Arm(instruction), at, Exit::Unsupported);
                return;
            };

            let control = if instruction.control() { SPSR_CONTROL } else { 0 };
            let spsr = builder.get_state(self.spsr[bank]);
            let spsr = Self::merge_psr(builder, spsr, value, flags | control);
            builder.set_state(self.spsr[bank], spsr);
            builder.jump(next);

            return;
        }

        let control = instruction.control() && at.mode != Mode::User;
        let fields = if control { flags | CPSR_CONTROL } else { flags };
        let cpsr = builder.get_state(self.cpsr);
        let cpsr = Self::merge_psr(builder, cpsr, value, fields);

        if !control {
            builder.set_state(self.cpsr, cpsr);
            builder.jump(next);
            return;
        }

        if let Some(constant) = builder.const_value(value) {
            let bits = constant as u32 & Psr::MODE_MASK;

            assert!(
                Mode::is_valid(bits),
                "MSR to invalid mode {bits:02X} at {:08X}",
                at.address
            );

            let mode = Mode::from_raw(bits as u8);
            self.switch_mode(builder, at.mode, mode);
            builder.set_state(self.cpsr, cpsr);

            let target = builder.iconst(Type::I32, next.address.into());
            self.leave_on_unmasked_irq(builder, target);
            builder.jump(CodeLocation { mode, ..next });
            return;
        }

        let mask = builder.iconst(Type::I32, Psr::MODE_MASK.into());
        let mode = builder.band(cpsr, mask);
        let unsupported = Self::unsupported_mode(builder, mode);
        self.leave_if(
            builder,
            unsupported,
            Instruction::Arm(instruction),
            at,
            Exit::Unsupported,
        );

        self.enter_mode(builder, at.mode, mode);
        builder.set_state(self.cpsr, cpsr);

        let target = builder.iconst(Type::I32, next.address.into());
        self.leave_on_unmasked_irq(builder, target);
        self.jump_to(builder, target, mode);
    }

    pub(super) fn condition(&self, builder: &mut FunctionBuilder, condition: ArmCondition) -> Value {
        let cpsr = builder.get_state(self.cpsr);
        let predicate = match condition.test {
            ConditionTest::Equal => builder.test_bits(cpsr, Psr::ZERO_MASK.into()),
            ConditionTest::CarrySet => builder.test_bits(cpsr, Psr::CARRY_MASK.into()),
            ConditionTest::Negative => builder.test_bits(cpsr, Psr::NEGATIVE_MASK.into()),
            ConditionTest::Overflow => builder.test_bits(cpsr, Psr::OVERFLOW_MASK.into()),
            ConditionTest::Higher => {
                let carry = builder.test_bits(cpsr, Psr::CARRY_MASK.into());
                let zero = builder.test_bits(cpsr, Psr::ZERO_MASK.into());
                let nonzero = builder.not(zero);
                builder.band(carry, nonzero)
            }
            ConditionTest::GreaterEqual | ConditionTest::Greater => {
                let negative = builder.test_bits(cpsr, Psr::NEGATIVE_MASK.into());
                let overflow = builder.test_bits(cpsr, Psr::OVERFLOW_MASK.into());
                let signed = builder.icmp(Condition::Eq, negative, overflow);

                if condition.test == ConditionTest::GreaterEqual {
                    signed
                } else {
                    let zero = builder.test_bits(cpsr, Psr::ZERO_MASK.into());
                    let nonzero = builder.not(zero);
                    builder.band(signed, nonzero)
                }
            }
            ConditionTest::Always => builder.bconst(true),
        };

        if condition.inverted {
            builder.not(predicate)
        } else {
            predicate
        }
    }

    pub(super) fn branch(&self, builder: &mut FunctionBuilder, instruction: arm::Instruction, at: CodeLocation) {
        if instruction.mnemonic() == arm::Mnemonic::Bx {
            let rm = instruction.rm() as usize;

            assert_ne!(rm, PC, "BX PC at {:08X}", at.address);

            let target = builder.get_state(self.registers[rm]);
            self.branch_exchange(builder, target);

            return;
        }

        if instruction.link() {
            let link = builder.iconst(Type::I32, at.return_address().into());
            builder.set_state(self.registers[LR], link);
        }

        let address = at.pc().wrapping_add_signed(instruction.offset() as i32);

        builder.jump(CodeLocation {
            address,
            thumb: false,
            mode: at.mode,
        });
    }
}
