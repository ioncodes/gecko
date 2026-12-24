use jit_gir::{FunctionBuilder, Opcode, Type, Value};

use super::arm::ArmCondition;
use super::shift::ShiftKind;
use super::{CodeLocation, Instruction, LR, PC, SP, StarletFrontend};
use crate::hollywood::starlet::arm::decoder::{base_written_back, thumb};
use crate::hollywood::starlet::arm::semihosting::THUMB_SEMIHOSTING;
use crate::hollywood::starlet::arm::shift::Shift;

const THUMB_OPERAND_PC_OFFSET: u32 = 4;

impl StarletFrontend {
    pub(super) fn thumb(&mut self, builder: &mut FunctionBuilder, instruction: thumb::Instruction, at: CodeLocation) {
        use thumb::{Form as F, Mnemonic as M};

        match (instruction.mnemonic(), instruction.form()) {
            (M::Lsl | M::Lsr | M::Asr, F::ShiftImm) => self.thumb_shift_immediate(builder, instruction),
            (M::Lsl | M::Lsr | M::Asr | M::Ror, F::Reg) => self.thumb_shift_register(builder, instruction),
            (M::And | M::Eor | M::Orr | M::Bic | M::Mvn | M::Tst, F::Reg) => self.thumb_logical(builder, instruction),
            (M::Adc | M::Sbc, F::Reg) => {
                let rd = instruction.rd() as usize;
                let lhs = builder.get_state(self.registers[rd]);
                let rhs = builder.get_state(self.registers[instruction.rs() as usize]);
                let opcode = if instruction.mnemonic() == M::Sbc {
                    Opcode::Isbc
                } else {
                    Opcode::Iadc
                };
                let value = self.carry_flags(builder, opcode, lhs, rhs, true);
                builder.set_state(self.registers[rd], value);
            }
            (M::Mul, F::Reg) => {
                let rd = instruction.rd() as usize;
                let lhs = builder.get_state(self.registers[rd]);
                let rhs = builder.get_state(self.registers[instruction.rs() as usize]);
                let value = builder.imul(lhs, rhs);
                self.set_nz(builder, value, None);
                builder.set_state(self.registers[rd], value);
            }
            (M::Add | M::Sub | M::Cmp | M::Cmn | M::Neg, F::Imm8 | F::Imm3 | F::Reg3 | F::Reg) => {
                self.thumb_arithmetic(builder, instruction)
            }
            (M::Add | M::Cmp, F::High) => self.thumb_high_arithmetic(builder, instruction, at),
            (M::Add | M::Sub, F::Pc | F::Sp | F::SpAdjust) => self.thumb_address(builder, instruction, at),
            (M::Mov, F::Imm8) => {
                let value = builder.iconst(Type::I32, instruction.imm8().into());
                self.set_nz(builder, value, None);
                builder.set_state(self.registers[instruction.dest8() as usize], value);
            }
            (M::Mov, F::High) => {
                let source = instruction.high_src() as usize;
                let value = self.register_value(builder, source, at, THUMB_OPERAND_PC_OFFSET);
                self.thumb_write(builder, instruction.high_dest() as usize, value);
            }
            (M::Ldr | M::Str | M::Ldrb | M::Strb | M::Ldrh | M::Strh | M::Ldrsb | M::Ldrsh, _) => {
                self.thumb_transfer(builder, instruction, at)
            }
            (M::Push | M::Pop | M::Stmia | M::Ldmia, _) => self.thumb_block_transfer(builder, instruction, at),
            (M::B, _) => self.thumb_branch(builder, instruction, at),
            (M::Blh, _) => {
                let address = at.pc().wrapping_add_signed(instruction.prefix() as i32);
                let link = builder.iconst(Type::I32, address.into());
                builder.set_state(self.registers[LR], link);
            }
            (M::Bll, _) | (M::Blx, F::Imm) => self.thumb_long_branch(builder, instruction, at),
            (M::Bx | M::Blx, _) => {
                let source = instruction.high_src() as usize;
                let target = self.register_value(builder, source, at, THUMB_OPERAND_PC_OFFSET);

                if instruction.mnemonic() == M::Blx {
                    let link = builder.iconst(Type::I32, at.return_address().into());
                    builder.set_state(self.registers[LR], link);
                }

                self.branch_exchange(builder, target);
            }
            (M::Swi, _) => {
                let semihosting = instruction.comment() == THUMB_SEMIHOSTING;
                self.software_interrupt(builder, Instruction::Thumb(instruction), semihosting, at);
            }
            _ => self.unsupported(builder, &Instruction::Thumb(instruction), at),
        }
    }

    fn thumb_write(&self, builder: &mut FunctionBuilder, register: usize, value: Value) {
        if register != PC {
            builder.set_state(self.registers[register], value);
            return;
        }

        let thumb = builder.iconst(Type::I32, 1);
        let target = builder.bor(value, thumb);
        self.indirect_jump(builder, target);
    }

