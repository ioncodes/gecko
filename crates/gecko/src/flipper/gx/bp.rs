use super::constants::*;
use super::recorder::MemoryUpdateType;
use super::regs::*;
use super::{GraphicsProcessor, diagnostics, draw, texture};
use crate::host::{CopyFilter, GxAction, RenderSink, TextureKey, TextureLod};
use crate::mmio::{Mmio, RamView};
use crate::system::SystemId;

impl GraphicsProcessor {
    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    pub fn load_bp<const SYSTEM: SystemId>(
        &mut self,
        renderer: &mut dyn RenderSink,
        mmio: &mut Mmio<SYSTEM>,
        data: &[u8],
    ) {
        let idx = data[0] as usize;
        let raw_val = u32::from_be_bytes([0, data[1], data[2], data[3]]);

        let old = self.bp_regs[idx];
        let val = (old & !self.bp_mask) | (raw_val & self.bp_mask);
        self.bp_regs[idx] = val;
        if idx == BP_BP_MASK {
            self.bp_mask = val & 0x00ff_ffff;
        } else {
            self.bp_mask = 0x00ff_ffff;
        }

        #[cfg(feature = "gx-stats")]
        {
            self.stats.bp_writes += 1;
        }

        if !diagnostics::bp_implemented(idx) {
            diagnostics::unimplemented("BP", idx, val);
        }

        let command_write = matches!(
            idx,
            BP_BP_MASK | BP_LOAD_TLUT1 | BP_PRELOAD_MODE | BP_PE_DONE | BP_PE_TOKEN | BP_PE_TOKEN_INT | BP_PE_COPY_CMD
        );
        if val == old && !command_write {
            return;
        }

        tracing::debug!(
            reg_idx = format!("{idx:02X}"),
            value = format!("{val:08X}"),
            "BP register write"
        );

        // Texture descriptor regs (SETMODE0 + SETIMAGE0-3): games write
        // these in arbitrary order (SMG's J3D binds SETIMAGE3 before
        // SETIMAGE0), so snapshotting at any single reg write can pair a new
        // address with a stale size/format. Mark the slot dirty instead;
        // `snapshot_dirty_textures` resolves it right before the next draw,
        // when the full descriptor is consistent.
        let texture_slot = if idx >= BP_TX_SETMODE0_I0 && idx < BP_TX_SETMODE1_I0 + 4 {
            Some((idx - BP_TX_SETMODE0_I0) & 3)
        } else if idx >= BP_TX_SETMODE0_I4 && idx < BP_TX_SETMODE1_I4 + 4 {
            Some(((idx - BP_TX_SETMODE0_I4) & 3) + 4)
        } else if idx >= BP_TX_SETIMAGE0_I0 && idx < BP_TX_SETIMAGE3_I0 + 4 {
            // IMAGE0-3 are four contiguous 4-register blocks (0x88..0x98),
            // each indexed by slot, so `& 3` recovers the slot in any block.
            Some((idx - BP_TX_SETIMAGE0_I0) & 3)
        } else if idx >= BP_TX_SETIMAGE0_I4 && idx < BP_TX_SETIMAGE3_I4 + 4 {
            Some(((idx - BP_TX_SETIMAGE0_I4) & 3) + 4)
        } else {
            None
        };

        if let Some(slot) = texture_slot {
            self.tex_dirty |= 1 << slot;
        }

        // TX_SETTLUT: per-texture-slot binding of the palette (tmem offset +
        // palette pixel format). Layout mirrors TX_SETIMAGE*: slots 0-3 at
        // BP_TX_SETTLUT_I0, slots 4-7 at BP_TX_SETTLUT_I4. Rebinding a TLUT
        // invalidates the cached decode of any paletted texture on that slot,
        // since both palette format and tmem offset feed the decoded pixels.
        let tlut_slot = if idx >= BP_TX_SETTLUT_I0 && idx < BP_TX_SETTLUT_I0 + 4 {
            Some(idx - BP_TX_SETTLUT_I0)
        } else if idx >= BP_TX_SETTLUT_I4 && idx < BP_TX_SETTLUT_I4 + 4 {
            Some(idx - BP_TX_SETTLUT_I4 + 4)
        } else {
            None
        };
        if let Some(slot) = tlut_slot {
            self.cur_tluts[slot] = draw::TlutRef::from_raw(val);
            self.tex_dirty |= 1 << slot;
        }

        // LOADTLUT: writing TLUT1 triggers a copy from main RAM (address in
        // TLUT0, stored pre-shifted by 5) into our palette TMEM. Any paletted
        // texture already bound is now looking at fresh palette bytes.
        // Palettes and preloaded textures share TMEM, so invalidate both.
        if idx == BP_LOAD_TLUT1 {
            self.load_tlut(&mmio.ram_view(), val);
            self.invalidate_tmem();
        }
        if idx == BP_PRELOAD_MODE {
            self.preload_texture(&mmio.ram_view(), PreloadMode::from_raw(val));
        }

        if (BP_SU_SSIZE0..BP_SU_SIZE_END).contains(&idx) {
            self.frame_state_dirty = true;
        }

        // Forward PE render state
        match idx {
            BP_PE_ZMODE => {
                self.cur_zmode = ZMode::from_raw(val);
                renderer.exec(GxAction::SetDepthMode(self.cur_zmode));
            }
            BP_PE_CMODE0 => {
                self.cur_blend_mode = BlendMode::from_raw(val);
                renderer.exec(GxAction::SetBlendMode(self.cur_blend_mode));
            }
            BP_PE_CMODE1 => self.frame_state_dirty = true,
            BP_PE_ZCOMPARE => {
                self.cur_pe_control = PeControl::from_raw(val);
                // early_ztest feeds DrawData::ztex_op
                self.frame_state_dirty = true;
            }
            BP_PE_ALPHA_COMPARE => {
                self.cur_alpha_compare = AlphaCompare::from_raw(val);
                self.frame_state_dirty = true;
                renderer.exec(GxAction::SetAlphaCompare(self.cur_alpha_compare));
            }
            _ => {}
        }

        // TEV color/alpha environment registers (0xC0-0xDF)
        // Even addresses = color env, odd = alpha env
        if idx >= BP_TEV_COLOR_ENV_0 && idx < BP_TEV_COLOR_ENV_0 + 32 {
            self.load_tev_env(idx, val);
            self.frame_state_dirty = true;
        }

        // TEV rasterizer order registers (RAS1_TREF0-7, 0x28-0x2F)
        if idx >= BP_RAS1_TREF0 && idx < BP_RAS1_TREF0 + BP_RAS1_TREF_COUNT {
            self.cur_tev_orders[idx - BP_RAS1_TREF0] = TevOrder::from_raw(val);
            self.frame_state_dirty = true;
        }

        // TEV color registers (0xE0-0xE7): pairs of lo/hi writes
        if idx >= BP_TEV_REGISTERL_0 && idx <= BP_TEV_REGISTERL_0 + 7 {
            self.load_tev_register(idx, val);
            self.frame_state_dirty = true;
        }

        // GEN_MODE, extract num TEV stages + cull mode + num indirect stages
        if idx == BP_GEN_MODE {
            let gen_mode = GenMode::from_raw(val);
            let stages = gen_mode.num_tev_stages() + 1;
            let indirect_stages = gen_mode.num_ind_stages();
            tracing::debug!(
                num_tev_stages = stages,
                num_indirect_stages = indirect_stages,
                "GEN_MODE"
            );
            self.cur_num_tev_stages = stages;
            self.cur_num_indirect_stages = indirect_stages;
            self.konst_dirty = true;
            self.frame_state_dirty = true;
            renderer.exec(GxAction::SetCullMode(gen_mode.cull_mode()));
        }

        // Indirect-matrix rows at 0x06..=0x0E
        if (BP_IND_MTX_A0..=BP_IND_MTX_C2).contains(&idx) {
            let off = idx - BP_IND_MTX_A0;
            let mtx = &mut self.cur_indirect_matrices[off / 3];
            match off % 3 {
                0 => mtx.a = val,
                1 => mtx.b = val,
                _ => mtx.c = val,
            }
            self.frame_state_dirty = true;
        }

        // TODO: BumpIMask is captured for measure but never read on the
        // GPU side. AFAICT it's unused. Dolphin agrees.
        if idx == BP_BUMP_IMASK {
            self.cur_bump_imask = val;
            self.frame_state_dirty = true;
        }

        // Per TEV stage indirect commands at 0x10..=0x1F.
        if idx >= BP_IND_CMD_0 && idx < BP_IND_CMD_0 + BP_IND_CMD_COUNT {
            self.cur_tev_indirect[idx - BP_IND_CMD_0] = TevIndirect::from_raw(val);
            self.frame_state_dirty = true;
        }

        // Indirect texcoord scale pair. SS0 covers indirect stages 0-1,
        // SS1 covers 2-3.
        if idx == BP_RAS1_SS0 {
            self.cur_indirect_scales[0] = Ras1Ss::from_raw(val);
            self.frame_state_dirty = true;
        } else if idx == BP_RAS1_SS1 {
            self.cur_indirect_scales[1] = Ras1Ss::from_raw(val);
            self.frame_state_dirty = true;
        }

        if idx == BP_RAS1_IREF {
            self.cur_indirect_refs = Ras1IRef::from_raw(val);
            self.frame_state_dirty = true;
        }

        // TEV KSEL (constant color selection) registers: recalculate konst colors
        if idx >= BP_TEV_KSEL_0 && idx <= BP_TEV_KSEL_0 + 7 {
            self.konst_dirty = true;
            self.frame_state_dirty = true;
        }

        // Z-texture state: bias (ZTEX1) + type/op (ZTEX2). Op != 0 makes the
        // TEV replace/offset the fragment depth with a value decoded from the
        // last texture lookup (SMG clears its EFB depth this way).
        if idx == BP_TEV_ZTEX1 || idx == BP_TEV_ZTEX2 {
            self.frame_state_dirty = true;
        }

        // TEV color register writes also affect konst colors
        if idx >= BP_TEV_REGISTERL_0 && idx <= BP_TEV_REGISTERL_0 + 7 {
            self.konst_dirty = true;
            self.frame_state_dirty = true;
        }

        // PE finish
        if idx == BP_PE_DONE && (val & BP_PE_DONE_FINISH_BIT) != 0 {
            self.raise_interrupt = true;
            self.flush_recorder_efb_writebacks(renderer, mmio);
        }

        // PE token (0x47): store token value only
        if idx == BP_PE_TOKEN {
            self.pending_token = (val & 0xFFFF) as u16;
            self.token_dirty = true;
            self.flush_recorder_efb_writebacks(renderer, mmio);
        }

        // PE token interrupt (0x48): store token value + raise interrupt
        if idx == BP_PE_TOKEN_INT {
            tracing::debug!(token = val & 0xFFFF, "PE token interrupt raised");
            self.pending_token = (val & 0xFFFF) as u16;
            self.token_dirty = true;
            self.raise_token_interrupt = true;
            self.flush_recorder_efb_writebacks(renderer, mmio);
        }

        // Scissor registers (BP 0x20 = TL, 0x21 = BR, 0x59 = OFFSET).
        // An offset change also affects the effective viewport, so we refresh
        // both when the offset register is written.
        if idx == BP_SU_SCIS_TL || idx == BP_SU_SCIS_BR {
            self.recompute_scissor();
            renderer.exec(GxAction::SetScissor(self.cur_scissor));
        } else if idx == BP_SU_SCIS_OFFSET {
            self.recompute_scissor_offset();
            self.recompute_scissor();
            self.rebuild_viewport();
            renderer.exec(GxAction::SetScissor(self.cur_scissor));
            renderer.exec(GxAction::SetViewport(self.cur_viewport));
        }

        // EFB copy trigger (BP 0x52)
        if idx == BP_PE_COPY_CMD {
            self.efb_copy(renderer, &mmio.ram_view(), val);
        }
    }

