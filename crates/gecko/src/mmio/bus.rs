use crate::flipper::pi::InterruptFlag;
use crate::gekko::instruction::opcode;
use crate::gekko::spr::{BatLower, BatUpper, Hid0};
#[cfg(feature = "hooks")]
use crate::hooks::HookFlags;
use crate::mmio::constants::{
    AI_BASE, AI_END, CP_BASE, CP_END, DI_BASE, DI_END, DSP_BASE, DSP_END, EFB_DEPTH_BASE, EFB_DEPTH_END,
    EXI_ALIAS_BASE, EXI_ALIAS_END, EXI_BASE, EXI_END, GX_FIFO_BASE, GX_FIFO_END, HOLLYWOOD_COMPAT_BASE,
    HOLLYWOOD_COMPAT_END, HOLLYWOOD_GPIO_ARM_BASE, HOLLYWOOD_GPIO_ARM_END, HOLLYWOOD_GPIO_PPC_BASE,
    HOLLYWOOD_GPIO_PPC_END, HOLLYWOOD_IRQ_ALIAS_BASE, HOLLYWOOD_IRQ_ALIAS_END, HOLLYWOOD_IRQ_BASE, HOLLYWOOD_IRQ_END,
    HOLLYWOOD_PLL_AI_BASE, HOLLYWOOD_PLL_AI_END, HW_HOLLYWOOD_BASE, HW_HOLLYWOOD_END, HW_REG_BASE, HW_REG_END,
    IPC_ALIAS_BASE, IPC_ALIAS_END, IPC_BASE, IPC_END, MEM2_BASE, MEM2_END, MI_BASE, MI_END, PE_BASE, PE_END, PI_BASE,
    PI_END, RAM_END, SI_BASE, SI_END, UNCACHED_ALIAS, VI_BASE, VI_END,
};
use crate::mmio::data_cache::{LINE_BYTES, is_cached_ram};
use crate::system::{System, SystemId, WII};

const BAT_BLOCK_SHIFT: u32 = 17;

macro_rules! bus_read_hooks {
    ($self:ident, $addr:ident, $phys:ident, $size:literal, $body:expr) => {{
        #[cfg(feature = "hooks")]
        if $self.hook_flags.contains(HookFlags::BUS_READ_PRE) {
            if $self.hook_filters.bus_read_pre.matches($addr, $phys) {
                if let Some(mut host) = $self.hook_host.take() {
                    if let Some(val) = host.on_bus_read_pre($self, $addr, $phys, $size) {
                        $self.sync_pending_hook_state(host.as_mut());
                        $self.hook_host = Some(host);
                        return val as _;
                    }
                    $self.sync_pending_hook_state(host.as_mut());
                    $self.hook_host = Some(host);
                }
            }
        }

        #[allow(unused_mut)]
        let mut result = $body;

        #[cfg(feature = "hooks")]
        if $self.hook_flags.contains(HookFlags::BUS_READ_POST) {
            if $self.hook_filters.bus_read_post.matches($addr, $phys) {
                if let Some(mut host) = $self.hook_host.take() {
                    result = host.on_bus_read_post($self, $addr, $phys, $size, result as u32) as _;
                    $self.sync_pending_hook_state(host.as_mut());
                    $self.hook_host = Some(host);
                }
            }
        }

        result
    }};
}

macro_rules! bus_write_hooks {
    ($self:ident, $addr:ident, $phys:ident, $size:literal, $val:ident, $body:expr) => {{
        #[cfg(feature = "hooks")]
        let $val = if $self.hook_flags.contains(HookFlags::BUS_WRITE_PRE) {
            if $self.hook_filters.bus_write_pre.matches($addr, $phys) {
                if let Some(mut host) = $self.hook_host.take() {
                    let v = host.on_bus_write_pre($self, $addr, $phys, $size, $val as u32) as _;
                    $self.sync_pending_hook_state(host.as_mut());
                    $self.hook_host = Some(host);
                    v
                } else {
                    $val
                }
            } else {
                $val
            }
        } else {
            $val
        };

        $body;

        #[cfg(feature = "hooks")]
        if $self.hook_flags.contains(HookFlags::BUS_WRITE_POST) {
            if $self.hook_filters.bus_write_post.matches($addr, $phys) {
                if let Some(mut host) = $self.hook_host.take() {
                    host.on_bus_write_post($self, $addr, $phys, $size, $val as u32);
                    $self.sync_pending_hook_state(host.as_mut());
                    $self.hook_host = Some(host);
                }
            }
        }
    }};
}

impl<const SYSTEM: SystemId> System<SYSTEM> {
    pub(crate) fn uses_data_cache(&self, ea: u32, phys: u32) -> bool {
        if self.mmio.data_cache.is_none() || !is_cached_ram(phys) {
            return false;
        }

        let control = Hid0::from_raw(self.gekko.spr.hid0);
        if !control.data_cache_enable() {
            return false;
        }

        assert!(
            !control.data_cache_lock(),
            "unsupported locked data cache at {ea:#010X}"
        );

        if !self.gekko.msr.dr() {
            return true;
        }

        for (upper, lower) in self.data_bats() {
            let upper = BatUpper::from_raw(upper);
            let valid = if self.gekko.msr.pr() {
                upper.user_valid()
            } else {
                upper.supervisor_valid()
            };

            let block = !upper.block_length();
            if !valid || (ea >> BAT_BLOCK_SHIFT) & block != upper.effective_page() & block {
                continue;
            }

            let lower = BatLower::from_raw(lower);
            if lower.cache_inhibited() {
                return false;
            }

            assert!(
                !lower.write_through(),
                "unsupported write-through data BAT at {ea:#010X}"
            );

            return true;
        }

        ea & UNCACHED_ALIAS != UNCACHED_ALIAS
    }

