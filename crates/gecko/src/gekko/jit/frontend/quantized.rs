use std::cell::RefCell;

use jit_gir::{Condition, FunctionBuilder, GuestMem, Opcode, Type};

use crate::gekko::Gekko;
use crate::gekko::instruction::{Instruction, opcode};
use crate::gekko::interpreter::psq::{DEQUANT_TABLE, QUANT_TABLE, quant_element_size};
use crate::gekko::jit::block;
use crate::system::{System, SystemId};

use super::{CodeLocation, GekkoFrontend};

pub(super) const SPECIALIZATION_FLAG: u64 = 1;
pub(super) const SPECIALIZATION_SHIFT: u32 = 32;
const GQR_FIRST: u32 = 912;
const GQR_COUNT: usize = 8;
const PAIR_COUNT: usize = GQR_COUNT * 2;
const FIELDS_MASK: u32 = 0x3F07;
const LOAD_FIELDS_SHIFT: u32 = 16;
const FORMAT_MASK: u16 = 7;
const SCALE_SHIFT: u32 = 8;
const SCALE_MASK: u16 = 63;
const ID_BITS: u32 = 8;
const ID_MASK: u64 = 0xFF;
const MAX_PAIRS: usize = 4;

pub(super) fn is_quantized(operation: usize) -> bool {
    matches!(
        operation,
        opcode::PSQ_L
            | opcode::PSQ_LU
            | opcode::PSQ_LX
            | opcode::PSQ_LUX
            | opcode::PSQ_ST
            | opcode::PSQ_STU
            | opcode::PSQ_STX
            | opcode::PSQ_STUX
    )
}

pub(super) fn writes_gqr(instruction: Instruction) -> bool {
    instruction.opcode() == opcode::MTSPR
        && (GQR_FIRST..GQR_FIRST + GQR_COUNT as u32).contains(&instruction.spr_swapped())
}

fn is_load(operation: usize) -> bool {
    matches!(
        operation,
        opcode::PSQ_L | opcode::PSQ_LU | opcode::PSQ_LX | opcode::PSQ_LUX
    )
}

fn pair(instruction: Instruction) -> usize {
    let index = if instruction.primary_opcode() == 4 {
        instruction.psq_ix()
    } else {
        instruction.psq_i()
    };

    index as usize * 2 + !is_load(instruction.opcode()) as usize
}

#[derive(Default)]
pub struct GqrTables {
    values: [Vec<u16>; PAIR_COUNT],
    last: Option<[u32; GQR_COUNT]>,
}

impl GqrTables {
    fn refresh(&mut self, gekko: &mut Gekko) {
        let gqrs: [u32; GQR_COUNT] = std::array::from_fn(|index| gekko.spr.read_gqr(index as u8));

        if self.last == Some(gqrs) {
            return;
        }

        let mut load_ids = 0;
        let mut store_ids = 0;

        for (index, gqr) in gqrs.into_iter().enumerate() {
            let shift = index as u32 * ID_BITS;
            load_ids |= self.id(index * 2, ((gqr >> LOAD_FIELDS_SHIFT) & FIELDS_MASK) as u16) << shift;
            store_ids |= self.id(index * 2 + 1, (gqr & FIELDS_MASK) as u16) << shift;
        }

        gekko.gqr_load_ids = load_ids;
        gekko.gqr_store_ids = store_ids;
        self.last = Some(gqrs);
    }

    fn id(&mut self, pair: usize, fields: u16) -> u64 {
        let values = &mut self.values[pair];

        if let Some(id) = values.iter().position(|known| *known == fields) {
            return id as u64;
        }

        assert!(
            values.len() <= ID_MASK as usize,
            "more than {} quantization formats for GQR pair {pair}",
            ID_MASK + 1
        );

        values.push(fields);
        (values.len() - 1) as u64
    }
}

