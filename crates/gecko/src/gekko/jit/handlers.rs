use super::translator::FunctionBuilder;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Value, types};

use crate::gekko::instruction::{Instruction, opcode};
use crate::gekko::jit::abi;
use crate::gekko::jit::translator::{
    self, AddmeSubfmeKind, AddzeSubfzeKind, BlockEmitContext, ImmLogical, JitTranslator, LogicalFullOp, LogicalOp,
    MemSize, ShiftKind, TermEmit, vmctx_flags,
};
use crate::system::SystemId;

#[inline(always)]
unsafe fn parts<'a>(
    builder_ptr: usize,
    emit_ctx_ptr: usize,
) -> (&'a mut FunctionBuilder<'a>, &'a mut BlockEmitContext) {
    (unsafe { &mut *(builder_ptr as *mut FunctionBuilder<'a>) }, unsafe {
        &mut *(emit_ctx_ptr as *mut BlockEmitContext)
    })
}

fn emit_must_deliver_external_interrupt<const SYSTEM: SystemId>(
    builder: &mut FunctionBuilder,
    ctx_ptr: Value,
    msr: Value,
) -> Value {
    let ee = builder.ins().band_imm(msr, 0x8000);
    let enables_ee = builder.ins().icmp_imm(IntCC::NotEqual, ee, 0);
    let pi_cause = builder.ins().load(
        types::I32,
        vmctx_flags(),
        ctx_ptr,
        abi::pi_intsr_offset::<SYSTEM>() as i32,
    );
    let pi_mask = builder.ins().load(
        types::I32,
        vmctx_flags(),
        ctx_ptr,
        abi::pi_intmr_offset::<SYSTEM>() as i32,
    );
    let pi_enabled = builder.ins().band(pi_cause, pi_mask);
    let pi_pending = builder.ins().icmp_imm(IntCC::NotEqual, pi_enabled, 0);
    let dec_pending = builder.ins().load(
        types::I8,
        vmctx_flags(),
        ctx_ptr,
        abi::dec_interrupt_pending_offset::<SYSTEM>() as i32,
    );
    let dec_pending = builder.ins().icmp_imm(IntCC::NotEqual, dec_pending, 0);
    let pending = builder.ins().bor(pi_pending, dec_pending);

    builder.ins().band(enables_ee, pending)
}

#[inline(always)]
pub fn alu<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(OP);
    let (builder, _) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    match OP {
        opcode::ADDI => translator::emit_addi::<SYSTEM>(builder, t.ctx_ptr, instr),
        opcode::ADDIS => translator::emit_addis::<SYSTEM>(builder, t.ctx_ptr, instr),
        opcode::ORI => translator::emit_ori::<SYSTEM>(builder, t.ctx_ptr, instr),
        opcode::ORIS => translator::emit_oris::<SYSTEM>(builder, t.ctx_ptr, instr),

        opcode::XORI => {
            translator::emit_imm_logical::<SYSTEM>(builder, t.ctx_ptr, instr, ImmLogical::Xor, false);
        }
        opcode::XORIS => {
            translator::emit_imm_logical::<SYSTEM>(builder, t.ctx_ptr, instr, ImmLogical::Xor, true);
        }
        opcode::ANDI_DOT => {
            let r = translator::emit_imm_logical::<SYSTEM>(builder, t.ctx_ptr, instr, ImmLogical::And, false);
            translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
        }
        opcode::ANDIS_DOT => {
            let r = translator::emit_imm_logical::<SYSTEM>(builder, t.ctx_ptr, instr, ImmLogical::And, true);
            translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
        }

        opcode::MULLI => translator::emit_mulli::<SYSTEM>(builder, t.ctx_ptr, instr),
        opcode::SUBFIC => translator::emit_subfic::<SYSTEM>(builder, t.ctx_ptr, instr),
        opcode::ADDIC => translator::emit_addic::<SYSTEM>(builder, t.ctx_ptr, instr, false),
        opcode::ADDIC_DOT => translator::emit_addic::<SYSTEM>(builder, t.ctx_ptr, instr, true),

        opcode::ADDX => {
            let a = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.ra());
            let b = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.rb());
            let r = translator::emit_add_xform::<SYSTEM>(builder, t.ctx_ptr, instr);

            if instr.oe() {
                let ov = translator::compute_add_overflow(builder, a, b, r);
                translator::write_xer_ov_so::<SYSTEM>(builder, t.ctx_ptr, ov);
            }
            if instr.rc() {
                translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
            }
        }
        opcode::ADDCX => {
            let a = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.ra());
            let b = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.rb());
            let r = translator::emit_addc_xform::<SYSTEM>(builder, t.ctx_ptr, instr);

            if instr.oe() {
                let ov = translator::compute_add_overflow(builder, a, b, r);
                translator::write_xer_ov_so::<SYSTEM>(builder, t.ctx_ptr, ov);
            }
            if instr.rc() {
                translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
            }
        }
        opcode::ADDEX => {
            let a = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.ra());
            let b = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.rb());
            let r = translator::emit_adde_xform::<SYSTEM>(builder, t.ctx_ptr, instr);

            if instr.oe() {
                let ov = translator::compute_add_overflow(builder, a, b, r);
                translator::write_xer_ov_so::<SYSTEM>(builder, t.ctx_ptr, ov);
            }
            if instr.rc() {
                translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
            }
        }
        opcode::ADDZEX => {
            let a = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.ra());
            let r = translator::emit_addze_subfze::<SYSTEM>(builder, t.ctx_ptr, instr, AddzeSubfzeKind::Addze);

            if instr.oe() {
                let zero = builder.ins().iconst(types::I32, 0);
                let ov = translator::compute_add_overflow(builder, a, zero, r);
                translator::write_xer_ov_so::<SYSTEM>(builder, t.ctx_ptr, ov);
            }
            if instr.rc() {
                translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
            }
        }
        opcode::ADDMEX => {
            let a = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.ra());
            let r = translator::emit_addme_subfme::<SYSTEM>(builder, t.ctx_ptr, instr, AddmeSubfmeKind::Addme);

            if instr.oe() {
                let neg_one = builder.ins().iconst(types::I32, -1i64);
                let ov = translator::compute_add_overflow(builder, a, neg_one, r);
                translator::write_xer_ov_so::<SYSTEM>(builder, t.ctx_ptr, ov);
            }
            if instr.rc() {
                translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
            }
        }

        opcode::SUBFX => {
            let a = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.ra());
            let b = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.rb());
            let r = translator::emit_subf_xform::<SYSTEM>(builder, t.ctx_ptr, instr);

            if instr.oe() {
                let ov = translator::compute_sub_overflow(builder, a, b, r);
                translator::write_xer_ov_so::<SYSTEM>(builder, t.ctx_ptr, ov);
            }
            if instr.rc() {
                translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
            }
        }
        opcode::SUBFCX => {
            let a = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.ra());
            let b = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.rb());
            let r = translator::emit_subfc_xform::<SYSTEM>(builder, t.ctx_ptr, instr);

            if instr.oe() {
                let ov = translator::compute_sub_overflow(builder, a, b, r);
                translator::write_xer_ov_so::<SYSTEM>(builder, t.ctx_ptr, ov);
            }
            if instr.rc() {
                translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
            }
        }
        opcode::SUBFEX => {
            let a = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.ra());
            let b = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.rb());
            let r = translator::emit_subfe_xform::<SYSTEM>(builder, t.ctx_ptr, instr);

            if instr.oe() {
                let ov = translator::compute_sub_overflow(builder, a, b, r);
                translator::write_xer_ov_so::<SYSTEM>(builder, t.ctx_ptr, ov);
            }
            if instr.rc() {
                translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
            }
        }
        opcode::SUBFZEX => {
            let a = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.ra());
            let r = translator::emit_addze_subfze::<SYSTEM>(builder, t.ctx_ptr, instr, AddzeSubfzeKind::Subfze);

            if instr.oe() {
                let not_a = builder.ins().bxor_imm(a, !0i64);
                let zero = builder.ins().iconst(types::I32, 0);
                let ov = translator::compute_add_overflow(builder, not_a, zero, r);
                translator::write_xer_ov_so::<SYSTEM>(builder, t.ctx_ptr, ov);
            }
            if instr.rc() {
                translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
            }
        }
        opcode::SUBFMEX => {
            let a = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.ra());
            let r = translator::emit_addme_subfme::<SYSTEM>(builder, t.ctx_ptr, instr, AddmeSubfmeKind::Subfme);

            if instr.oe() {
                let not_a = builder.ins().bxor_imm(a, !0i64);
                let neg_one = builder.ins().iconst(types::I32, -1i64);
                let ov = translator::compute_add_overflow(builder, not_a, neg_one, r);
                translator::write_xer_ov_so::<SYSTEM>(builder, t.ctx_ptr, ov);
            }
            if instr.rc() {
                translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
            }
        }

        opcode::NEGX => {
            let a = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.ra());
            let r = translator::emit_neg::<SYSTEM>(builder, t.ctx_ptr, instr);

            if instr.oe() {
                let ov_b = builder.ins().icmp_imm(IntCC::Equal, a, 0x8000_0000u32 as i64);
                let ov = builder.ins().uextend(types::I32, ov_b);
                translator::write_xer_ov_so::<SYSTEM>(builder, t.ctx_ptr, ov);
            }
            if instr.rc() {
                translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
            }
        }

        opcode::MULLWX => {
            let a = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.ra());
            let b = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.rb());
            let r = translator::emit_mullw::<SYSTEM>(builder, t.ctx_ptr, instr);

            if instr.oe() {
                let a64 = builder.ins().sextend(types::I64, a);
                let b64 = builder.ins().sextend(types::I64, b);
                let full = builder.ins().imul(a64, b64);
                let r_sext = builder.ins().sextend(types::I64, r);
                let neq = builder.ins().icmp(IntCC::NotEqual, full, r_sext);
                let ov = builder.ins().uextend(types::I32, neq);
                translator::write_xer_ov_so::<SYSTEM>(builder, t.ctx_ptr, ov);
            }
            if instr.rc() {
                translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
            }
        }
        opcode::MULHWX => {
            let r = translator::emit_mulhw::<SYSTEM>(builder, t.ctx_ptr, instr, true);

            if instr.rc() {
                translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
            }
        }
        opcode::MULHWUX => {
            let r = translator::emit_mulhw::<SYSTEM>(builder, t.ctx_ptr, instr, false);

            if instr.rc() {
                translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
            }
        }

        opcode::DIVWUX => {
            let b = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.rb());
            let r = translator::emit_divwu::<SYSTEM>(builder, t.ctx_ptr, instr);

            if instr.oe() {
                let ov_b = builder.ins().icmp_imm(IntCC::Equal, b, 0);
                let ov = builder.ins().uextend(types::I32, ov_b);
                translator::write_xer_ov_so::<SYSTEM>(builder, t.ctx_ptr, ov);
            }
            if instr.rc() {
                translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
            }
        }
        opcode::DIVWX => {
            let a = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.ra());
            let b = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.rb());
            let r = translator::emit_divw::<SYSTEM>(builder, t.ctx_ptr, instr);

            if instr.oe() {
                let b_zero = builder.ins().icmp_imm(IntCC::Equal, b, 0);
                let a_min = builder.ins().icmp_imm(IntCC::Equal, a, 0x8000_0000u32 as i64);
                let b_neg1 = builder.ins().icmp_imm(IntCC::Equal, b, -1i64);
                let signed_min_neg1 = builder.ins().band(a_min, b_neg1);
                let any = builder.ins().bor(b_zero, signed_min_neg1);
                let ov = builder.ins().uextend(types::I32, any);
                translator::write_xer_ov_so::<SYSTEM>(builder, t.ctx_ptr, ov);
            }
            if instr.rc() {
                translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
            }
        }

        _ => return,
    }

    t.handled_natively = true;
}