    #[inline(always)]
    fn data_bats(&self) -> [(u32, u32); 8] {
        let spr = &self.gekko.spr;
        let mut bats = [
            (spr.dbat0u, spr.dbat0l),
            (spr.dbat1u, spr.dbat1l),
            (spr.dbat2u, spr.dbat2l),
            (spr.dbat3u, spr.dbat3l),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
        ];

        if SYSTEM == WII {
            bats[4] = (spr.dbat4u, spr.dbat4l);
            bats[5] = (spr.dbat5u, spr.dbat5l);
            bats[6] = (spr.dbat6u, spr.dbat6l);
            bats[7] = (spr.dbat7u, spr.dbat7l);
        }

        bats
    }

    pub(crate) fn data_cache_instruction(&mut self, ea: u32, op: usize) {
        let (writeback, invalidate) = match op {
            opcode::DCBF => (true, true),
            opcode::DCBST => (true, false),
            opcode::DCBI => (false, true),
            _ => unreachable!("opcode {op} is not a data cache block instruction"),
        };

        let phys = self.translate_addr(ea);
        self.mmio.maintain_data_cache(phys, writeback, invalidate);
    }

    pub(crate) fn refresh_lcache_fastmem(&mut self) {
        let base = crate::mmio::constants::LCACHE_BASE;
        let ptr = if self.bat_translate(base) == base {
            self.mmio.lcache.as_ptr() as usize
        } else {
            0
        };
        if ptr == self.mmio.lcache_fastmem_ptr {
            return;
        }
        self.mmio.lcache_fastmem_ptr = ptr;
        self.mmio.set_fastmem_page(base, ptr);
    }

    #[inline]
    pub(crate) fn sync_deferred_efb_writeback(&mut self, phys: u32, len: usize) {
        if !self.mmio.efb_writeback_needed(phys, len) {
            return;
        }

        self.flush_deferred_efb_writebacks();
    }

    #[cold]
    pub(crate) fn flush_deferred_efb_writebacks(&mut self) {
        let mut ram = self.mmio.ram_view_mut();
        self.render_sink.flush_efb_copies(&mut ram);
        self.gx.refresh_flushed_xfb_hashes(&self.mmio);
        self.mmio.clear_deferred_efb_writebacks();
    }

    /// Translate a virtual address to physical using DBAT registers.
    /// Falls back to simple masking if no BAT matches.
    #[inline(always)]
    fn translate_addr(&self, ea: u32) -> u32 {
        Self::reroute_hollywood_mirrors(self.bat_translate(ea))
    }

    #[inline(always)]
    fn bat_translate(&self, ea: u32) -> u32 {
        // Fast path: 0x80/0xC0 with simple mask covers most accesses
        let top = ea >> 28;
        if top == 0x8 || top == 0xC {
            return ea & 0x3FFFFFFF;
        }

        // Check DBATs. GC has 4, Wii's Broadway has 8 (extended BATs).
        for (batu, batl) in self.data_bats() {
            // Valid in supervisor (Vs) or problem (Vp) mode
            if (batu & 0x3) == 0 {
                continue;
            }

            let bl = (batu >> 2) & 0x7FF; // block length mask
            let bepi = batu >> 17; // upper 15 bits of EA
            let ea_upper = ea >> 17;

            // Check if EA falls within this BAT's range
            // Match condition: (EA >> 17) & ~BL == BEPI & ~BL
            if (ea_upper & !bl) == (bepi & !bl) {
                let brpn = batl >> 17; // upper 15 bits of PA
                let pa = (brpn | (ea_upper & bl)) << 17 | (ea & 0x1FFFF);
                return pa;
            }
        }

        // No BAT match, fall back to simple mask
        ea & 0x3FFFFFFF
    }

    /// Holly wood mirrors DI/SI/EXI/AI at 0x0D006000..0x0D006FFF
    /// (as per Flipper at 0x0C006xxx).
    /// Simply route these back.
    #[inline(always)]
    fn reroute_hollywood_mirrors(phys: u32) -> u32 {
        if SYSTEM != WII {
            return phys;
        }

        match phys {
            IPC_ALIAS_BASE..=IPC_ALIAS_END => phys - IPC_ALIAS_BASE + IPC_BASE,
            HOLLYWOOD_IRQ_ALIAS_BASE..=HOLLYWOOD_IRQ_ALIAS_END => phys - HOLLYWOOD_IRQ_ALIAS_BASE + HOLLYWOOD_IRQ_BASE,
            EXI_ALIAS_BASE..=EXI_ALIAS_END => phys - EXI_ALIAS_BASE + EXI_BASE,
            0x0D00_6000..=0x0D00_6FFF => phys - 0x0100_0000,
            _ => phys,
        }
    }

    // Read fast path for RAM access

    #[inline(always)]
    pub fn read_u8(&mut self, addr: u32) -> u8 {
        let phys = self.translate_addr(addr);
        self.sync_deferred_efb_writeback(phys, 1);
        bus_read_hooks!(self, addr, phys, 1, {
            if self.uses_data_cache(addr, phys) {
                self.mmio.cached_read::<1>(phys)[0]
            } else if phys <= RAM_END {
                self.mmio.ram_read_u8(phys)
            } else {
                self.read_u8_mmio(phys, addr)
            }
        })
    }

    #[inline(always)]
    pub fn read_u16(&mut self, addr: u32) -> u16 {
        let phys = self.translate_addr(addr);
        self.sync_deferred_efb_writeback(phys, 2);
        bus_read_hooks!(self, addr, phys, 2, {
            if self.uses_data_cache(addr, phys) {
                u16::from_be_bytes(self.mmio.cached_read(phys))
            } else if phys <= RAM_END - 1 {
                self.mmio.ram_read_u16(phys)
            } else {
                self.read_u16_mmio(phys, addr)
            }
        })
    }