pub(super) extern "C" fn refresh_gqr_ids<const SYSTEM: SystemId>(system: &mut System<SYSTEM>, tables: u64) {
    let tables = unsafe { &*(tables as usize as *const RefCell<GqrTables>) };
    tables.borrow_mut().refresh(&mut system.gekko);
}

impl<const SYSTEM: SystemId> GekkoFrontend<SYSTEM> {
    pub fn refresh_gqr_ids(&self, gekko: &mut Gekko) {
        self.gqr_tables.borrow_mut().refresh(gekko);
    }

    pub fn forget_gqr_ids(&self) {
        self.gqr_tables.borrow_mut().last = None;
    }

    pub(super) fn prepare_quantized(&self, memory: &dyn GuestMem, instruction: Instruction, at: CodeLocation) {
        if self.specialized && at.pc == self.block.start_pc {
            self.scan_pairs(memory, at.pc);
        }

        if !is_quantized(instruction.opcode()) {
            return;
        }

        let known = self.specialized && self.pairs.borrow().contains(&pair(instruction));
        self.dispatch_pending.set(!known);

        if !known {
            self.scan_pairs(memory, at.pc);
        }
    }

    pub(super) fn dispatches(&self, instruction: Instruction) -> bool {
        is_quantized(instruction.opcode()) && self.dispatch_pending.get()
    }

    fn scan_pairs(&self, memory: &dyn GuestMem, pc: u32) {
        let mut pairs = self.pairs.borrow_mut();

        pairs.clear();

        for index in 0..block::MAX_BLOCK_INSTRS {
            let pc = pc.wrapping_add(index as u32 * 4);
            let mut bytes = [0; 4];

            if !memory.read(pc as u64, &mut bytes) {
                break;
            }

            let instruction = Instruction(u32::from_be_bytes(bytes));

            if is_quantized(instruction.opcode()) && !pairs.contains(&pair(instruction)) {
                if pairs.len() == MAX_PAIRS {
                    break;
                }

                pairs.push(pair(instruction));
            }

            if block::classify_terminator(instruction).is_some() || writes_gqr(instruction) {
                break;
            }
        }
    }

    pub(super) fn quantized_dispatch(&self, builder: &mut FunctionBuilder, pc: u32) {
        let mut target = builder.iconst(Type::I64, pc as u64 | SPECIALIZATION_FLAG);

        for (position, &pair) in self.pairs.borrow().iter().enumerate() {
            let slot = if pair % 2 == 0 {
                self.registers.gqr_load_ids
            } else {
                self.registers.gqr_store_ids
            };
            let ids = builder.get_state(slot);
            let shift = builder.iconst(Type::I64, (pair as u32 / 2 * ID_BITS) as u64);
            let id = builder.lshr(ids, shift);
            let mask = builder.iconst(Type::I64, ID_MASK);
            let id = builder.band(id, mask);
            let shift = builder.iconst(Type::I64, (SPECIALIZATION_SHIFT + position as u32 * ID_BITS) as u64);
            let id = builder.shl(id, shift);
            target = builder.bor(target, id);
        }

        builder.jump_indirect(target);
    }

    pub(super) fn refresh_gqr_ids_call(&self, builder: &mut FunctionBuilder) {
        let tables = builder.iconst(Type::I64, std::ptr::from_ref(self.gqr_tables.as_ref()) as u64);

        builder.call(self.runtime.refresh_gqr_ids, &[tables]);
    }