#[inline(always)]
pub fn rotate<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(OP);
    let (builder, _) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    let r = match OP {
        opcode::RLWIMIX => translator::emit_rlwimi::<SYSTEM>(builder, t.ctx_ptr, instr),
        opcode::RLWINMX => translator::emit_rlwinm::<SYSTEM>(builder, t.ctx_ptr, instr),
        opcode::RLWNMX => translator::emit_rlwnm::<SYSTEM>(builder, t.ctx_ptr, instr),
        _ => return,
    };

    if instr.rc() {
        translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
    }

    t.handled_natively = true;
}

#[inline(always)]
pub fn logical<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(OP);
    let (builder, _) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    let r = match OP {
        opcode::ANDX => translator::emit_logical_xform::<SYSTEM>(builder, t.ctx_ptr, instr, LogicalOp::And),
        opcode::ORX => translator::emit_logical_xform::<SYSTEM>(builder, t.ctx_ptr, instr, LogicalOp::Or),
        opcode::XORX => translator::emit_logical_xform::<SYSTEM>(builder, t.ctx_ptr, instr, LogicalOp::Xor),

        opcode::NORX => translator::emit_logical_xform_full::<SYSTEM>(builder, t.ctx_ptr, instr, LogicalFullOp::Nor),
        opcode::NANDX => translator::emit_logical_xform_full::<SYSTEM>(builder, t.ctx_ptr, instr, LogicalFullOp::Nand),
        opcode::ANDCX => translator::emit_logical_xform_full::<SYSTEM>(builder, t.ctx_ptr, instr, LogicalFullOp::Andc),
        opcode::ORCX => translator::emit_logical_xform_full::<SYSTEM>(builder, t.ctx_ptr, instr, LogicalFullOp::Orc),
        opcode::EQVX => translator::emit_logical_xform_full::<SYSTEM>(builder, t.ctx_ptr, instr, LogicalFullOp::Eqv),

        opcode::SLWX => translator::emit_shift_xform::<SYSTEM>(builder, t.ctx_ptr, instr, ShiftKind::Slw),
        opcode::SRWX => translator::emit_shift_xform::<SYSTEM>(builder, t.ctx_ptr, instr, ShiftKind::Srw),
        opcode::SRAWX => translator::emit_sraw::<SYSTEM>(builder, t.ctx_ptr, instr),
        opcode::SRAWIX => translator::emit_srawi::<SYSTEM>(builder, t.ctx_ptr, instr),

        opcode::CNTLZWX => translator::emit_cntlzw::<SYSTEM>(builder, t.ctx_ptr, instr),
        opcode::EXTSBX => translator::emit_extend::<SYSTEM>(builder, t.ctx_ptr, instr, types::I8),
        opcode::EXTSHX => translator::emit_extend::<SYSTEM>(builder, t.ctx_ptr, instr, types::I16),

        _ => return,
    };

    if instr.rc() {
        translator::emit_update_cr0::<SYSTEM>(builder, t.ctx_ptr, r);
    }

    t.handled_natively = true;
}