    fn snapshot_texture(&mut self, renderer: &mut dyn RenderSink, ram: &RamView<'_>, slot: usize, image3_val: u32) {
        let image0 =
            TxSetImage0::from_raw(self.bp_regs[self::tx_slot_reg(BP_TX_SETIMAGE0_I0, BP_TX_SETIMAGE0_I4, slot)]);
        let image3 = TxSetImage3::from_raw(image3_val);
        let mode0 = TxSetMode0::from_raw(self.bp_regs[self::tx_slot_reg(BP_TX_SETMODE0_I0, BP_TX_SETMODE0_I4, slot)]);
        let mode1 = TxSetMode1::from_raw(self.bp_regs[self::tx_slot_reg(BP_TX_SETMODE1_I0, BP_TX_SETMODE1_I4, slot)]);

        let width = (image0.width() + 1) as u32;
        let height = (image0.height() + 1) as u32;
        let ram_addr = image3.ram_addr();
        let format = image0.format();

        tracing::debug!(
            slot,
            width,
            height,
            format = format!("{:?}", format),
            ram_addr = format!("{ram_addr:#010X}"),
            wrap_s = format!("{:?}", mode0.wrap_s()),
            wrap_t = format!("{:?}", mode0.wrap_t()),
            "texture descriptor updated"
        );

        let tlut = self.cur_tluts[slot];
        let palette = slot_palette(&self.tmem, tlut.tmem_offset);

        // Cache id mixes a hash of the bound palette content + tlut identity
        // into the high 32 bits so each distinct palette state for a CI*
        // texture lands in its own renderer cache slot. Without that, games
        // (FFCC title logo) that load several palettes per frame at the same
        // tmem_offset would silently let the latest load clobber the earlier
        // ones, since bind groups are built lazily and resolve to whichever
        // GPU texture is current at render-pass time.
        let mipmapped = mode0.min_filter().uses_mipmaps();
        let mip_levels = texture::mip_level_count(width, height, mode0.min_filter(), mode1.max_lod());
        let lod_key = if mipmapped { mip_levels } else { 0 };
        let preloaded = self.texture_is_preloaded(slot);
        let mut cache_id = self::texture_cache_id(ram_addr, format, tlut, palette, lod_key);

        // Resolve the texture's raw bytes once, against MEM1 or MEM2. If the
        // address doesn't fall in either bank, leave the slot's last binding
        // alone but skip the decode (the renderer will keep its previous
        // texture for this id).
        let raw_size = texture::mip_data_size(width, height, format, mip_levels);
        let tmem_bytes;
        let (tex_slice, generation) = if preloaded {
            let [even, odd] = self.texture_tmem_bases(slot);
            // Preloaded descriptors may leave IMAGE3 stale or share it among
            // unrelated textures. Keep these out of RAM/EFB cache entries.
            cache_id.ram_addr = 0x8000_0000 | even as u32;
            cache_id.variant ^= (odd as u32).wrapping_mul(0x85eb_ca6b);
            tmem_bytes = self.preloaded_texture_bytes(slot, width, height, format, mip_levels);
            (tmem_bytes.as_deref(), self.tmem_generation)
        } else {
            let generation = ram.range_generation(ram_addr, raw_size).unwrap_or(u64::MAX);
            (ram.slice(ram_addr, raw_size), generation)
        };

        if !preloaded
            && tex_slice.is_some()
            && let Some(rec) = self.recorder.as_deref_mut()
        {
            rec.use_memory(ram, ram_addr as u32, raw_size, MemoryUpdateType::TextureMap);
        }

        let gpu_copy =
            !preloaded && self.is_pending_gpu_copy(renderer, ram_addr as u32, width, height, format, mip_levels);
        let changed = !gpu_copy
            && match tex_slice {
                Some(tex) => self::texture_data_changed(
                    &mut self.texture_hashes,
                    tex,
                    cache_id,
                    palette,
                    tlut,
                    generation,
                    (width, height, format, mip_levels),
                ),
                None => {
                    tracing::warn!(
                        addr = format!("{ram_addr:#010X}"),
                        raw_size,
                        "texture: address not mapped to MEM1/MEM2, skipping decode"
                    );

                    false
                }
            };

        if gpu_copy && format == draw::TextureFormat::CI8 {
            renderer.exec(GxAction::LoadEfbPalette {
                id: cache_id,
                width,
                height,
                palette: Box::new(std::array::from_fn(|i| {
                    texture::palette_lookup(palette, i, tlut.format)
                })),
            });
        } else if gpu_copy {
            renderer.exec(GxAction::LoadTexture {
                id: cache_id,
                width,
                height,
                fmt: format,
                mip_levels,
                data: None,
            });
        }

        if changed {
            #[cfg(feature = "gx-stats")]
            {
                self.stats.texture_loads += 1;
            }

            renderer.exec(GxAction::LoadTexture {
                id: cache_id,
                width,
                height,
                fmt: format,
                mip_levels,
                data: Some(texture::EncodedTexture {
                    mipmaps_enabled: mipmapped,
                    bytes: tex_slice.unwrap().to_vec(),
                    palette: palette[..format.palette_entries().min(palette.len())].to_vec(),
                    tlut_format: tlut.format,
                }),
            });
        }

        self.cur_textures[slot] = Some(draw::TextureDescriptor {
            ram_addr,
            width,
            height,
            format,
            wrap_s: mode0.wrap_s(),
            wrap_t: mode0.wrap_t(),
            mag_filter: mode0.mag_filter(),
            min_filter: mode0.min_filter(),
        });

        renderer.exec(GxAction::SetTexture {
            slot,
            id: cache_id,
            wrap_s: mode0.wrap_s(),
            wrap_t: mode0.wrap_t(),
            mag_filter: mode0.mag_filter(),
            min_filter: mode0.min_filter(),
            lod: if mipmapped {
                TextureLod {
                    min: mode1.min_lod().min(mode1.max_lod()),
                    max: mode1.max_lod(),
                    bias: mode0.lod_bias() as i8,
                }
            } else {
                TextureLod::default()
            },
        });
    }