    #[inline(always)]
    pub fn read_u32(&mut self, addr: u32) -> u32 {
        let phys = self.translate_addr(addr);
        self.sync_deferred_efb_writeback(phys, 4);
        bus_read_hooks!(self, addr, phys, 4, {
            if self.uses_data_cache(addr, phys) {
                u32::from_be_bytes(self.mmio.cached_read(phys))
            } else if phys <= RAM_END - 3 {
                self.mmio.ram_read_u32(phys)
            } else {
                self.read_u32_mmio(phys, addr)
            }
        })
    }

    // Write fast path for RAM access

    #[inline(always)]
    pub(crate) fn store_byte(&mut self, addr: u32, value: u32) {
        let phys = self.translate_addr(addr);
        let val = value as u8;

        self.sync_deferred_efb_writeback(phys, 1);
        bus_write_hooks!(self, addr, phys, 1, val, {
            if self.is_masked_uncached_store(addr, phys, 1) {
                self.store_uncached_masked(phys, value, 1);
            } else if self.uses_data_cache(addr, phys) {
                self.mmio.cached_write(phys, &[val]);
            } else if phys <= RAM_END {
                self.mmio.ram_write_u8(phys, val);
                #[cfg(feature = "jit")]
                self.mmio.queue_icbi_for_range(phys, 1);
            } else {
                self.write_u8_mmio(phys, addr, val);
            }
        });
    }

    #[inline(always)]
    pub(crate) fn store_halfword(&mut self, addr: u32, value: u32) {
        let phys = self.translate_addr(addr);
        let val = value as u16;

        self.sync_deferred_efb_writeback(phys, 2);
        bus_write_hooks!(self, addr, phys, 2, val, {
            if self.is_masked_uncached_store(addr, phys, 2) {
                self.store_uncached_masked(phys, value, 2);
            } else if self.uses_data_cache(addr, phys) {
                self.mmio.cached_write(phys, &val.to_be_bytes());
            } else if phys <= RAM_END - 1 {
                self.mmio.ram_write_u16(phys, val);
                #[cfg(feature = "jit")]
                self.mmio.queue_icbi_for_range(phys, 2);
            } else {
                self.write_u16_mmio(phys, addr, val);
            }
        });
    }

    fn store_uncached_masked(&mut self, phys: u32, value: u32, size: u32) {
        const WORD_BYTES: u32 = size_of::<u32>() as u32;
        const BUS_BYTES: u32 = size_of::<u64>() as u32;

        let base = phys & !(BUS_BYTES - 1);
        let end = (phys + size + BUS_BYTES - 1) & !(BUS_BYTES - 1);
        let word = value.rotate_right((phys % WORD_BYTES + size) * u8::BITS);

        self.pi.assert_interrupt(InterruptFlag::Error);
        for address in (base..end).step_by(BUS_BYTES as usize) {
            self.sync_deferred_efb_writeback(address, BUS_BYTES as usize);
            self.mmio.phys_write_u32(address, word);
            self.mmio.phys_write_u32(address + WORD_BYTES, word);
        }

        #[cfg(feature = "jit")]
        self.mmio.queue_icbi_for_range(base, end - base);
    }

    #[inline(always)]
    fn is_masked_uncached_store(&self, addr: u32, phys: u32, size: u32) -> bool {
        let masked = size < size_of::<u32>() as u32 || addr & 3 != 0;
        let affected = phys <= RAM_END || (SYSTEM == WII && (MEM2_BASE..=MEM2_END).contains(&phys));
        masked && affected && self.write_through_or_cache_inhibited(addr)
    }

    #[inline(always)]
    fn write_through_or_cache_inhibited(&self, ea: u32) -> bool {
        if !self.gekko.msr.dr() {
            return false;
        }

        for (upper, lower) in self.data_bats() {
            let upper = BatUpper::from_raw(upper);
            let valid = if self.gekko.msr.pr() {
                upper.user_valid()
            } else {
                upper.supervisor_valid()
            };
            let block = !upper.block_length();
            if !valid || (ea >> BAT_BLOCK_SHIFT) & block != upper.effective_page() & block {
                continue;
            }

            let lower = BatLower::from_raw(lower);
            return lower.write_through() || lower.cache_inhibited();
        }

        ea & !crate::mmio::PHYS_MASK == UNCACHED_ALIAS
    }

    #[inline(always)]
    pub fn write_u8(&mut self, addr: u32, val: u8) {
        self.store_byte(addr, val.into());
    }

    #[inline(always)]
    pub fn write_u16(&mut self, addr: u32, val: u16) {
        self.store_halfword(addr, val.into());
    }

    #[inline(always)]
    pub fn write_u32(&mut self, addr: u32, val: u32) {
        let phys = self.translate_addr(addr);
        self.sync_deferred_efb_writeback(phys, 4);
        bus_write_hooks!(self, addr, phys, 4, val, {
            if self.is_masked_uncached_store(addr, phys, 4) {
                self.store_uncached_masked(phys, val, 4);
            } else if self.uses_data_cache(addr, phys) {
                self.mmio.cached_write(phys, &val.to_be_bytes());
            } else if phys <= RAM_END - 3 {
                self.mmio.ram_write_u32(phys, val);
                #[cfg(feature = "jit")]
                self.mmio.queue_icbi_for_range(phys, 4);
            } else {
                self.write_u32_mmio(phys, addr, val);
            }
        });
    }

    #[cfg(feature = "jit")]
    pub(crate) fn icbi_line(&mut self, ea: u32) {
        let phys = crate::mmio::virt_to_phys(ea);
        self.mmio
            .queue_icbi_for_range(phys & crate::mmio::CODE_LINE_MASK, crate::mmio::CODE_LINE_BYTES);
    }