#[inline(always)]
pub fn compare<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(OP);
    let (builder, _) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    match OP {
        opcode::CMPI => translator::emit_cmp_imm::<SYSTEM>(builder, t.ctx_ptr, instr, true),
        opcode::CMPLI => translator::emit_cmp_imm::<SYSTEM>(builder, t.ctx_ptr, instr, false),
        opcode::CMP => translator::emit_cmp_xform::<SYSTEM>(builder, t.ctx_ptr, instr, true),
        opcode::CMPL => translator::emit_cmp_xform::<SYSTEM>(builder, t.ctx_ptr, instr, false),
        _ => return,
    }

    t.handled_natively = true;
}

#[inline(always)]
pub fn cr_ops<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(OP);
    let (builder, _) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    match OP {
        opcode::MFCR => {
            let cr = translator::cr_load::<SYSTEM>(builder, t.ctx_ptr);
            translator::gpr_store::<SYSTEM>(builder, t.ctx_ptr, instr.rd(), cr);
        }
        opcode::MTCRF => {
            let s = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.rs());

            let mut mask: u32 = 0;
            for i in 0..8 {
                if (instr.crm() >> (7 - i)) & 1 != 0 {
                    mask |= 0xF << ((7 - i) * 4);
                }
            }

            let cr = translator::cr_load::<SYSTEM>(builder, t.ctx_ptr);
            let kept = builder.ins().band_imm(cr, !mask as i64 as u32 as i64);
            let new_bits = builder.ins().band_imm(s, mask as i64);
            let merged = builder.ins().bor(kept, new_bits);
            translator::cr_store::<SYSTEM>(builder, t.ctx_ptr, merged);
        }

        opcode::MCRF => translator::emit_mcrf::<SYSTEM>(builder, t.ctx_ptr, instr),

        opcode::CRNOR => translator::emit_cr_bit_op::<SYSTEM>(builder, t.ctx_ptr, instr, 33),
        opcode::CRANDC => translator::emit_cr_bit_op::<SYSTEM>(builder, t.ctx_ptr, instr, 129),
        opcode::CRXOR => translator::emit_cr_bit_op::<SYSTEM>(builder, t.ctx_ptr, instr, 193),
        opcode::CRNAND => translator::emit_cr_bit_op::<SYSTEM>(builder, t.ctx_ptr, instr, 225),
        opcode::CRAND => translator::emit_cr_bit_op::<SYSTEM>(builder, t.ctx_ptr, instr, 257),
        opcode::CREQV => translator::emit_cr_bit_op::<SYSTEM>(builder, t.ctx_ptr, instr, 289),
        opcode::CRORC => translator::emit_cr_bit_op::<SYSTEM>(builder, t.ctx_ptr, instr, 417),
        opcode::CROR => translator::emit_cr_bit_op::<SYSTEM>(builder, t.ctx_ptr, instr, 449),

        _ => return,
    }

    t.handled_natively = true;
}

#[inline(always)]
pub fn segment<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(OP);
    let (builder, _) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    match OP {
        opcode::MFSR => {
            let off = (abi::sr_base_offset::<SYSTEM>() + instr.sr() as usize * 4) as i32;
            let val = builder.ins().load(types::I32, vmctx_flags(), t.ctx_ptr, off);
            translator::gpr_store::<SYSTEM>(builder, t.ctx_ptr, instr.rd(), val);
        }
        opcode::MTSR => {
            let off = (abi::sr_base_offset::<SYSTEM>() + instr.sr() as usize * 4) as i32;
            let val = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.rs());
            builder.ins().store(vmctx_flags(), val, t.ctx_ptr, off);
        }
        _ => return,
    }

    t.handled_natively = true;
}