    fn is_pending_gpu_copy(
        &self,
        renderer: &dyn RenderSink,
        addr: u32,
        width: u32,
        height: u32,
        format: draw::TextureFormat,
        mip_levels: u32,
    ) -> bool {
        mip_levels == 1 && self.recorder.is_none() && renderer.has_pending_efb_texture(addr, width, height, format)
    }

    pub(crate) fn texture_mip_levels(&self, slot: usize) -> u32 {
        let image =
            TxSetImage0::from_raw(self.bp_regs[self::tx_slot_reg(BP_TX_SETIMAGE0_I0, BP_TX_SETIMAGE0_I4, slot)]);
        let mode0 = TxSetMode0::from_raw(self.bp_regs[self::tx_slot_reg(BP_TX_SETMODE0_I0, BP_TX_SETMODE0_I4, slot)]);
        let mode1 = TxSetMode1::from_raw(self.bp_regs[self::tx_slot_reg(BP_TX_SETMODE1_I0, BP_TX_SETMODE1_I4, slot)]);
        texture::mip_level_count(
            u32::from(image.width()) + 1,
            u32::from(image.height()) + 1,
            mode0.min_filter(),
            mode1.max_lod(),
        )
    }

    pub fn refresh_bound_textures(&mut self, renderer: &mut dyn RenderSink, ram: &RamView<'_>) {
        for slot in 0..self.cur_textures.len() {
            if self.cur_textures[slot].is_none() {
                continue;
            }

            let image3_val = self.bp_regs[self::tx_slot_reg(BP_TX_SETIMAGE3_I0, BP_TX_SETIMAGE3_I4, slot)];
            self.snapshot_texture(renderer, ram, slot, image3_val);
        }
    }