    pub fn dcbz_line(&mut self, ea: u32) {
        let phys = self.translate_addr(ea) & !31;
        if self.uses_data_cache(ea, phys) {
            self.mmio.cached_write(phys, &[0; LINE_BYTES]);
            return;
        }

        if self.mmio.is_code_chunk(phys) {
            return;
        }

        self.mmio.phys_slice_mut(phys, 32).fill(0);
    }

    // Slow path for MMIO

    #[inline(never)]
    fn read_u8_mmio(&mut self, phys: u32, addr: u32) -> u8 {
        match phys {
            CP_BASE..=CP_END => crate::flipper::cp::cp_read(self, phys, 1).unwrap_or_else(|| {
                tracing::warn!(
                    device = "CP",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 1,
                    "Unimplemented MMIO read"
                );
                0
            }) as u8,
            PE_BASE..=PE_END => crate::flipper::pe::pe_read(self, phys, 1).unwrap_or_else(|| {
                tracing::warn!(
                    device = "PE",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 1,
                    "Unimplemented MMIO read"
                );
                0
            }) as u8,
            VI_BASE..=VI_END => crate::flipper::vi::vi_read(self, phys, 1).unwrap_or_else(|| {
                tracing::warn!(
                    device = "VI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 1,
                    "Unimplemented MMIO read"
                );
                0
            }) as u8,
            PI_BASE..=PI_END => crate::flipper::pi::pi_read(self, phys, 1).unwrap_or_else(|| {
                tracing::warn!(
                    device = "PI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 1,
                    "Unimplemented MMIO read"
                );
                0
            }) as u8,
            MI_BASE..=MI_END => crate::flipper::mi::mi_read(self, phys, 1).unwrap_or_else(|| {
                tracing::warn!(
                    device = "MI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 1,
                    "Unimplemented MMIO read"
                );
                0
            }) as u8,
            DSP_BASE..=DSP_END => crate::flipper::dsp::dsp_read(self, phys, 1).unwrap_or_else(|| {
                tracing::warn!(
                    device = "DSP",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 1,
                    "Unimplemented MMIO read"
                );
                0
            }) as u8,
            DI_BASE..=DI_END => crate::dvd::di_read(self, phys, 1).unwrap_or_else(|| {
                tracing::warn!(
                    device = "DI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 1,
                    "Unimplemented MMIO read"
                );
                0
            }) as u8,
            SI_BASE..=SI_END => crate::flipper::si::si_read(self, phys, 1).unwrap_or_else(|| {
                tracing::warn!(
                    device = "SI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 1,
                    "Unimplemented MMIO read"
                );
                0
            }) as u8,
            EXI_BASE..=EXI_END => crate::flipper::exi::exi_read(self, phys, 1).unwrap_or_else(|| {
                tracing::warn!(
                    device = "EXI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 1,
                    "Unimplemented MMIO read"
                );
                0
            }) as u8,
            AI_BASE..=AI_END => crate::flipper::ai::ai_read(self, phys, 1).unwrap_or_else(|| {
                tracing::warn!(
                    device = "AI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 1,
                    "Unimplemented MMIO read"
                );
                0
            }) as u8,
            IPC_BASE..=IPC_END if SYSTEM == WII => crate::hollywood::ipc::ipc_read(self, phys, 1).unwrap_or(0) as u8,
            HOLLYWOOD_IRQ_BASE..=HOLLYWOOD_IRQ_END if SYSTEM == WII => {
                crate::hollywood::irq::irq_read(self, phys, 1).unwrap_or(0) as u8
            }
            HOLLYWOOD_GPIO_PPC_BASE..=HOLLYWOOD_GPIO_PPC_END if SYSTEM == WII => {
                crate::hollywood::gpio::gpio_read(self, phys, 1).unwrap_or(0) as u8
            }
            HOLLYWOOD_GPIO_ARM_BASE..=HOLLYWOOD_GPIO_ARM_END if SYSTEM == WII => {
                crate::hollywood::gpio::gpio_read(self, phys, 1).unwrap_or(0) as u8
            }
            HOLLYWOOD_COMPAT_BASE..=HOLLYWOOD_COMPAT_END | HOLLYWOOD_PLL_AI_BASE..=HOLLYWOOD_PLL_AI_END
                if SYSTEM == WII =>
            {
                crate::hollywood::compat::compat_read(self, phys, 1).unwrap_or(0) as u8
            }
            HW_HOLLYWOOD_BASE..=HW_HOLLYWOOD_END if SYSTEM == WII => {
                tracing::warn!(
                    device = "HOLLYWOOD",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 1,
                    "Unimplemented MMIO read"
                );
                self.mmio.phys_read_u8(phys)
            }
            GX_FIFO_BASE..=GX_FIFO_END => {
                tracing::error!(addr = format!("{:08X}", addr), "Invalid GX FIFO read");
                0
            }
            HW_REG_BASE..=HW_REG_END => {
                tracing::warn!(
                    device = "HW_REG",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 1,
                    "Unimplemented MMIO read"
                );
                self.mmio.phys_read_u8(phys)
            }
            _ => self.mmio.phys_read_u8(phys),
        }
    }