    fn thumb_shift_immediate(&mut self, builder: &mut FunctionBuilder, instruction: thumb::Instruction) {
        let value = builder.get_state(self.registers[instruction.rs() as usize]);
        let amount: u32 = instruction.shift_imm().into();
        let extended = if amount == 0 { u32::BITS } else { amount };
        let shift = match instruction.mnemonic() {
            thumb::Mnemonic::Lsl => Shift::Lsl(amount),
            thumb::Mnemonic::Lsr => Shift::Lsr(extended),
            thumb::Mnemonic::Asr => Shift::Asr(extended),
            mnemonic => unreachable!("{mnemonic:?} is not an immediate shift"),
        };
        let (value, carry) = self.shift_immediate(builder, value, shift);

        self.set_nz(builder, value, carry);
        builder.set_state(self.registers[instruction.rd() as usize], value);
    }

    fn thumb_shift_register(&mut self, builder: &mut FunctionBuilder, instruction: thumb::Instruction) {
        let rd = instruction.rd() as usize;
        let value = builder.get_state(self.registers[rd]);
        let amount = builder.get_state(self.registers[instruction.rs() as usize]);
        let kind = match instruction.mnemonic() {
            thumb::Mnemonic::Lsl => ShiftKind::Lsl,
            thumb::Mnemonic::Lsr => ShiftKind::Lsr,
            thumb::Mnemonic::Asr => ShiftKind::Asr,
            thumb::Mnemonic::Ror => ShiftKind::Ror,
            mnemonic => unreachable!("{mnemonic:?} is not a register shift"),
        };
        let (value, carry) = self.shift_register(builder, value, amount, kind);

        self.set_nz(builder, value, Some(carry));
        builder.set_state(self.registers[rd], value);
    }

    fn thumb_logical(&mut self, builder: &mut FunctionBuilder, instruction: thumb::Instruction) {
        use thumb::Mnemonic as M;

        let rd = instruction.rd() as usize;
        let base = builder.get_state(self.registers[rd]);
        let operand = builder.get_state(self.registers[instruction.rs() as usize]);
        let (opcode, operand) = match instruction.mnemonic() {
            M::And | M::Tst => (Opcode::Band, operand),
            M::Eor => (Opcode::Bxor, operand),
            M::Orr => (Opcode::Bor, operand),
            M::Bic => (Opcode::Band, builder.bnot(operand)),
            M::Mvn => {
                let value = builder.bnot(operand);
                self.set_nz(builder, value, None);
                builder.set_state(self.registers[rd], value);
                return;
            }
            mnemonic => unreachable!("{mnemonic:?} is not a logical operation"),
        };
        let value = self.logical_flags(builder, opcode, base, operand, None);

        if instruction.mnemonic() != M::Tst {
            builder.set_state(self.registers[rd], value);
        }
    }

    fn thumb_arithmetic(&mut self, builder: &mut FunctionBuilder, instruction: thumb::Instruction) {
        use thumb::{Form as F, Mnemonic as M};

        let (rd, base, operand) = match instruction.form() {
            F::Imm8 => {
                let rd = instruction.dest8() as usize;
                let base = builder.get_state(self.registers[rd]);
                (rd, base, builder.iconst(Type::I32, instruction.imm8().into()))
            }
            F::Imm3 => {
                let base = builder.get_state(self.registers[instruction.rs() as usize]);
                let operand = builder.iconst(Type::I32, instruction.imm3().into());
                (instruction.rd() as usize, base, operand)
            }
            F::Reg3 => {
                let base = builder.get_state(self.registers[instruction.rs() as usize]);
                let operand = builder.get_state(self.registers[instruction.rn() as usize]);
                (instruction.rd() as usize, base, operand)
            }
            _ => {
                let rd = instruction.rd() as usize;
                let base = if instruction.mnemonic() == M::Neg {
                    builder.iconst(Type::I32, 0)
                } else {
                    builder.get_state(self.registers[rd])
                };
                let operand = builder.get_state(self.registers[instruction.rs() as usize]);
                (rd, base, operand)
            }
        };
        let add = matches!(instruction.mnemonic(), M::Add | M::Cmn);
        let value = self.arithmetic_flags(builder, base, operand, add);

        if !matches!(instruction.mnemonic(), M::Cmp | M::Cmn) {
            builder.set_state(self.registers[rd], value);
        }
    }

    fn thumb_high_arithmetic(
        &mut self,
        builder: &mut FunctionBuilder,
        instruction: thumb::Instruction,
        at: CodeLocation,
    ) {
        let rd = instruction.high_dest() as usize;
        let source = instruction.high_src() as usize;
        let base = self.register_value(builder, rd, at, THUMB_OPERAND_PC_OFFSET);
        let operand = self.register_value(builder, source, at, THUMB_OPERAND_PC_OFFSET);

        if instruction.mnemonic() == thumb::Mnemonic::Cmp {
            self.arithmetic_flags(builder, base, operand, false);
        } else {
            let value = builder.iadd(base, operand);
            self.thumb_write(builder, rd, value);
        }
    }