    pub fn resend_render_state(&self, renderer: &mut dyn RenderSink) {
        renderer.exec(GxAction::SetProjection {
            matrix: self.projection.0,
            is_perspective: self.xf_mem[XF_PROJECTION_END] == 0,
        });
        renderer.exec(GxAction::SetViewport(self.cur_viewport));
        renderer.exec(GxAction::SetScissor(self.cur_scissor));
        renderer.exec(GxAction::SetDepthMode(self.cur_zmode));
        renderer.exec(GxAction::SetBlendMode(self.cur_blend_mode));
        renderer.exec(GxAction::SetAlphaCompare(self.cur_alpha_compare));
        renderer.exec(GxAction::SetCullMode(
            GenMode::from_raw(self.bp_regs[BP_GEN_MODE]).cull_mode(),
        ));
    }

    /// Resolve every slot whose descriptor regs changed since the last
    /// snapshot. Called right before each draw call, when SETMODE0 +
    /// SETIMAGE0-3 + SETTLUT are guaranteed to describe one consistent
    /// texture regardless of the order the game wrote them in.
    pub fn snapshot_dirty_textures(&mut self, renderer: &mut dyn RenderSink, ram: &RamView<'_>) {
        while self.tex_dirty != 0 {
            let slot = self.tex_dirty.trailing_zeros() as usize;
            self.tex_dirty &= !(1 << slot);

            let image3_val = self.bp_regs[self::tx_slot_reg(BP_TX_SETIMAGE3_I0, BP_TX_SETIMAGE3_I4, slot)];
            self.snapshot_texture(renderer, ram, slot, image3_val);
        }
    }