    #[inline(never)]
    fn read_u16_mmio(&mut self, phys: u32, addr: u32) -> u16 {
        match phys {
            CP_BASE..=CP_END => crate::flipper::cp::cp_read(self, phys, 2).unwrap_or_else(|| {
                tracing::warn!(
                    device = "CP",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 2,
                    "Unimplemented MMIO read"
                );
                0
            }) as u16,
            PE_BASE..=PE_END => crate::flipper::pe::pe_read(self, phys, 2).unwrap_or_else(|| {
                tracing::warn!(
                    device = "PE",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 2,
                    "Unimplemented MMIO read"
                );
                0
            }) as u16,
            VI_BASE..=VI_END => crate::flipper::vi::vi_read(self, phys, 2).unwrap_or_else(|| {
                tracing::warn!(
                    device = "VI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 2,
                    "Unimplemented MMIO read"
                );
                0
            }) as u16,
            PI_BASE..=PI_END => crate::flipper::pi::pi_read(self, phys, 2).unwrap_or_else(|| {
                tracing::warn!(
                    device = "PI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 2,
                    "Unimplemented MMIO read"
                );
                0
            }) as u16,
            MI_BASE..=MI_END => crate::flipper::mi::mi_read(self, phys, 2).unwrap_or_else(|| {
                tracing::warn!(
                    device = "MI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 2,
                    "Unimplemented MMIO read"
                );
                0
            }) as u16,
            DSP_BASE..=DSP_END => crate::flipper::dsp::dsp_read(self, phys, 2).unwrap_or_else(|| {
                tracing::warn!(
                    device = "DSP",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 2,
                    "Unimplemented MMIO read"
                );
                0
            }) as u16,
            DI_BASE..=DI_END => crate::dvd::di_read(self, phys, 2).unwrap_or_else(|| {
                tracing::warn!(
                    device = "DI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 2,
                    "Unimplemented MMIO read"
                );
                0
            }) as u16,
            SI_BASE..=SI_END => crate::flipper::si::si_read(self, phys, 2).unwrap_or_else(|| {
                tracing::warn!(
                    device = "SI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 2,
                    "Unimplemented MMIO read"
                );
                0
            }) as u16,
            EXI_BASE..=EXI_END => crate::flipper::exi::exi_read(self, phys, 2).unwrap_or_else(|| {
                tracing::warn!(
                    device = "EXI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 2,
                    "Unimplemented MMIO read"
                );
                0
            }) as u16,
            AI_BASE..=AI_END => crate::flipper::ai::ai_read(self, phys, 2).unwrap_or_else(|| {
                tracing::warn!(
                    device = "AI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 2,
                    "Unimplemented MMIO read"
                );
                0
            }) as u16,
            IPC_BASE..=IPC_END if SYSTEM == WII => crate::hollywood::ipc::ipc_read(self, phys, 2).unwrap_or(0) as u16,
            HOLLYWOOD_IRQ_BASE..=HOLLYWOOD_IRQ_END if SYSTEM == WII => {
                crate::hollywood::irq::irq_read(self, phys, 2).unwrap_or(0) as u16
            }
            HOLLYWOOD_GPIO_PPC_BASE..=HOLLYWOOD_GPIO_PPC_END if SYSTEM == WII => {
                crate::hollywood::gpio::gpio_read(self, phys, 2).unwrap_or(0) as u16
            }
            HOLLYWOOD_GPIO_ARM_BASE..=HOLLYWOOD_GPIO_ARM_END if SYSTEM == WII => {
                crate::hollywood::gpio::gpio_read(self, phys, 2).unwrap_or(0) as u16
            }
            HOLLYWOOD_COMPAT_BASE..=HOLLYWOOD_COMPAT_END | HOLLYWOOD_PLL_AI_BASE..=HOLLYWOOD_PLL_AI_END
                if SYSTEM == WII =>
            {
                crate::hollywood::compat::compat_read(self, phys, 2).unwrap_or(0) as u16
            }
            HW_HOLLYWOOD_BASE..=HW_HOLLYWOOD_END if SYSTEM == WII => {
                tracing::warn!(
                    device = "HOLLYWOOD",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 2,
                    "Unimplemented MMIO read"
                );
                self.mmio.phys_read_u16(phys)
            }
            GX_FIFO_BASE..=GX_FIFO_END => {
                tracing::error!(addr = format!("{:08X}", addr), "Invalid GX FIFO read");
                0
            }
            HW_REG_BASE..=HW_REG_END => {
                tracing::warn!(
                    device = "HW_REG",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 2,
                    "Unimplemented MMIO read"
                );
                self.mmio.phys_read_u16(phys)
            }
            _ => self.mmio.phys_read_u16(phys),
        }
    }