#[inline(always)]
pub fn msr<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(OP);
    let (builder, _) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    match OP {
        opcode::MFMSR => {
            let msr = builder
                .ins()
                .load(types::I32, vmctx_flags(), t.ctx_ptr, abi::msr_offset::<SYSTEM>() as i32);
            translator::gpr_store::<SYSTEM>(builder, t.ctx_ptr, instr.rd(), msr);

            t.handled_natively = true;
        }
        opcode::MTMSR => {
            let val = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.rs());
            builder
                .ins()
                .store(vmctx_flags(), val, t.ctx_ptr, abi::msr_offset::<SYSTEM>() as i32);

            unsafe {
                (&mut *(t.emit_ctx_ptr as *mut BlockEmitContext)).fp_guard_emitted = false;
            }

            if t.is_terminator {
                let next_pc = t.pc.wrapping_add(4);
                let next_nia = builder.ins().iconst(types::I32, next_pc as i64);

                if let Some(slot_addr) = t.chain_fall_addr {
                    let must_deliver = emit_must_deliver_external_interrupt::<SYSTEM>(builder, t.ctx_ptr, val);
                    let disabled_block = builder.create_block();
                    builder
                        .ins()
                        .brif(must_deliver, t.exit_block, &[next_nia.into()], disabled_block, &[]);
                    builder.switch_to_block(disabled_block);
                    builder.seal_block(disabled_block);
                    translator::emit_chain_or_exit::<SYSTEM>(
                        builder,
                        t.ctx_ptr,
                        t.host_return_pc,
                        slot_addr,
                        t.block_sig_ref,
                        next_nia,
                        t.exit_block,
                    );
                    t.chained = true;
                } else {
                    t.last_terminator_nia = Some(next_nia);
                }
            }
            t.handled_natively = true;
        }
        opcode::RFI if t.is_terminator => {
            const RFI_MSR_MASK: i64 = 0x87C0_FFFF;

            let msr_off = abi::msr_offset::<SYSTEM>() as i32;
            let srr0_off = abi::spr_field_offset::<SYSTEM>(26).unwrap() as i32;
            let srr1_off = abi::spr_field_offset::<SYSTEM>(27).unwrap() as i32;
            let nia_off = abi::nia_offset::<SYSTEM>() as i32;

            let msr_v = builder.ins().load(types::I32, vmctx_flags(), t.ctx_ptr, msr_off);
            let srr1 = builder.ins().load(types::I32, vmctx_flags(), t.ctx_ptr, srr1_off);
            let msr_keep = builder.ins().band_imm(msr_v, !RFI_MSR_MASK & 0xFFFF_FFFFi64);
            let srr1_take = builder.ins().band_imm(srr1, RFI_MSR_MASK);
            let new_msr = builder.ins().bor(msr_keep, srr1_take);
            let new_msr_clr = builder.ins().band_imm(new_msr, !0x0004_0000i64 & 0xFFFF_FFFFi64);
            builder.ins().store(vmctx_flags(), new_msr_clr, t.ctx_ptr, msr_off);

            let srr0_raw = builder.ins().load(types::I32, vmctx_flags(), t.ctx_ptr, srr0_off);
            let nia = builder.ins().band_imm(srr0_raw, 0xFFFF_FFFCi64);
            builder.ins().store(vmctx_flags(), nia, t.ctx_ptr, nia_off);

            let must_deliver = emit_must_deliver_external_interrupt::<SYSTEM>(builder, t.ctx_ptr, new_msr_clr);
            let dispatch_block = builder.create_block();
            builder
                .ins()
                .brif(must_deliver, t.exit_block, &[nia.into()], dispatch_block, &[]);
            builder.switch_to_block(dispatch_block);
            builder.seal_block(dispatch_block);

            translator::emit_inline_cache_dispatch::<SYSTEM>(
                builder,
                t.ctx_ptr,
                t.host_return_pc,
                nia,
                t.exit_block,
                t.block_sig_ref,
                t.block_lookup_table_addr,
            );
            t.chained = true;
            t.handled_natively = true;
        }
        _ => {}
    }
}

#[inline(always)]
pub fn spr<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(OP);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    match OP {
        opcode::MFSPR => {
            if translator::emit_mfspr::<SYSTEM>(builder, t.ctx_ptr, instr, local) {
                t.handled_natively = true;
            }
        }
        opcode::MTSPR => {
            if translator::emit_mtspr::<SYSTEM>(builder, t.ctx_ptr, instr, local) {
                if t.is_terminator {
                    t.last_terminator_nia = Some(builder.ins().iconst(types::I32, t.pc.wrapping_add(4) as i64));
                }
                t.handled_natively = true;
            }
        }
        _ => {}
    }
}