    pub(crate) fn dirty_texture_overlaps_efb_writeback<const SYSTEM: crate::system::SystemId>(
        &self,
        mmio: &Mmio<SYSTEM>,
        renderer: &dyn RenderSink,
    ) -> bool {
        let mut dirty = self.tex_dirty;

        while dirty != 0 {
            let slot = dirty.trailing_zeros() as usize;
            dirty &= !(1 << slot);
            if self.texture_is_preloaded(slot) {
                continue;
            }

            let image0 =
                TxSetImage0::from_raw(self.bp_regs[self::tx_slot_reg(BP_TX_SETIMAGE0_I0, BP_TX_SETIMAGE0_I4, slot)]);
            let image3 =
                TxSetImage3::from_raw(self.bp_regs[self::tx_slot_reg(BP_TX_SETIMAGE3_I0, BP_TX_SETIMAGE3_I4, slot)]);
            let width = (image0.width() + 1) as u32;
            let height = (image0.height() + 1) as u32;
            let mip_levels = self.texture_mip_levels(slot);
            let len = texture::mip_data_size(width, height, image0.format(), mip_levels);

            if self.is_pending_gpu_copy(
                renderer,
                image3.ram_addr() as u32,
                width,
                height,
                image0.format(),
                mip_levels,
            ) {
                continue;
            }

            if mmio.efb_writeback_needed(image3.ram_addr() as u32, len) {
                return true;
            }
        }

        false
    }

    fn load_tev_env(&mut self, idx: usize, val: u32) {
        let stage = (idx - BP_TEV_COLOR_ENV_0) / 2;
        if idx % 2 == 0 {
            let env = TevColorEnv::from_raw(val);
            tracing::debug!(
                stage,
                a = format!("{:?}", env.a()),
                b = format!("{:?}", env.b()),
                c = format!("{:?}", env.c()),
                d = format!("{:?}", env.d()),
                bias = format!("{:?}", env.bias()),
                sub = env.sub(),
                scale = format!("{:?}", env.scale()),
                dest = format!("{:?}", env.dest()),
                "TEV color env"
            );
            self.cur_tev_color_env[stage] = env;
        } else {
            let env = TevAlphaEnv::from_raw(val);
            tracing::debug!(
                stage,
                a = format!("{:?}", env.a()),
                b = format!("{:?}", env.b()),
                c = format!("{:?}", env.c()),
                d = format!("{:?}", env.d()),
                bias = format!("{:?}", env.bias()),
                sub = env.sub(),
                scale = format!("{:?}", env.scale()),
                dest = format!("{:?}", env.dest()),
                "TEV alpha env"
            );
            self.cur_tev_alpha_env[stage] = env;
        }
    }

    fn load_tev_register(&mut self, idx: usize, val: u32) {
        let reg_idx = (idx - BP_TEV_REGISTERL_0) / 2;
        if idx % 2 == 0 {
            let reg = TevRegisterL::from_raw(val);
            tracing::debug!(
                reg_idx,
                r = reg.r(),
                a = reg.a(),
                reg_type = format!("{:?}", reg.reg_type()),
                "TEV register lo"
            );
            match reg.reg_type() {
                TevRegType::Color => self.cur_tev_color_regs_lo[reg_idx] = reg,
                TevRegType::Constant => self.cur_tev_const_regs_lo[reg_idx] = reg,
            }
        } else {
            let reg = TevRegisterH::from_raw(val);
            tracing::debug!(
                reg_idx,
                g = reg.g(),
                b = reg.b(),
                reg_type = format!("{:?}", reg.reg_type()),
                "TEV register hi"
            );
            match reg.reg_type() {
                TevRegType::Color => self.cur_tev_color_regs_hi[reg_idx] = reg,
                TevRegType::Constant => self.cur_tev_const_regs_hi[reg_idx] = reg,
            }
        }
    }