    pub(super) fn quantized(&mut self, builder: &mut FunctionBuilder, instruction: Instruction, at: CodeLocation) {
        let packed = at.quantization.expect("quantization specialization");

        self.guard_floating_point(builder);

        let operation = instruction.opcode();
        let indexed = instruction.primary_opcode() == 4;
        let single = if indexed {
            instruction.psq_wx()
        } else {
            instruction.psq_w()
        };
        let load = is_load(operation);
        let pair = pair(instruction);
        let position = self
            .pairs
            .borrow()
            .iter()
            .position(|&known| known == pair)
            .expect("scanned quantization pair");
        let id = (packed >> (position as u32 * ID_BITS)) & ID_MASK as u32;
        let fields = self.gqr_tables.borrow().values[pair][id as usize];
        let format = (fields & FORMAT_MASK) as u8;
        let scale = ((fields >> SCALE_SHIFT) & SCALE_MASK) as usize;
        let factor = if load { DEQUANT_TABLE[scale] } else { QUANT_TABLE[scale] };
        let factor_bits = builder.iconst(Type::I32, factor.to_bits() as u64);
        let factor = builder.float_unary(Opcode::Bitcast, Type::F32, factor_bits);
        let size = quant_element_size(format);
        let signed = format >= 6;
        let valid = matches!(format, 0 | 4..=7);

        let base = self.general_or_zero(builder, instruction.ra());
        let offset = if indexed {
            builder.get_state(self.registers.general[instruction.rb() as usize])
        } else {
            builder.iconst(Type::I32, instruction.disp_psq() as u32 as u64)
        };
        let address = builder.iadd(base, offset);
        let register = instruction.rd() as usize;
        let lanes = if single { 1 } else { 2 };

        for lane in 0..lanes {
            let offset = builder.iconst(Type::I32, lane as u64 * size as u64);
            let address = builder.iadd(address, offset);

            builder.flush(self.observable);

            if valid {
                self.prepare_memory(builder, address, size);
            }

            if load {
                let value = if valid {
                    let bits = builder.load(Type::I32, size, address);

                    if format == 0 {
                        builder.float_unary(Opcode::Bitcast, Type::F32, bits)
                    } else {
                        let integer = if signed {
                            builder.sign_extend_inreg(bits, size * 8)
                        } else {
                            bits
                        };
                        let value = builder.float_unary(Opcode::FfromSint, Type::F32, integer);
                        builder.float_binary(Opcode::Fmul, value, factor)
                    }
                } else {
                    let zero = builder.iconst(Type::I32, 0);
                    builder.float_unary(Opcode::Bitcast, Type::F32, zero)
                };
                let value = builder.float_unary(Opcode::Fconvert, Type::F64, value);

                builder.set_state(self.registers.floating[register][lane], value);
            } else if valid {
                let value = builder.get_state(self.registers.floating[register][lane]);
                let single = builder.float_unary(Opcode::Fconvert, Type::F32, value);
                let bits = if format == 0 {
                    builder.float_unary(Opcode::Bitcast, Type::I32, single)
                } else {
                    let scaled = builder.float_binary(Opcode::Fmul, single, factor);
                    let integer = builder.float_unary(Opcode::FtoSintSat, Type::I32, scaled);
                    let (minimum, maximum) = match format {
                        4 => (0, u8::MAX as i32),
                        5 => (0, u16::MAX as i32),
                        6 => (i8::MIN as i32, i8::MAX as i32),
                        7 => (i16::MIN as i32, i16::MAX as i32),
                        _ => unreachable!(),
                    };
                    let minimum = builder.iconst(Type::I32, minimum as u32 as u64);
                    let maximum = builder.iconst(Type::I32, maximum as u32 as u64);
                    let below = builder.icmp(Condition::Slt, integer, minimum);
                    let above = builder.icmp(Condition::Sgt, integer, maximum);
                    let clamped = builder.select(below, minimum, integer);
                    builder.select(above, maximum, clamped)
                };

                builder.store(size, address, bits);
            }
        }

        if load && single {
            let bits = builder.iconst(Type::I64, 1.0f64.to_bits());
            let one = builder.float_unary(Opcode::Bitcast, Type::F64, bits);
            builder.set_state(self.registers.floating[register][1], one);
        }

        if matches!(
            operation,
            opcode::PSQ_LU | opcode::PSQ_LUX | opcode::PSQ_STU | opcode::PSQ_STUX
        ) {
            builder.set_state(self.registers.general[instruction.ra() as usize], address);
        }
    }
}