#[inline(always)]
pub fn store_load<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(OP);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    match OP {
        opcode::LWZ => translator::emit_load::<SYSTEM>(builder, t.ctx_ptr, instr, MemSize::U32, local.read_u32, false),
        opcode::LWZU => translator::emit_load::<SYSTEM>(builder, t.ctx_ptr, instr, MemSize::U32, local.read_u32, true),
        opcode::LBZ => translator::emit_load::<SYSTEM>(builder, t.ctx_ptr, instr, MemSize::U8, local.read_u8, false),
        opcode::LBZU => translator::emit_load::<SYSTEM>(builder, t.ctx_ptr, instr, MemSize::U8, local.read_u8, true),
        opcode::LHZ => translator::emit_load::<SYSTEM>(builder, t.ctx_ptr, instr, MemSize::U16, local.read_u16, false),
        opcode::LHZU => translator::emit_load::<SYSTEM>(builder, t.ctx_ptr, instr, MemSize::U16, local.read_u16, true),
        opcode::LHA => translator::emit_lha_d_form::<SYSTEM>(builder, t.ctx_ptr, instr, local.read_u16, false),
        opcode::LHAU => translator::emit_lha_d_form::<SYSTEM>(builder, t.ctx_ptr, instr, local.read_u16, true),

        opcode::STW => translator::emit_store::<SYSTEM>(
            builder,
            t.ctx_ptr,
            instr,
            MemSize::U32,
            local.write_u32,
            local.cause_smc_write,
            false,
        ),
        opcode::STWU => translator::emit_store::<SYSTEM>(
            builder,
            t.ctx_ptr,
            instr,
            MemSize::U32,
            local.write_u32,
            local.cause_smc_write,
            true,
        ),
        opcode::STB => translator::emit_store::<SYSTEM>(
            builder,
            t.ctx_ptr,
            instr,
            MemSize::U8,
            local.write_u8,
            local.cause_smc_write,
            false,
        ),
        opcode::STBU => translator::emit_store::<SYSTEM>(
            builder,
            t.ctx_ptr,
            instr,
            MemSize::U8,
            local.write_u8,
            local.cause_smc_write,
            true,
        ),
        opcode::STH => translator::emit_store::<SYSTEM>(
            builder,
            t.ctx_ptr,
            instr,
            MemSize::U16,
            local.write_u16,
            local.cause_smc_write,
            false,
        ),
        opcode::STHU => translator::emit_store::<SYSTEM>(
            builder,
            t.ctx_ptr,
            instr,
            MemSize::U16,
            local.write_u16,
            local.cause_smc_write,
            true,
        ),

        opcode::LMW => translator::emit_lmw_stmw::<SYSTEM>(builder, t.ctx_ptr, instr, local, false),
        opcode::STMW => translator::emit_lmw_stmw::<SYSTEM>(builder, t.ctx_ptr, instr, local, true),

        opcode::LWZX => {
            translator::emit_load_xform::<SYSTEM>(builder, t.ctx_ptr, instr, MemSize::U32, local.read_u32, false)
        }
        opcode::LWZUX => {
            translator::emit_load_xform::<SYSTEM>(builder, t.ctx_ptr, instr, MemSize::U32, local.read_u32, true)
        }
        opcode::LBZX => {
            translator::emit_load_xform::<SYSTEM>(builder, t.ctx_ptr, instr, MemSize::U8, local.read_u8, false)
        }
        opcode::LBZUX => {
            translator::emit_load_xform::<SYSTEM>(builder, t.ctx_ptr, instr, MemSize::U8, local.read_u8, true)
        }
        opcode::LHZX => {
            translator::emit_load_xform::<SYSTEM>(builder, t.ctx_ptr, instr, MemSize::U16, local.read_u16, false)
        }
        opcode::LHZUX => {
            translator::emit_load_xform::<SYSTEM>(builder, t.ctx_ptr, instr, MemSize::U16, local.read_u16, true)
        }
        opcode::LHAX => translator::emit_lha_xform::<SYSTEM>(builder, t.ctx_ptr, instr, local.read_u16, false),
        opcode::LHAUX => translator::emit_lha_xform::<SYSTEM>(builder, t.ctx_ptr, instr, local.read_u16, true),

        opcode::STWX => translator::emit_store_xform::<SYSTEM>(
            builder,
            t.ctx_ptr,
            instr,
            MemSize::U32,
            local.write_u32,
            local.cause_smc_write,
            false,
        ),
        opcode::STWUX => translator::emit_store_xform::<SYSTEM>(
            builder,
            t.ctx_ptr,
            instr,
            MemSize::U32,
            local.write_u32,
            local.cause_smc_write,
            true,
        ),
        opcode::STBX => translator::emit_store_xform::<SYSTEM>(
            builder,
            t.ctx_ptr,
            instr,
            MemSize::U8,
            local.write_u8,
            local.cause_smc_write,
            false,
        ),
        opcode::STBUX => translator::emit_store_xform::<SYSTEM>(
            builder,
            t.ctx_ptr,
            instr,
            MemSize::U8,
            local.write_u8,
            local.cause_smc_write,
            true,
        ),
        opcode::STHX => translator::emit_store_xform::<SYSTEM>(
            builder,
            t.ctx_ptr,
            instr,
            MemSize::U16,
            local.write_u16,
            local.cause_smc_write,
            false,
        ),
        opcode::STHUX => translator::emit_store_xform::<SYSTEM>(
            builder,
            t.ctx_ptr,
            instr,
            MemSize::U16,
            local.write_u16,
            local.cause_smc_write,
            true,
        ),

        opcode::LWBRX => {
            translator::emit_load_xform_brx::<SYSTEM>(builder, t.ctx_ptr, instr, MemSize::U32, local.read_u32)
        }
        opcode::LHBRX => {
            translator::emit_load_xform_brx::<SYSTEM>(builder, t.ctx_ptr, instr, MemSize::U16, local.read_u16)
        }
        opcode::STWBRX => translator::emit_store_xform_brx::<SYSTEM>(
            builder,
            t.ctx_ptr,
            instr,
            MemSize::U32,
            local.write_u32,
            local.cause_smc_write,
        ),
        opcode::STHBRX => translator::emit_store_xform_brx::<SYSTEM>(
            builder,
            t.ctx_ptr,
            instr,
            MemSize::U16,
            local.write_u16,
            local.cause_smc_write,
        ),

        _ => return,
    }

    t.handled_natively = true;
}