    #[inline(never)]
    fn read_u32_mmio(&mut self, phys: u32, addr: u32) -> u32 {
        match phys {
            EFB_DEPTH_BASE..=EFB_DEPTH_END => {
                let x = (phys & 0xFFF) >> 2;
                let y = (phys >> 12) & 0x3FF;

                self.render_sink.peek_efb_depth(x, y)
            }
            CP_BASE..=CP_END => crate::flipper::cp::cp_read(self, phys, 4).unwrap_or_else(|| {
                tracing::warn!(
                    device = "CP",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 4,
                    "Unimplemented MMIO read"
                );
                0
            }),
            PE_BASE..=PE_END => crate::flipper::pe::pe_read(self, phys, 4).unwrap_or_else(|| {
                tracing::warn!(
                    device = "PE",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 4,
                    "Unimplemented MMIO read"
                );
                0
            }),
            VI_BASE..=VI_END => crate::flipper::vi::vi_read(self, phys, 4).unwrap_or_else(|| {
                tracing::warn!(
                    device = "VI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 4,
                    "Unimplemented MMIO read"
                );
                0
            }),
            PI_BASE..=PI_END => crate::flipper::pi::pi_read(self, phys, 4).unwrap_or_else(|| {
                tracing::warn!(
                    device = "PI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 4,
                    "Unimplemented MMIO read"
                );
                0
            }),
            MI_BASE..=MI_END => crate::flipper::mi::mi_read(self, phys, 4).unwrap_or_else(|| {
                tracing::warn!(
                    device = "MI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 4,
                    "Unimplemented MMIO read"
                );
                0
            }),
            DSP_BASE..=DSP_END => crate::flipper::dsp::dsp_read(self, phys, 4).unwrap_or_else(|| {
                tracing::warn!(
                    device = "DSP",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 4,
                    "Unimplemented MMIO read"
                );
                0
            }),
            DI_BASE..=DI_END => crate::dvd::di_read(self, phys, 4).unwrap_or_else(|| {
                tracing::warn!(
                    device = "DI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 4,
                    "Unimplemented MMIO read"
                );
                0
            }),
            SI_BASE..=SI_END => crate::flipper::si::si_read(self, phys, 4).unwrap_or_else(|| {
                tracing::warn!(
                    device = "SI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 4,
                    "Unimplemented MMIO read"
                );
                0
            }),
            EXI_BASE..=EXI_END => crate::flipper::exi::exi_read(self, phys, 4).unwrap_or_else(|| {
                tracing::warn!(
                    device = "EXI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 4,
                    "Unimplemented MMIO read"
                );
                0
            }),
            AI_BASE..=AI_END => crate::flipper::ai::ai_read(self, phys, 4).unwrap_or_else(|| {
                tracing::warn!(
                    device = "AI",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 4,
                    "Unimplemented MMIO read"
                );
                0
            }),
            IPC_BASE..=IPC_END if SYSTEM == WII => crate::hollywood::ipc::ipc_read(self, phys, 4).unwrap_or(0),
            HOLLYWOOD_IRQ_BASE..=HOLLYWOOD_IRQ_END if SYSTEM == WII => {
                crate::hollywood::irq::irq_read(self, phys, 4).unwrap_or(0)
            }
            HOLLYWOOD_GPIO_PPC_BASE..=HOLLYWOOD_GPIO_PPC_END if SYSTEM == WII => {
                crate::hollywood::gpio::gpio_read(self, phys, 4).unwrap_or(0)
            }
            HOLLYWOOD_GPIO_ARM_BASE..=HOLLYWOOD_GPIO_ARM_END if SYSTEM == WII => {
                crate::hollywood::gpio::gpio_read(self, phys, 4).unwrap_or(0)
            }
            HOLLYWOOD_COMPAT_BASE..=HOLLYWOOD_COMPAT_END | HOLLYWOOD_PLL_AI_BASE..=HOLLYWOOD_PLL_AI_END
                if SYSTEM == WII =>
            {
                crate::hollywood::compat::compat_read(self, phys, 4).unwrap_or(0)
            }
            HW_HOLLYWOOD_BASE..=HW_HOLLYWOOD_END if SYSTEM == WII => {
                self.starlet.read_broadway_word(phys).unwrap_or_else(|| {
                    tracing::warn!(
                        device = "HOLLYWOOD",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        size = 4,
                        "Unimplemented MMIO read"
                    );
                    self.mmio.phys_read_u32(phys)
                })
            }
            GX_FIFO_BASE..=GX_FIFO_END => {
                tracing::error!(addr = format!("{:08X}", addr), "Invalid GX FIFO read");
                0
            }
            HW_REG_BASE..=HW_REG_END => {
                tracing::warn!(
                    device = "HW_REG",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    size = 4,
                    "Unimplemented MMIO read"
                );
                self.mmio.phys_read_u32(phys)
            }
            _ => self.mmio.phys_read_u32(phys),
        }
    }

    #[inline(never)]
    fn write_u8_mmio(&mut self, phys: u32, addr: u32, val: u8) {
        let raw = val as u32;
        match phys {
            CP_BASE..=CP_END => {
                if !crate::flipper::cp::cp_write(self, phys, 1, raw) {
                    tracing::warn!(
                        device = "CP",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 1,
                        "Unimplemented MMIO write"
                    );
                }
            }
            PE_BASE..=PE_END => {
                if !crate::flipper::pe::pe_write(self, phys, 1, raw) {
                    tracing::warn!(
                        device = "PE",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 1,
                        "Unimplemented MMIO write"
                    );
                }
            }
            VI_BASE..=VI_END => {
                if !crate::flipper::vi::vi_write(self, phys, 1, raw) {
                    tracing::warn!(
                        device = "VI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 1,
                        "Unimplemented MMIO write"
                    );
                }
            }
            PI_BASE..=PI_END => {
                if !crate::flipper::pi::pi_write(self, phys, 1, raw) {
                    tracing::warn!(
                        device = "PI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 1,
                        "Unimplemented MMIO write"
                    );
                }
            }
            MI_BASE..=MI_END => {
                if !crate::flipper::mi::mi_write(self, phys, 1, raw) {
                    tracing::warn!(
                        device = "MI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 1,
                        "Unimplemented MMIO write"
                    );
                }
            }
            DSP_BASE..=DSP_END => {
                if !crate::flipper::dsp::dsp_write(self, phys, 1, raw) {
                    tracing::warn!(
                        device = "DSP",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 1,
                        "Unimplemented MMIO write"
                    );
                }
            }
            DI_BASE..=DI_END => {
                if !crate::dvd::di_write(self, phys, 1, raw) {
                    tracing::warn!(
                        device = "DI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 1,
                        "Unimplemented MMIO write"
                    );
                }
            }
            SI_BASE..=SI_END => {
                if !crate::flipper::si::si_write(self, phys, 1, raw) {
                    tracing::warn!(
                        device = "SI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 1,
                        "Unimplemented MMIO write"
                    );
                }
            }
            EXI_BASE..=EXI_END => {
                if !crate::flipper::exi::exi_write(self, phys, 1, raw) {
                    tracing::warn!(
                        device = "EXI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 1,
                        "Unimplemented MMIO write"
                    );
                }
            }
            AI_BASE..=AI_END => {
                if !crate::flipper::ai::ai_write(self, phys, 1, raw) {
                    tracing::warn!(
                        device = "AI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 1,
                        "Unimplemented MMIO write"
                    );
                }
            }
            IPC_BASE..=IPC_END if SYSTEM == WII => {
                crate::hollywood::ipc::ipc_write(self, phys, 1, raw);
            }
            HOLLYWOOD_IRQ_BASE..=HOLLYWOOD_IRQ_END if SYSTEM == WII => {
                crate::hollywood::irq::irq_write(self, phys, 1, raw);
            }
            HOLLYWOOD_GPIO_PPC_BASE..=HOLLYWOOD_GPIO_PPC_END if SYSTEM == WII => {
                crate::hollywood::gpio::gpio_write(self, phys, 1, raw);
            }
            HOLLYWOOD_GPIO_ARM_BASE..=HOLLYWOOD_GPIO_ARM_END if SYSTEM == WII => {
                crate::hollywood::gpio::gpio_write(self, phys, 1, raw);
            }
            HOLLYWOOD_COMPAT_BASE..=HOLLYWOOD_COMPAT_END | HOLLYWOOD_PLL_AI_BASE..=HOLLYWOOD_PLL_AI_END
                if SYSTEM == WII =>
            {
                crate::hollywood::compat::compat_write(self, phys, 1, raw);
            }
            HW_HOLLYWOOD_BASE..=HW_HOLLYWOOD_END if SYSTEM == WII => {
                tracing::warn!(
                    device = "HOLLYWOOD",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    val = format!("{raw:08X}"),
                    size = 1,
                    "Unimplemented MMIO write"
                );
                self.mmio.phys_write_u8(phys, val);
            }
            GX_FIFO_BASE..=GX_FIFO_END => {
                crate::flipper::cp::gather_pipe_write_u8(self, val);
            }
            HW_REG_BASE..=HW_REG_END => {
                tracing::warn!(
                    device = "HW_REG",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    val = format!("{raw:08X}"),
                    size = 1,
                    "Unimplemented MMIO write"
                );
                self.mmio.phys_write_u8(phys, val);
            }
            _ => {
                self.mmio.phys_write_u8(phys, val);
                #[cfg(feature = "jit")]
                self.mmio.queue_icbi_for_range(phys, 1);
            }
        }
    }