    #[cfg_attr(feature = "hotpath", hotpath::measure)]
    fn efb_copy(&mut self, renderer: &mut dyn RenderSink, ram: &RamView<'_>, trigger: u32) {
        let src = EfbCopySrc::from_raw(self.bp_regs[BP_PE_COPY_SRC]);
        let dims = EfbCopyDims::from_raw(self.bp_regs[BP_PE_COPY_DIMS]);
        let src_x = src.left() as u32;
        let src_y = src.top() as u32;
        let src_w = dims.width_minus1() as u32 + 1;
        let src_h = dims.height_minus1() as u32 + 1;

        let dest_addr = EfbCopyDst::from_raw(self.bp_regs[BP_PE_COPY_DST]).addr();
        let dest_stride = EfbCopyDstStride::from_raw(self.bp_regs[BP_PE_COPY_DST_STRIDE]).stride_bytes();

        let cmd = PeCopyCmd::from_raw(trigger);
        let filter = CopyFilter::from_registers(
            CopyFilter0::from_raw(self.bp_regs[BP_PE_COPY_FILTER0]),
            CopyFilter1::from_raw(self.bp_regs[BP_PE_COPY_FILTER1]),
            cmd,
        );
        let copy_to_xfb = cmd.copy_to_xfb();
        let clear = cmd.clear();
        let half = cmd.half();

        let clear_ar = PeClearAr::from_raw(self.bp_regs[BP_PE_COPY_CLEAR_AR]);
        let clear_gb = PeClearGb::from_raw(self.bp_regs[BP_PE_COPY_CLEAR_GB]);
        let a = clear_ar.alpha() as f32 / 255.0;
        let r = clear_ar.red() as f32 / 255.0;
        let g = clear_gb.green() as f32 / 255.0;
        let b = clear_gb.blue() as f32 / 255.0;

        let clear_z = PeClearZ::from_raw(self.bp_regs[BP_PE_COPY_CLEAR_Z]).z() as f32 / DEPTH_24_BIT_RANGE;

        tracing::debug!(
            src_x,
            src_y,
            src_w,
            src_h,
            dest_addr = format!("{dest_addr:#010X}"),
            dest_stride,
            copy_to_xfb,
            clear,
            half,
            "EFB copy triggered"
        );

        if copy_to_xfb {
            let yscale_reg = DispCopyYScale::from_raw(self.bp_regs[BP_PE_COPY_YSCALE]).scale() as f32;
            let y_scale = if cmd.scale_invert() {
                if yscale_reg == 0.0 { 1.0 } else { 256.0 / yscale_reg }
            } else {
                yscale_reg / 256.0
            };
            let y_scale = if y_scale.is_finite() && y_scale > 0.0 {
                y_scale
            } else {
                1.0
            };
            let dst_h = (1.0 + dims.height_minus1() as f32 * y_scale).floor().max(1.0) as u32;
            let gamma = match cmd.gamma() {
                0 => 1.0,
                1 => 1.7,
                2 | 3 => 2.2,
                _ => 1.0,
            };

            // XFB copy: record the destination region for present_xfb() and
            // tell the renderer to snapshot the EFB now. Textures are keyed
            // by destination address so each buffer's snapshot persists
            // across frames.
            self.xfb_copy_seq += 1;
            let copy_seq = self.xfb_copy_seq;
            let present_seq = self.xfb_present_seq;
            let first_seq = self.xfb_regions.get(&dest_addr).map_or(copy_seq, |r| r.first_seq);

            // Mirror execute_copy_xfb's width/height clamp so we never register
            // a deferred writeback range that the backend will skip. YUYV 4:2:2
            // packs two pixels per 4-byte macropixel, so the written width is
            // rounded down to an even number of pixels.
            let copy_w = src_w.min(EFB_WIDTH.saturating_sub(src_x)) & !1;
            let copy_h = src_h.min(EFB_HEIGHT.saturating_sub(src_y));
            let writeback = self.xfb_to_ram && copy_w >= 2 && copy_h > 0 && dst_h > 0 && dest_stride > 0;

            // With a writeback the region tracks exactly the bytes it writes,
            // so its hash can be refreshed after the flush. Otherwise keep the
            // copy's own width, as before --xfb-to-ram existed.
            let region_w = if writeback { copy_w } else { src_w };
            self.xfb_regions.insert(
                dest_addr,
                super::XfbRegion {
                    stride: dest_stride,
                    first_seq,
                    copy_seq,
                    seen_present_seq: present_seq,
                    ram_hash: super::XfbRegion::hash_ram(ram, dest_addr, dest_stride, region_w, dst_h),
                    width: region_w,
                    height: dst_h,
                },
            );

            self.xfb_dirty = true;

            if let Some(rec) = self.recorder.as_deref_mut() {
                rec.note_xfb_copy();
            }

            if writeback {
                let len = super::XfbRegion::ram_len(dest_stride, copy_w, dst_h);
                self.pending_efb_writeback_ranges.push((dest_addr, len));
            }

            renderer.exec(GxAction::CopyXfb {
                filter,
                id: dest_addr,
                src_x,
                src_y,
                src_w,
                src_h,
                dst_h,
                stride: dest_stride,
                gamma,
                clear,
                clear_color: [r, g, b, a],
                clear_z,
                color_update: self.cur_blend_mode.color_update(),
                alpha_update: self.cur_blend_mode.alpha_update(),
                z_update: self.cur_zmode.update_enable(),
                alpha_supported: self.cur_pe_control.pixel_format().has_alpha(),
                writeback,
            });
        } else {
            let copy_format = cmd.copy_format();
            // Per Dolphin BPFunctions::ClearScreen: the `clear` bit only
            // affects channels whose write mask is currently enabled.
            // Carry the masks along so the backend can gate correctly.
            let color_update = self.cur_blend_mode.color_update();
            let alpha_update = self.cur_blend_mode.alpha_update();
            let z_update = self.cur_zmode.update_enable();

            let depth_copy = self.cur_pe_control.pixel_format().is_depth_only();

            let resolved = if depth_copy {
                texture::CopyFormat::from_u8_depth(copy_format)
            } else {
                texture::CopyFormat::from_u8_color(copy_format)
            };

            if let Some(fmt) = resolved {
                let (w, h) = if half { (src_w / 2, src_h / 2) } else { (src_w, src_h) };
                let row_bytes = texture::encoded_row_bytes(w, fmt);
                let row_count = texture::encoded_row_count(h, fmt);

                if row_count > 0 {
                    let len = (row_count - 1) * dest_stride as usize + row_bytes;
                    self.pending_efb_writeback_ranges.push((dest_addr, len));

                    if let Some(rec) = self.recorder.as_deref_mut()
                        && rec.is_recording()
                    {
                        rec.note_efb_copy(dest_addr, len);
                    }
                }
            }
            renderer.exec(GxAction::CopyEfbToTexture {
                filter,
                dest_addr,
                src_x,
                src_y,
                src_w,
                src_h,
                copy_format,
                mipmap: half,
                stride: dest_stride,
                clear,
                clear_color: [r, g, b, a],
                clear_z,
                color_update,
                alpha_update,
                z_update,
                alpha_supported: self.cur_pe_control.pixel_format().has_alpha(),
                depth_copy,
                is_intensity: cmd.intensity_fmt(),
            });

            // Drop cached hashes for this ram_addr (any TLUT variant) so the
            // next snapshot at this address re decodes once the deferred
            // RAM writeback lands.
            self.texture_hashes.retain(|k, _| k.ram_addr != dest_addr);
        }
    }