#[inline(always)]
pub fn store_load_fp<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(OP);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    translator::emit_msr_fp_guard::<SYSTEM>(builder, t.ctx_ptr, instr, t.pc, t.exit_block, local, t.op_cycles);

    match OP {
        opcode::LFS => translator::emit_lfs::<SYSTEM>(builder, t.ctx_ptr, instr, local.read_f32, local.read_u32),
        opcode::LFSU => translator::emit_lf_d_form_update::<SYSTEM>(builder, t.ctx_ptr, instr, true, local),
        opcode::LFD => translator::emit_lfd::<SYSTEM>(builder, t.ctx_ptr, instr, local.read_f64),
        opcode::LFDU => translator::emit_lf_d_form_update::<SYSTEM>(builder, t.ctx_ptr, instr, false, local),

        opcode::STFS => translator::emit_stfs::<SYSTEM>(
            builder,
            t.ctx_ptr,
            instr,
            local.write_f32,
            local.write_u32,
            local.cause_smc_write,
        ),
        opcode::STFSU => translator::emit_stf_d_form_update::<SYSTEM>(builder, t.ctx_ptr, instr, true, local),
        opcode::STFD => {
            translator::emit_stfd::<SYSTEM>(builder, t.ctx_ptr, instr, local.write_f64, local.cause_smc_write)
        }
        opcode::STFDU => translator::emit_stf_d_form_update::<SYSTEM>(builder, t.ctx_ptr, instr, false, local),

        opcode::LFSX => translator::emit_lfsx::<SYSTEM>(builder, t.ctx_ptr, instr, local.read_f32),
        opcode::LFSUX => translator::emit_lfx_update::<SYSTEM>(builder, t.ctx_ptr, instr, true, local),
        opcode::LFDX => translator::emit_lfdx::<SYSTEM>(builder, t.ctx_ptr, instr, local.read_f64),
        opcode::LFDUX => translator::emit_lfx_update::<SYSTEM>(builder, t.ctx_ptr, instr, false, local),

        opcode::STFSX => {
            translator::emit_stfsx::<SYSTEM>(builder, t.ctx_ptr, instr, local.write_f32, local.cause_smc_write)
        }
        opcode::STFSUX => translator::emit_stfx_update::<SYSTEM>(builder, t.ctx_ptr, instr, true, local),
        opcode::STFDX => {
            translator::emit_stfdx::<SYSTEM>(builder, t.ctx_ptr, instr, local.write_f64, local.cause_smc_write)
        }
        opcode::STFDUX => translator::emit_stfx_update::<SYSTEM>(builder, t.ctx_ptr, instr, false, local),

        opcode::STFIWX => {
            translator::emit_stfiwx::<SYSTEM>(builder, t.ctx_ptr, instr, local.write_u32, local.cause_smc_write)
        }

        _ => return,
    }

    t.handled_natively = true;
}

#[inline(always)]
pub fn store_load_psq<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(OP);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    translator::emit_msr_fp_guard::<SYSTEM>(builder, t.ctx_ptr, instr, t.pc, t.exit_block, local, t.op_cycles);

    match OP {
        opcode::PSQ_L => translator::emit_psq_l::<SYSTEM>(builder, t.ctx_ptr, instr, t.pc, t.exit_block, local, false),
        opcode::PSQ_LU => translator::emit_psq_l::<SYSTEM>(builder, t.ctx_ptr, instr, t.pc, t.exit_block, local, true),
        opcode::PSQ_ST => {
            translator::emit_psq_st::<SYSTEM>(builder, t.ctx_ptr, instr, t.pc, t.exit_block, local, false)
        }
        opcode::PSQ_STU => {
            translator::emit_psq_st::<SYSTEM>(builder, t.ctx_ptr, instr, t.pc, t.exit_block, local, true)
        }

        opcode::PSQ_LX => translator::emit_psq_x::<SYSTEM>(builder, t.ctx_ptr, instr, local, false, false),
        opcode::PSQ_LUX => translator::emit_psq_x::<SYSTEM>(builder, t.ctx_ptr, instr, local, false, true),
        opcode::PSQ_STX => translator::emit_psq_x::<SYSTEM>(builder, t.ctx_ptr, instr, local, true, false),
        opcode::PSQ_STUX => translator::emit_psq_x::<SYSTEM>(builder, t.ctx_ptr, instr, local, true, true),

        _ => return,
    }

    t.handled_natively = true;
}

#[inline(always)]
pub fn nop<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(OP);
    let _ = (instr, SYSTEM);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    match OP {
        opcode::DCBF | opcode::DCBST => {
            let ea = translator::emit_x_form_ea::<SYSTEM>(builder, t.ctx_ptr, instr);
            builder.ins().call(local.mark_memory_writeback, &[t.ctx_ptr, ea]);
            t.handled_natively = true;
        }
        opcode::ISYNC
        | opcode::SYNC
        | opcode::EIEIO
        | opcode::DCBI
        | opcode::DCBT
        | opcode::DCBTST
        | opcode::DCBA
        | opcode::TLBIE
        | opcode::TLBIA
        | opcode::TLBSYNC
        | opcode::TLBLD
        | opcode::TLBLI => {
            t.handled_natively = true;
        }
        _ => {}
    }

    let _ = (builder, local);
}

/// dcbz / dcbz_l zero the targeted 32-byte cache line. We have no dcache, so
/// the zeros go straight to backing memory via the slow store path.
/// TODO: What happens if games zero out 0x80000000..0x80008000?
#[inline(always)]
pub fn dcbz<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(OP);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    let ea = translator::emit_x_form_ea::<SYSTEM>(builder, t.ctx_ptr, instr);
    builder.ins().call(local.dcbz, &[t.ctx_ptr, ea]);

    t.handled_natively = true;
}

#[inline(always)]
pub fn icbi<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(OP);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    let ra = instr.ra();
    let rb = instr.rb();
    let ra_v = if ra == 0 {
        builder.ins().iconst(types::I32, 0)
    } else {
        translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, ra)
    };
    let rb_v = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, rb);
    let ea = builder.ins().iadd(ra_v, rb_v);

    builder.ins().call(local.cause_icbi, &[t.ctx_ptr, ea]);

    let dirty_off = abi::jit_dirty_offset::<SYSTEM>() as i32;
    let dirty = builder
        .ins()
        .load(types::I8, translator::vmctx_flags(), t.ctx_ptr, dirty_off);
    let nz = builder.ins().icmp_imm(IntCC::NotEqual, dirty, 0);

    let continue_block = builder.create_block();
    let nia = builder.ins().iconst(types::I32, t.pc.wrapping_add(4) as i64);
    builder.ins().brif(nz, t.exit_block, &[nia.into()], continue_block, &[]);
    builder.switch_to_block(continue_block);
    builder.seal_block(continue_block);

    t.handled_natively = true;
}