    fn thumb_address(&self, builder: &mut FunctionBuilder, instruction: thumb::Instruction, at: CodeLocation) {
        let (rd, base, offset) = match instruction.form() {
            thumb::Form::Pc => (
                instruction.dest8() as usize,
                builder.iconst(Type::I32, at.aligned_pc().into()),
                instruction.scaled_offset(),
            ),
            thumb::Form::Sp => (
                instruction.dest8() as usize,
                builder.get_state(self.registers[SP]),
                instruction.scaled_offset(),
            ),
            _ => (SP, builder.get_state(self.registers[SP]), instruction.stack_offset()),
        };
        let offset = builder.iconst(Type::I32, offset.into());
        let value = if instruction.mnemonic() == thumb::Mnemonic::Sub {
            builder.isub(base, offset)
        } else {
            builder.iadd(base, offset)
        };

        builder.set_state(self.registers[rd], value);
    }

    fn thumb_transfer(&self, builder: &mut FunctionBuilder, instruction: thumb::Instruction, at: CodeLocation) {
        use thumb::{Form as F, Mnemonic as M};

        let (size, signed) = match instruction.mnemonic() {
            M::Ldrb | M::Strb => (1, false),
            M::Ldrsb => (1, true),
            M::Ldrh | M::Strh => (2, false),
            M::Ldrsh => (2, true),
            _ => (4, false),
        };
        let (rd, base, offset) = match instruction.form() {
            F::Literal => (
                instruction.dest8(),
                builder.iconst(Type::I32, at.aligned_pc().into()),
                builder.iconst(Type::I32, instruction.scaled_offset().into()),
            ),
            F::Sp => (
                instruction.dest8(),
                builder.get_state(self.registers[SP]),
                builder.iconst(Type::I32, instruction.scaled_offset().into()),
            ),
            F::RegOffset => (
                instruction.rd(),
                builder.get_state(self.registers[instruction.rb() as usize]),
                builder.get_state(self.registers[instruction.ro() as usize]),
            ),
            F::WordImm | F::ByteImm | F::HalfImm => (
                instruction.rd(),
                builder.get_state(self.registers[instruction.rb() as usize]),
                builder.iconst(Type::I32, (u32::from(instruction.off5()) * size).into()),
            ),
            _ => self.unsupported(builder, &Instruction::Thumb(instruction), at),
        };
        let rd = rd as usize;
        let address = builder.iadd(base, offset);

        if matches!(instruction.mnemonic(), M::Str | M::Strb | M::Strh) {
            let value = builder.get_state(self.registers[rd]);
            self.store(builder, address, size, value, Instruction::Thumb(instruction), at);
        } else {
            let value = self.load(builder, address, size, signed, Instruction::Thumb(instruction), at);
            builder.set_state(self.registers[rd], value);
        }
    }

    fn thumb_block_transfer(&self, builder: &mut FunctionBuilder, instruction: thumb::Instruction, at: CodeLocation) {
        use thumb::Mnemonic as M;

        let mnemonic = instruction.mnemonic();
        let load = matches!(mnemonic, M::Pop | M::Ldmia);
        let rn = if matches!(mnemonic, M::Push | M::Pop) {
            SP
        } else {
            instruction.base() as usize
        };
        let list = instruction.rlist();

        assert_ne!(list, 0, "empty Thumb register list at {:08X}", at.address);

        let base = builder.get_state(self.registers[rn]);
        let size = builder.iconst(Type::I32, (list.count_ones() * 4).into());
        let (start, updated) = if mnemonic == M::Push {
            let start = builder.isub(base, size);
            (start, start)
        } else {
            (base, builder.iadd(base, size))
        };
        let target = self.transfer_block(builder, start, list, load, false, Instruction::Thumb(instruction), at);

        if !load || base_written_back(list, rn) {
            builder.set_state(self.registers[rn], updated);
        }

        if let Some(target) = target {
            self.branch_exchange(builder, target);
        }
    }

    fn thumb_branch(&self, builder: &mut FunctionBuilder, instruction: thumb::Instruction, at: CodeLocation) {
        let pc = at.pc();

        if instruction.form() != thumb::Form::Cond {
            let address = pc.wrapping_add_signed(instruction.offset() as i32);
            builder.jump(CodeLocation { address, ..at });
            return;
        }

        let taken = CodeLocation {
            address: pc.wrapping_add_signed(instruction.cond_offset() as i32),
            ..at
        };
        let next = CodeLocation {
            address: at.address.wrapping_add(2),
            ..at
        };
        let condition = self.condition(builder, ArmCondition::decode(instruction.cond()));

        builder.branch(condition, taken, next);
    }

    fn thumb_long_branch(&self, builder: &mut FunctionBuilder, instruction: thumb::Instruction, at: CodeLocation) {
        let base = builder.get_state(self.registers[LR]);
        let offset = builder.iconst(Type::I32, instruction.suffix().into());
        let target = builder.iadd(base, offset);
        let target = if instruction.mnemonic() == thumb::Mnemonic::Blx {
            builder.align_down(target, 4)
        } else {
            let thumb = builder.iconst(Type::I32, 1);
            builder.bor(target, thumb)
        };
        let link = builder.iconst(Type::I32, at.return_address().into());

        builder.set_state(self.registers[LR], link);
        self.indirect_jump(builder, target);
    }
}