    fn flush_recorder_efb_writebacks<const SYSTEM: SystemId>(
        &mut self,
        renderer: &mut dyn RenderSink,
        mmio: &mut Mmio<SYSTEM>,
    ) {
        if self.recorder.is_none() {
            return;
        }
        if !self.xfb_to_ram {
            renderer.flush_efb_copies(&mut mmio.ram_view_mut());
            self.sync_recorder_efb_shadow(&mmio.ram_view());
            return;
        }
        // With --xfb-to-ram, track which ranges this flush writes, so only
        // those XFB regions are re-hashed and present_xfb does not mistake
        // our writeback for a CPU overwrite.
        self.defer_pending_efb_writebacks(mmio);
        renderer.flush_efb_copies(&mut mmio.ram_view_mut());
        self.refresh_flushed_xfb_hashes(mmio);
        mmio.clear_deferred_efb_writebacks();
        self.sync_recorder_efb_shadow(&mmio.ram_view());
    }

    fn sync_recorder_efb_shadow(&mut self, ram: &RamView<'_>) {
        if let Some(rec) = self.recorder.as_deref_mut()
            && rec.is_recording()
        {
            rec.flush_efb_shadow(ram);
        }
    }

    fn recompute_scissor(&mut self) {
        let tl = SuScisRect::from_raw(self.bp_regs[BP_SU_SCIS_TL]);
        let br = SuScisRect::from_raw(self.bp_regs[BP_SU_SCIS_BR]);

        let tl_x = tl.x() as i32 - 342;
        let tl_y = tl.y() as i32 - 342;
        let br_x = br.x() as i32 - 342 + 1; // BR is inclusive
        let br_y = br.y() as i32 - 342 + 1;

        // BP_SU_SCIS_OFFSET shifts the scissor (and viewport) origin in the
        // EFB. Games use it for tiled rendering: the logical scissor stays
        // the same, but the offset moves where that rectangle lands.
        let eff_tl_x = tl_x - self.cur_scissor_offset_x;
        let eff_tl_y = tl_y - self.cur_scissor_offset_y;
        let eff_br_x = br_x - self.cur_scissor_offset_x;
        let eff_br_y = br_y - self.cur_scissor_offset_y;

        let x = eff_tl_x.max(0) as u32;
        let y = eff_tl_y.max(0) as u32;
        let x2 = (eff_br_x.max(0) as u32).min(EFB_WIDTH);
        let y2 = (eff_br_y.max(0) as u32).min(EFB_HEIGHT);

        self.cur_scissor = draw::Scissor {
            x,
            y,
            w: x2.saturating_sub(x),
            h: y2.saturating_sub(y),
        };
    }

    fn recompute_scissor_offset(&mut self) {
        let reg = SuScisOffset::from_raw(self.bp_regs[BP_SU_SCIS_OFFSET]);
        self.cur_scissor_offset_x = reg.x() as i32 * 2 - 342;
        self.cur_scissor_offset_y = reg.y() as i32 * 2 - 342;
    }
}

/// Texture slot to BP register index: slots 0-3 live at `base_i0`, slots 4-7
/// at `base_i4` (TX_SETMODE*/TX_SETIMAGE*/TX_SETTLUT all share this layout).
#[inline(always)]
pub(super) fn tx_slot_reg(base_i0: usize, base_i4: usize, slot: usize) -> usize {
    if slot < 4 { base_i0 + slot } else { base_i4 + (slot - 4) }
}