#[inline(always)]
pub fn branch<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    if !t.is_terminator {
        return;
    }

    let (builder, _) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    match OP {
        opcode::BX => {
            if let Some(slot_addr) = t.chain_slot_addr {
                let target = if instr.aa() {
                    instr.li() as u32
                } else {
                    t.pc.wrapping_add_signed(instr.li() as i32)
                };

                if instr.lk() {
                    let lr_val = builder.ins().iconst(types::I32, t.pc.wrapping_add(4) as i64);
                    translator::lr_store::<SYSTEM>(builder, t.ctx_ptr, lr_val);
                }

                let target_v = builder.ins().iconst(types::I32, target as i64);
                if instr.lk() {
                    translator::emit_call_or_exit::<SYSTEM>(
                        builder,
                        t.ctx_ptr,
                        t.host_return_pc,
                        slot_addr,
                        t.block_sig_ref,
                        target_v,
                        t.pc.wrapping_add(4),
                        t.chain_fall_addr,
                        t.exit_block,
                    );
                } else {
                    translator::emit_chain_or_exit::<SYSTEM>(
                        builder,
                        t.ctx_ptr,
                        t.host_return_pc,
                        slot_addr,
                        t.block_sig_ref,
                        target_v,
                        t.exit_block,
                    );
                }

                t.chained = true;
                t.handled_natively = true;
            } else {
                t.last_terminator_nia = Some(translator::emit_b::<SYSTEM>(builder, t.ctx_ptr, instr, t.pc));
                t.handled_natively = true;
            }
        }

        opcode::BCX => {
            match translator::emit_bc_with_chain::<SYSTEM>(
                builder,
                t.ctx_ptr,
                t.host_return_pc,
                instr,
                t.pc,
                t.exit_block,
                t.chain_slot_addr,
                t.chain_fall_addr,
                t.block_sig_ref,
                t.self_loop_header.map(|header| (t.self_pc, header)),
            ) {
                TermEmit::HandledNia(nia) => {
                    t.last_terminator_nia = Some(nia);
                    t.handled_natively = true;
                }
                TermEmit::HandledChained => {
                    t.chained = true;
                    t.handled_natively = true;
                }
                TermEmit::NotHandled => {}
            }
        }

        opcode::BCLRX => {
            match translator::emit_bclr_dispatch::<SYSTEM>(
                builder,
                t.ctx_ptr,
                t.host_return_pc,
                instr,
                t.pc,
                t.exit_block,
                t.block_sig_ref,
                t.block_lookup_table_addr,
                t.chain_fall_addr,
            ) {
                TermEmit::HandledNia(nia) => {
                    t.last_terminator_nia = Some(nia);
                    t.handled_natively = true;
                }
                TermEmit::HandledChained => {
                    t.chained = true;
                    t.handled_natively = true;
                }
                TermEmit::NotHandled => {}
            }
        }

        opcode::BCCTRX => {
            match translator::emit_bcctr_dispatch::<SYSTEM>(
                builder,
                t.ctx_ptr,
                t.host_return_pc,
                instr,
                t.pc,
                t.exit_block,
                t.block_sig_ref,
                t.block_lookup_table_addr,
                t.chain_fall_addr,
            ) {
                TermEmit::HandledNia(nia) => {
                    t.last_terminator_nia = Some(nia);
                    t.handled_natively = true;
                }
                TermEmit::HandledChained => {
                    t.chained = true;
                    t.handled_natively = true;
                }
                TermEmit::NotHandled => {}
            }
        }

        _ => {}
    }
}

#[inline(always)]
pub fn fp_ops<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(OP);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    translator::emit_msr_fp_guard::<SYSTEM>(builder, t.ctx_ptr, instr, t.pc, t.exit_block, local, t.op_cycles);

    if translator::emit_fp_arith::<OP, SYSTEM>(builder, t.ctx_ptr, instr) {
        if instr.rc() {
            translator::emit_update_cr1_from_fpscr::<SYSTEM>(builder, t.ctx_ptr);
        }
        t.handled_natively = true;
    }
}

#[inline(always)]
pub fn ps_ops<const OP: usize, const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(OP);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    translator::emit_msr_fp_guard::<SYSTEM>(builder, t.ctx_ptr, instr, t.pc, t.exit_block, local, t.op_cycles);

    if translator::emit_ps_arith::<OP, SYSTEM>(builder, t.ctx_ptr, instr) {
        if instr.rc() {
            translator::emit_update_cr1_from_fpscr::<SYSTEM>(builder, t.ctx_ptr);
        }
        t.handled_natively = true;
    }
}

#[inline(always)]
pub fn sc<const SYSTEM: SystemId>(t: &mut JitTranslator, _instr: Instruction) {
    if !t.is_terminator {
        return;
    }

    let (builder, _) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    let cia_off = abi::cia_offset::<SYSTEM>() as i32;
    let pc_const = builder.ins().iconst(types::I32, t.pc as i64);
    builder.ins().store(vmctx_flags(), pc_const, t.ctx_ptr, cia_off);

    let srr0_value = builder.ins().iconst(types::I32, t.pc.wrapping_add(4) as i64);
    t.last_terminator_nia = Some(translator::emit_exception_dispatch::<SYSTEM>(
        builder,
        t.ctx_ptr,
        srr0_value,
        0,
        0x0000_0C00,
    ));

    t.handled_natively = true;
}

#[inline(always)]
pub fn mcrxr<const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(opcode::MCRXR);
    let (builder, _) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    translator::emit_mcrxr::<SYSTEM>(builder, t.ctx_ptr, instr);

    t.handled_natively = true;
}

#[inline(always)]
pub fn lwarx<const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(opcode::LWARX);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    translator::emit_lwarx::<SYSTEM>(builder, t.ctx_ptr, instr, local);

    t.handled_natively = true;
}

#[inline(always)]
pub fn stwcx_dot<const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(opcode::STWCX_DOT);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    translator::emit_stwcx_dot::<SYSTEM>(builder, t.ctx_ptr, instr, local);

    t.handled_natively = true;
}

#[inline(always)]
pub fn lswi<const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(opcode::LSWI);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    let n = if instr.nb() == 0 { 32 } else { instr.nb() as u32 };
    let ea = if instr.ra() == 0 {
        builder.ins().iconst(types::I32, 0)
    } else {
        translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.ra())
    };

    let rd_v = builder.ins().iconst(types::I32, instr.rd() as i64);
    let n_v = builder.ins().iconst(types::I32, n as i64);
    builder.ins().call(local.do_lswi, &[t.ctx_ptr, ea, rd_v, n_v]);

    t.handled_natively = true;
}