    #[inline(never)]
    fn write_u16_mmio(&mut self, phys: u32, addr: u32, val: u16) {
        let raw = val as u32;
        match phys {
            CP_BASE..=CP_END => {
                if !crate::flipper::cp::cp_write(self, phys, 2, raw) {
                    tracing::warn!(
                        device = "CP",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 2,
                        "Unimplemented MMIO write"
                    );
                }
            }
            PE_BASE..=PE_END => {
                if !crate::flipper::pe::pe_write(self, phys, 2, raw) {
                    tracing::warn!(
                        device = "PE",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 2,
                        "Unimplemented MMIO write"
                    );
                }
            }
            VI_BASE..=VI_END => {
                if !crate::flipper::vi::vi_write(self, phys, 2, raw) {
                    tracing::warn!(
                        device = "VI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 2,
                        "Unimplemented MMIO write"
                    );
                }
            }
            PI_BASE..=PI_END => {
                if !crate::flipper::pi::pi_write(self, phys, 2, raw) {
                    tracing::warn!(
                        device = "PI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 2,
                        "Unimplemented MMIO write"
                    );
                }
            }
            MI_BASE..=MI_END => {
                if !crate::flipper::mi::mi_write(self, phys, 2, raw) {
                    tracing::warn!(
                        device = "MI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 2,
                        "Unimplemented MMIO write"
                    );
                }
            }
            DSP_BASE..=DSP_END => {
                if !crate::flipper::dsp::dsp_write(self, phys, 2, raw) {
                    tracing::warn!(
                        device = "DSP",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 2,
                        "Unimplemented MMIO write"
                    );
                }
            }
            DI_BASE..=DI_END => {
                if !crate::dvd::di_write(self, phys, 2, raw) {
                    tracing::warn!(
                        device = "DI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 2,
                        "Unimplemented MMIO write"
                    );
                }
            }
            SI_BASE..=SI_END => {
                if !crate::flipper::si::si_write(self, phys, 2, raw) {
                    tracing::warn!(
                        device = "SI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 2,
                        "Unimplemented MMIO write"
                    );
                }
            }
            EXI_BASE..=EXI_END => {
                if !crate::flipper::exi::exi_write(self, phys, 2, raw) {
                    tracing::warn!(
                        device = "EXI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 2,
                        "Unimplemented MMIO write"
                    );
                }
            }
            AI_BASE..=AI_END => {
                if !crate::flipper::ai::ai_write(self, phys, 2, raw) {
                    tracing::warn!(
                        device = "AI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{raw:08X}"),
                        size = 2,
                        "Unimplemented MMIO write"
                    );
                }
            }
            IPC_BASE..=IPC_END if SYSTEM == WII => {
                crate::hollywood::ipc::ipc_write(self, phys, 2, raw);
            }
            HOLLYWOOD_IRQ_BASE..=HOLLYWOOD_IRQ_END if SYSTEM == WII => {
                crate::hollywood::irq::irq_write(self, phys, 2, raw);
            }
            HOLLYWOOD_GPIO_PPC_BASE..=HOLLYWOOD_GPIO_PPC_END if SYSTEM == WII => {
                crate::hollywood::gpio::gpio_write(self, phys, 2, raw);
            }
            HOLLYWOOD_GPIO_ARM_BASE..=HOLLYWOOD_GPIO_ARM_END if SYSTEM == WII => {
                crate::hollywood::gpio::gpio_write(self, phys, 2, raw);
            }
            HOLLYWOOD_COMPAT_BASE..=HOLLYWOOD_COMPAT_END | HOLLYWOOD_PLL_AI_BASE..=HOLLYWOOD_PLL_AI_END
                if SYSTEM == WII =>
            {
                crate::hollywood::compat::compat_write(self, phys, 2, raw);
            }
            HW_HOLLYWOOD_BASE..=HW_HOLLYWOOD_END if SYSTEM == WII => {
                tracing::warn!(
                    device = "HOLLYWOOD",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    val = format!("{raw:08X}"),
                    size = 2,
                    "Unimplemented MMIO write"
                );
                self.mmio.phys_write_u16(phys, val);
            }
            GX_FIFO_BASE..=GX_FIFO_END => {
                crate::flipper::cp::gather_pipe_write_u16(self, val);
            }
            HW_REG_BASE..=HW_REG_END => {
                tracing::warn!(
                    device = "HW_REG",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    val = format!("{raw:08X}"),
                    size = 2,
                    "Unimplemented MMIO write"
                );
                self.mmio.phys_write_u16(phys, val);
            }
            _ => {
                self.mmio.phys_write_u16(phys, val);
                #[cfg(feature = "jit")]
                self.mmio.queue_icbi_for_range(phys, 2);
            }
        }
    }

    #[inline(never)]
    fn write_u32_mmio(&mut self, phys: u32, addr: u32, val: u32) {
        match phys {
            CP_BASE..=CP_END => {
                if !crate::flipper::cp::cp_write(self, phys, 4, val) {
                    tracing::warn!(
                        device = "CP",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{val:08X}"),
                        size = 4,
                        "Unimplemented MMIO write"
                    );
                }
            }
            PE_BASE..=PE_END => {
                if !crate::flipper::pe::pe_write(self, phys, 4, val) {
                    tracing::warn!(
                        device = "PE",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{val:08X}"),
                        size = 4,
                        "Unimplemented MMIO write"
                    );
                }
            }
            VI_BASE..=VI_END => {
                if !crate::flipper::vi::vi_write(self, phys, 4, val) {
                    tracing::warn!(
                        device = "VI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{val:08X}"),
                        size = 4,
                        "Unimplemented MMIO write"
                    );
                }
            }
            PI_BASE..=PI_END => {
                if !crate::flipper::pi::pi_write(self, phys, 4, val) {
                    tracing::warn!(
                        device = "PI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{val:08X}"),
                        size = 4,
                        "Unimplemented MMIO write"
                    );
                }
            }
            MI_BASE..=MI_END => {
                if !crate::flipper::mi::mi_write(self, phys, 4, val) {
                    tracing::warn!(
                        device = "MI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{val:08X}"),
                        size = 4,
                        "Unimplemented MMIO write"
                    );
                }
            }
            DSP_BASE..=DSP_END => {
                if !crate::flipper::dsp::dsp_write(self, phys, 4, val) {
                    tracing::warn!(
                        device = "DSP",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{val:08X}"),
                        size = 4,
                        "Unimplemented MMIO write"
                    );
                }
            }
            DI_BASE..=DI_END => {
                if !crate::dvd::di_write(self, phys, 4, val) {
                    tracing::warn!(
                        device = "DI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{val:08X}"),
                        size = 4,
                        "Unimplemented MMIO write"
                    );
                }
            }
            SI_BASE..=SI_END => {
                if !crate::flipper::si::si_write(self, phys, 4, val) {
                    tracing::warn!(
                        device = "SI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{val:08X}"),
                        size = 4,
                        "Unimplemented MMIO write"
                    );
                }
            }
            EXI_BASE..=EXI_END => {
                if !crate::flipper::exi::exi_write(self, phys, 4, val) {
                    tracing::warn!(
                        device = "EXI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{val:08X}"),
                        size = 4,
                        "Unimplemented MMIO write"
                    );
                }
            }
            AI_BASE..=AI_END => {
                if !crate::flipper::ai::ai_write(self, phys, 4, val) {
                    tracing::warn!(
                        device = "AI",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{val:08X}"),
                        size = 4,
                        "Unimplemented MMIO write"
                    );
                }
            }
            IPC_BASE..=IPC_END if SYSTEM == WII => {
                crate::hollywood::ipc::ipc_write(self, phys, 4, val);
            }
            HOLLYWOOD_IRQ_BASE..=HOLLYWOOD_IRQ_END if SYSTEM == WII => {
                crate::hollywood::irq::irq_write(self, phys, 4, val);
            }
            HOLLYWOOD_GPIO_PPC_BASE..=HOLLYWOOD_GPIO_PPC_END if SYSTEM == WII => {
                crate::hollywood::gpio::gpio_write(self, phys, 4, val);
            }
            HOLLYWOOD_GPIO_ARM_BASE..=HOLLYWOOD_GPIO_ARM_END if SYSTEM == WII => {
                crate::hollywood::gpio::gpio_write(self, phys, 4, val);
            }
            HOLLYWOOD_COMPAT_BASE..=HOLLYWOOD_COMPAT_END | HOLLYWOOD_PLL_AI_BASE..=HOLLYWOOD_PLL_AI_END
                if SYSTEM == WII =>
            {
                crate::hollywood::compat::compat_write(self, phys, 4, val);
            }
            HW_HOLLYWOOD_BASE..=HW_HOLLYWOOD_END if SYSTEM == WII => {
                if !self.starlet.write_broadway_word(phys, val) {
                    tracing::warn!(
                        device = "HOLLYWOOD",
                        addr = format!("{addr:08X}"),
                        phys_addr = format!("{phys:08X}"),
                        val = format!("{val:08X}"),
                        size = 4,
                        "Unimplemented MMIO write"
                    );
                    self.mmio.phys_write_u32(phys, val);
                }
            }
            GX_FIFO_BASE..=GX_FIFO_END => {
                crate::flipper::cp::gather_pipe_write_u32(self, val);
            }
            HW_REG_BASE..=HW_REG_END => {
                tracing::warn!(
                    device = "HW_REG",
                    addr = format!("{addr:08X}"),
                    phys_addr = format!("{phys:08X}"),
                    val = format!("{val:08X}"),
                    size = 4,
                    "Unimplemented MMIO write"
                );
                self.mmio.phys_write_u32(phys, val);
            }
            _ => {
                self.mmio.phys_write_u32(phys, val);
                #[cfg(feature = "jit")]
                self.mmio.queue_icbi_for_range(phys, 4);
            }
        }
    }
}