fn slot_palette(tmem: &[u16], tmem_offset: u16) -> &[u16] {
    let base = (tmem_offset as usize) * TLUT_ENTRIES_PER_UNIT;
    tmem.get(base..).unwrap_or(&[])
}

/// Mint the renderer cache key for the given texture binding.
///
/// `variant` combines the mip count with a 32-bit hash of
/// `(palette content, tlut.format, tmem_offset)` for paletted (CI*) formats so the
/// same RAM index stream sampled through different palettes lands
/// in distinct cache slots. FFCC's title-logo fade animation alternates
/// between palettes at a fixed `tmem_offset`; without the variant in the
/// key, later uploads would silently overwrite earlier ones in the
/// renderer's cache and bind groups built at render-pass time would all
/// resolve to whichever decode landed last.
#[inline(always)]
fn texture_cache_id(
    ram_addr: usize,
    format: draw::TextureFormat,
    tlut: draw::TlutRef,
    palette: &[u16],
    lod_key: u32,
) -> TextureKey {
    let variant = if format.is_paletted() {
        let palette_bytes: &[u8] = bytemuck::cast_slice(&palette[..format.palette_entries().min(palette.len())]);
        let mut h = twox_hash::xxhash3_64::Hasher::oneshot(palette_bytes);
        h ^= tlut.format as u64;
        h ^= (tlut.tmem_offset as u64) << 8;
        // Fold the 64-bit hash to 32 bits.
        (h ^ (h >> 32)) as u32
    } else {
        0
    };
    TextureKey {
        ram_addr: ram_addr as u32,
        variant: variant ^ lod_key.wrapping_mul(0x9e37_79b9),
    }
}

/// Returns `true` when the raw texture data in `tex` differs from the last
/// hash recorded for this cache key. `tex` is the already resolved slice for
/// the texture (caller has already mapped MEM1/MEM2). The hash is keyed by
/// `cache_id` so paletted textures bound with multiple TLUTs are tracked
/// independently.
fn texture_data_changed(
    hashes: &mut rustc_hash::FxHashMap<TextureKey, texture::TextureHash>,
    tex: &[u8],
    cache_id: TextureKey,
    palette: &[u16],
    tlut: draw::TlutRef,
    memory_generation: u64,
    layout: (u32, u32, draw::TextureFormat, u32),
) -> bool {
    let format = layout.2;
    if hashes
        .get(&cache_id)
        .is_some_and(|prev| prev.generation == memory_generation && prev.layout == layout)
    {
        return false;
    }

    let mut hash = twox_hash::xxhash3_64::Hasher::oneshot(tex);
    if format.is_paletted() {
        let palette_bytes: &[u8] = bytemuck::cast_slice(&palette[..format.palette_entries().min(palette.len())]);
        hash ^= twox_hash::xxhash3_64::Hasher::oneshot(palette_bytes);
        // Palette pixel format is part of the visual state too, so fold it
        // into the hash or a format switch alone wouldn't force a redecode.
        hash ^= tlut.format as u64;
    }

    let prev = hashes.insert(
        cache_id,
        texture::TextureHash {
            hash,
            generation: memory_generation,
            layout,
        },
    );
    prev.is_none_or(|prev| prev.hash != hash || prev.layout != layout)
}

impl GraphicsProcessor {
    /// Service a write to BP_LOAD_TLUT1: pulls `count * 16` big-endian u16
    /// palette entries from main RAM (source address is BP_LOAD_TLUT0 << 5)
    /// into palette TMEM starting at `tmem_offset * 256`. The source address
    /// can fall in either MEM1 or MEM2 on Wii titles.
    fn load_tlut(&mut self, ram: &RamView<'_>, load_val: u32) {
        let load = LoadTlut1::from_raw(load_val);
        let tmem_offset = usize::from(load.tmem_offset());
        let count = usize::from(load.count());
        let ram_base = PreloadAddress::from_raw(self.bp_regs[BP_LOAD_TLUT0]).byte_address();
        let entries = count * TLUT_LOAD_ENTRIES_PER_UNIT;
        let byte_count = entries * 2;
        let dst_base = tmem_offset * TLUT_ENTRIES_PER_UNIT;

        if entries == 0 {
            return;
        }
        let Some(src) = ram.slice(ram_base, byte_count) else {
            tracing::warn!(
                ram_base = format!("{ram_base:#010X}"),
                byte_count,
                "LOADTLUT: source address not mapped to MEM1/MEM2, skipping"
            );
            return;
        };

        // FIFO recorder: capture the palette's source RAM so the replayed
        // LOADTLUT reads the same bytes.
        if let Some(rec) = self.recorder.as_deref_mut() {
            rec.use_memory(ram, ram_base as u32, byte_count, MemoryUpdateType::Tmem);
        }
        if dst_base.saturating_add(entries) > self.tmem.len() {
            tracing::warn!(
                dst_base,
                entries,
                tmem_limit = self.tmem.len(),
                "LOADTLUT: destination palette range OOB, skipping"
            );
            return;
        }

        self.write_tmem(dst_base * 2, src);

        tracing::debug!(ram_base = format!("{ram_base:#010X}"), tmem_offset, entries, "LOADTLUT");
    }
}