#[inline(always)]
pub fn stswi<const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(opcode::STSWI);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    let n = if instr.nb() == 0 { 32 } else { instr.nb() as u32 };
    let ea = if instr.ra() == 0 {
        builder.ins().iconst(types::I32, 0)
    } else {
        translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.ra())
    };

    let rs_v = builder.ins().iconst(types::I32, instr.rs() as i64);
    let n_v = builder.ins().iconst(types::I32, n as i64);
    builder.ins().call(local.do_stswi, &[t.ctx_ptr, ea, rs_v, n_v]);

    t.handled_natively = true;
}

#[inline(always)]
pub fn lswx<const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(opcode::LSWX);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    let ea = translator::emit_x_form_ea::<SYSTEM>(builder, t.ctx_ptr, instr);
    let rd_v = builder.ins().iconst(types::I32, instr.rd() as i64);
    builder.ins().call(local.do_lswx, &[t.ctx_ptr, ea, rd_v]);

    t.handled_natively = true;
}

#[inline(always)]
pub fn stswx<const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(opcode::STSWX);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    let ea = translator::emit_x_form_ea::<SYSTEM>(builder, t.ctx_ptr, instr);
    let rs_v = builder.ins().iconst(types::I32, instr.rs() as i64);
    builder.ins().call(local.do_stswx, &[t.ctx_ptr, ea, rs_v]);

    t.handled_natively = true;
}

#[inline(always)]
pub fn eciwx<const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(opcode::ECIWX);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    translator::emit_load_xform::<SYSTEM>(builder, t.ctx_ptr, instr, MemSize::U32, local.read_u32, false);

    t.handled_natively = true;
}

#[inline(always)]
pub fn ecowx<const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(opcode::ECOWX);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    translator::emit_store_xform::<SYSTEM>(
        builder,
        t.ctx_ptr,
        instr,
        MemSize::U32,
        local.write_u32,
        local.cause_smc_write,
        false,
    );

    t.handled_natively = true;
}

#[inline(always)]
pub fn mfsrin<const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(opcode::MFSRIN);
    let (builder, _) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    let b = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.rb());
    let idx = builder.ins().ushr_imm(b, 28);
    let idx_masked = builder.ins().band_imm(idx, 0xF);
    let byte_off = builder.ins().ishl_imm(idx_masked, 2);
    let byte_off64 = builder.ins().uextend(types::I64, byte_off);

    let base = builder
        .ins()
        .iadd_imm(t.ctx_ptr, abi::sr_base_offset::<SYSTEM>() as i64);
    let addr = builder.ins().iadd(base, byte_off64);

    let val = builder.ins().load(types::I32, vmctx_flags(), addr, 0);
    translator::gpr_store::<SYSTEM>(builder, t.ctx_ptr, instr.rd(), val);

    t.handled_natively = true;
}

#[inline(always)]
pub fn mtsrin<const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(opcode::MTSRIN);
    let (builder, _) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    let b = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.rb());
    let idx = builder.ins().ushr_imm(b, 28);
    let idx_masked = builder.ins().band_imm(idx, 0xF);
    let byte_off = builder.ins().ishl_imm(idx_masked, 2);
    let byte_off64 = builder.ins().uextend(types::I64, byte_off);

    let base = builder
        .ins()
        .iadd_imm(t.ctx_ptr, abi::sr_base_offset::<SYSTEM>() as i64);
    let addr = builder.ins().iadd(base, byte_off64);

    let val = translator::gpr_load::<SYSTEM>(builder, t.ctx_ptr, instr.rs());
    builder.ins().store(vmctx_flags(), val, addr, 0);

    t.handled_natively = true;
}

#[inline(always)]
pub fn mftb<const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(opcode::MFTB);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    let tbr = instr.spr_swapped() as u16;

    if tbr == 268 || tbr == 269 {
        let cycles = builder.ins().load(
            types::I64,
            vmctx_flags(),
            t.ctx_ptr,
            abi::cycles_offset::<SYSTEM>() as i32,
        );
        let cycles_div = builder.ins().udiv_imm(cycles, 12);
        let tb_off = builder.ins().load(
            types::I64,
            vmctx_flags(),
            t.ctx_ptr,
            abi::timebase_offset_offset::<SYSTEM>() as i32,
        );
        let tb = builder.ins().iadd(cycles_div, tb_off);

        let val = if tbr == 269 {
            let shifted = builder.ins().ushr_imm(tb, 32);
            builder.ins().ireduce(types::I32, shifted)
        } else {
            builder.ins().ireduce(types::I32, tb)
        };

        translator::gpr_store::<SYSTEM>(builder, t.ctx_ptr, instr.rd(), val);
    } else {
        let tbr_v = builder.ins().iconst(types::I32, tbr as i64);
        let call = builder.ins().call(local.read_timebase, &[t.ctx_ptr, tbr_v]);
        let val = builder.inst_results(call)[0];
        translator::gpr_store::<SYSTEM>(builder, t.ctx_ptr, instr.rd(), val);
    }

    t.handled_natively = true;
}

#[inline(always)]
pub fn tw<const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(opcode::TW);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    translator::emit_tw::<SYSTEM>(builder, t.ctx_ptr, instr, t.pc, t.exit_block, local);

    t.handled_natively = true;
}

#[inline(always)]
pub fn twi<const SYSTEM: SystemId>(t: &mut JitTranslator, instr: Instruction) {
    t.op_cycles = crate::gekko::cycles::cycles_for_op(opcode::TWI);
    let (builder, local) = unsafe { parts(t.builder_ptr, t.emit_ctx_ptr) };

    translator::emit_twi::<SYSTEM>(builder, t.ctx_ptr, instr, t.pc, t.exit_block, local);

    t.handled_natively = true;
}

#[cold]
#[inline(never)]
pub fn invalid<const SYSTEM: SystemId>(_t: &mut JitTranslator, _instr: Instruction) {}
