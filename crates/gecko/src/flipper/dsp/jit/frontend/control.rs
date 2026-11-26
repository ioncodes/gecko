use jit_gir::{Condition, FunctionBuilder, Type, Value};

use crate::flipper::dsp::instruction::opcode;
use crate::system::SystemId;

use super::{CALL_STACK, DATA_STACK, Decoded, DspFrontend, HALTED, LOOP_ADDRESS_STACK, LOOP_COUNTER_STACK, WORD_MASK};

impl<const SYSTEM: SystemId> DspFrontend<SYSTEM> {
    pub(super) fn control(&mut self, builder: &mut FunctionBuilder, decoded: &Decoded, natural: u16) {
        let instruction = decoded.instruction;
        let operation = instruction.opcode();
        let fallthrough = builder.iconst(Type::I32, natural as u64);

        let (next, targets) = match operation {
            opcode::JCC => {
                let target = instruction.imm16();
                let taken = self.condition(builder, instruction.cond());
                let address = builder.iconst(Type::I32, target as u64);
                (builder.select(taken, address, fallthrough), vec![target, natural])
            }
            opcode::CALLCC => {
                let target = instruction.imm16();
                let taken = self.condition(builder, instruction.cond());
                self.push_if(builder, taken, CALL_STACK, fallthrough);
                let address = builder.iconst(Type::I32, target as u64);
                (builder.select(taken, address, fallthrough), vec![target, natural])
            }
            opcode::RETCC => {
                let taken = self.condition(builder, instruction.cond());
                let address = self.pop_if(builder, taken, CALL_STACK);
                (builder.select(taken, address, fallthrough), vec![natural])
            }
            opcode::RTICC => {
                let taken = self.condition(builder, instruction.cond());
                let restored = self.pop_if(builder, taken, DATA_STACK);
                let status = builder.get_state(self.registers.status);
                let status = builder.select(taken, restored, status);
                builder.set_state(self.registers.status, status);
                let address = self.pop_if(builder, taken, CALL_STACK);
                (builder.select(taken, address, fallthrough), vec![natural])
            }
            opcode::JRCC | opcode::CALLRCC => {
                let taken = self.condition(builder, instruction.cond());

                if operation == opcode::CALLRCC {
                    self.push_if(builder, taken, CALL_STACK, fallthrough);
                }

                let address = self.read_register(builder, instruction.reg3());
                (builder.select(taken, address, fallthrough), vec![natural])
            }
            opcode::IFCC => {
                let taken = self.condition(builder, instruction.cond());
                let skipped = natural.wrapping_add(decoded.skipped);
                let skip = builder.iconst(Type::I32, skipped as u64);
                (builder.select(taken, fallthrough, skip), vec![natural, skipped])
            }
            opcode::HALT => {
                let control_status = builder.get_state(self.registers.control_status);
                let halted = builder.iconst(Type::I32, HALTED);
                let control_status = builder.bor(control_status, halted);
                builder.set_state(self.registers.control_status, control_status);
                (fallthrough, Vec::new())
            }
            opcode::LOOP_REG | opcode::LOOPI | opcode::BLOOP | opcode::BLOOPI => {
                let counter = match operation {
                    opcode::LOOP_REG | opcode::BLOOP => self.read_register(builder, instruction.r5()),
                    _ => builder.iconst(Type::I32, instruction.imm8() as u64),
                };
                let last = match operation {
                    opcode::LOOP_REG | opcode::LOOPI => natural,
                    _ => instruction.imm16(),
                };
                let after = last.wrapping_add(1);
                let zero = builder.iconst(Type::I32, 0);
                let looping = builder.icmp(Condition::Ne, counter, zero);
                let end = builder.iconst(Type::I32, after as u64);

                self.push_if(builder, looping, CALL_STACK, fallthrough);
                self.push_if(builder, looping, LOOP_ADDRESS_STACK, end);
                self.push_if(builder, looping, LOOP_COUNTER_STACK, counter);

                (builder.select(looping, fallthrough, end), vec![natural, after])
            }
            _ => unreachable!("DSP control operation {operation}"),
        };

        if operation == opcode::HALT {
            let at_end = self.at_loop_end(builder, next);
            let next = self.loop_tail(builder, next, at_end);
            builder.set_state(self.registers.pc, next);
            builder.exit();
            return;
        }

        self.dispatch(builder, next, &targets);
    }

    fn at_loop_end(&self, builder: &mut FunctionBuilder, next: Value) -> Value {
        let zero = builder.iconst(Type::I32, 0);
        let depth = builder.get_state(self.registers.stack_pointers[LOOP_ADDRESS_STACK]);
        let active = builder.icmp(Condition::Ne, depth, zero);
        let end = self.stack_top(builder, LOOP_ADDRESS_STACK);
        let reached = builder.icmp(Condition::Eq, next, end);
        builder.band(active, reached)
    }

    fn loop_tail(&self, builder: &mut FunctionBuilder, next: Value, at_end: Value) -> Value {
        let zero = builder.iconst(Type::I32, 0);
        let one = builder.iconst(Type::I32, 1);
        let counter_pointer = builder.get_state(self.registers.stack_pointers[LOOP_COUNTER_STACK]);
        let counter_address = self.stack_address(builder, LOOP_COUNTER_STACK, counter_pointer);
        let counter = builder.load_host(Type::I32, 2, counter_address);
        let decremented = builder.isub(counter, one);
        let word = builder.iconst(Type::I32, WORD_MASK);
        let decremented = builder.band(decremented, word);
        let remaining = builder.icmp(Condition::Ne, decremented, zero);
        let repeat = builder.band(at_end, remaining);
        let exhausted = builder.not(remaining);
        let finish = builder.band(at_end, exhausted);

        let counter = builder.select(repeat, decremented, counter);
        builder.store_host(2, counter_address, counter);

        let start = self.stack_top(builder, CALL_STACK);
        let next = builder.select(repeat, start, next);

        for stack in [CALL_STACK, LOOP_ADDRESS_STACK, LOOP_COUNTER_STACK] {
            self.pop_if(builder, finish, stack);
        }

        next
    }

    pub(super) fn dispatch(&mut self, builder: &mut FunctionBuilder, next: Value, targets: &[u16]) {
        let at_end = self.at_loop_end(builder, next);

        if self.exit_request.is_none()
            && let Some(target) = builder.const_value(next)
        {
            let ordinary = builder.not(at_end);
            builder.jump_if(ordinary, target);
        }

        let next = self.loop_tail(builder, next, at_end);

        if let Some(request) = self.exit_request.take() {
            builder.set_state(self.registers.pc, next);
            builder.exit_if(request);
        }

        let mut linked = Vec::with_capacity(targets.len() + 1);

        for &target in targets.iter().chain([&self.entry]) {
            if linked.contains(&target) {
                continue;
            }

            linked.push(target);

            let address = builder.iconst(Type::I32, target as u64);
            let matches = builder.icmp(Condition::Eq, next, address);
            builder.jump_if(matches, target as u64);
        }

        builder.jump_indirect(next);
    }
}
