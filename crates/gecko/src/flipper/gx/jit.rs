mod frontend;
#[cfg(feature = "vtx-jit-validate")]
pub mod validate;

use crate::jit_backend::{Config, Jit};
use jit_gir::MemoryRegion;
use jit_rt::DataMemory;
use rustc_hash::FxHashMap;

use crate::flipper::gx::constants::*;
use crate::flipper::gx::regs::{AttributeType, DualTexGenReg, TexGenReg, VatA, VatB, VatC, VcdHi, VcdLo};
use crate::host::DrawVertex;
use crate::jit::cache::CachedVtxKey;
use crate::mmio::constants::MEM2_BASE;
use frontend::{ParserState, VertexFrontend};

pub const RESOLVED_ARRAY_COUNT: usize = 12;
pub const TEXGEN_COUNT: usize = 8;

const TEXGEN_FIELDS: u32 = TexGenReg::PROJECTION_MASK | TexGenReg::TEXGEN_INPUT_FORM_MASK | TexGenReg::SOURCE_ROW_MASK;
const DUAL_TEXGEN_FIELDS: u32 = DualTexGenReg::POST_MTX_IDX_MASK | DualTexGenReg::NORMALIZE_MASK;

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct VtxKey {
    pub vcd_lo: u32,
    pub vcd_hi: u32,
    pub vat_a: u32,
    pub vat_b: u32,
    pub vat_c: u32,
}

impl VtxKey {
    pub fn from_cp_regs(cp_regs: &[u32], vat_index: usize) -> Self {
        Self {
            vcd_lo: cp_regs[VCD_LO_REG],
            vcd_hi: cp_regs[VCD_HI_REG],
            vat_a: cp_regs[VATA_REG + vat_index],
            vat_b: cp_regs[VATB_REG + vat_index],
            vat_c: cp_regs[VATC_REG + vat_index],
        }
    }

    pub fn vcd_lo(&self) -> VcdLo {
        VcdLo::from_raw(self.vcd_lo)
    }

    pub fn vcd_hi(&self) -> VcdHi {
        VcdHi::from_raw(self.vcd_hi)
    }

    pub fn vat_a(&self) -> VatA {
        VatA::from_raw(self.vat_a)
    }

    pub fn vat_b(&self) -> VatB {
        VatB::from_raw(self.vat_b)
    }

    pub fn vat_c(&self) -> VatC {
        VatC::from_raw(self.vat_c)
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct ParserKey {
    pub vertex: VtxKey,
    pub texgen_count: u32,
    pub dual_texgen: bool,
    pub texgens: [u32; TEXGEN_COUNT],
    pub dual_texgens: [u32; TEXGEN_COUNT],
}

impl ParserKey {
    pub fn new(vertex: VtxKey, xf_mem: &[u32]) -> Self {
        let texgen_count = xf_mem[XF_NUM_TEXGENS].min(TEXGEN_COUNT as u32);
        let dual_texgen = xf_mem[XF_DUAL_TEX_ENABLE] != 0;
        let mut texgens = [0; TEXGEN_COUNT];
        let mut dual_texgens = [0; TEXGEN_COUNT];

        for texgen in 0..texgen_count as usize {
            texgens[texgen] = xf_mem[XF_TEXGEN_BASE + texgen] & TEXGEN_FIELDS;

            if dual_texgen {
                dual_texgens[texgen] = xf_mem[XF_DUALTEX_BASE + texgen] & DUAL_TEXGEN_FIELDS;
            }
        }

        Self {
            vertex,
            texgen_count,
            dual_texgen,
            texgens,
            dual_texgens,
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct ResolvedArray {
    pub host_base: *const u8,
    pub stride: u32,
}

impl ResolvedArray {
    pub const fn null() -> Self {
        Self {
            host_base: std::ptr::null(),
            stride: 0,
        }
    }
}

unsafe impl Send for ResolvedArray {}

#[repr(C)]
#[derive(Clone, Debug)]
pub struct ResolvedArrays(pub [ResolvedArray; RESOLVED_ARRAY_COUNT]);

impl Default for ResolvedArrays {
    fn default() -> Self {
        Self([ResolvedArray::null(); RESOLVED_ARRAY_COUNT])
    }
}

#[inline]
pub fn resolve_addr(mem1: &[u8], mem2: &[u8], addr: u32) -> *const u8 {
    let addr = addr as usize;

    if addr < mem1.len() {
        unsafe { mem1.as_ptr().add(addr) }
    } else if addr >= MEM2_BASE as usize {
        let off = addr - MEM2_BASE as usize;

        if off < mem2.len() {
            unsafe { mem2.as_ptr().add(off) }
        } else {
            std::ptr::null()
        }
    } else {
        std::ptr::null()
    }
}

#[derive(Default, Clone, Copy, Debug)]
pub struct JitStats {
    pub hits: u64,
    pub compiles: u64,
}

pub struct VertexJit {
    jit: Jit<'static, VertexFrontend>,
    parsers: FxHashMap<ParserKey, u64>,
    last: Option<(ParserKey, u64)>,
    pub stats: JitStats,
}

unsafe impl Send for VertexJit {}

impl VertexJit {
    pub fn new() -> Self {
        Self {
            jit: Jit::new(VertexFrontend::new(), Config::default(), DataMemory::None)
                .expect("vertex JIT initialization"),
            parsers: FxHashMap::default(),
            last: None,
            stats: JitStats::default(),
        }
    }

    #[cold]
    #[inline(never)]
    fn compile(&mut self, key: ParserKey) -> u64 {
        #[cfg(feature = "frame-timings")]
        let _timer = crate::profile::frame_timings::Timer::new(crate::profile::frame_timings::Kind::VertexCompile);

        let parser = self.parsers.len() as u64;
        let code = MemoryRegion { base: 0, bytes: &[] };
        self.jit.frontend().key.set(key);
        self.jit
            .precompile(&code, parser)
            .unwrap_or_else(|error| panic!("vertex JIT parser {key:X?}: {error}"));

        #[cfg(feature = "jit-map")]
        if let Some(code) = self.jit.code(parser) {
            crate::jit::register_jit_code("vertex", parser as u32, code.as_ptr() as usize, code.len());
        }

        self.parsers.insert(key, parser);
        self.stats.compiles += 1;
        parser
    }

    fn parser(&mut self, key: ParserKey) -> u64 {
        if let Some((last, parser)) = self.last
            && last == key
        {
            self.stats.hits += 1;
            return parser;
        }

        let parser = match self.parsers.get(&key) {
            Some(&parser) => {
                self.stats.hits += 1;
                parser
            }
            None => self.compile(key),
        };

        self.last = Some((key, parser));
        parser
    }

    pub fn decode(
        &mut self,
        key: ParserKey,
        xf_mem: &[u32],
        arrays: &ResolvedArrays,
        data: &[u8],
        count: usize,
        vertices: &mut Vec<DrawVertex>,
    ) {
        let parser = self.parser(key);
        let base = vertices.len();
        vertices.reserve(count);

        let mut state = ParserState {
            data: data.as_ptr(),
            out: unsafe { vertices.as_mut_ptr().add(base) },
            xf: xf_mem.as_ptr(),
            arrays: arrays.0.as_ptr(),
            remaining: count as u32,
        };

        let missing = self.jit.run_cached(parser, &mut state).expect("vertex JIT execution");
        assert!(missing.is_none(), "vertex JIT parser {parser} is not compiled");

        unsafe { vertices.set_len(base + count) };
    }

    pub fn cached_keys(&self) -> Vec<CachedVtxKey> {
        self.parsers
            .keys()
            .map(|key| CachedVtxKey {
                vcd_lo: key.vertex.vcd_lo,
                vcd_hi: key.vertex.vcd_hi,
                vat_a: key.vertex.vat_a,
                vat_b: key.vertex.vat_b,
                vat_c: key.vertex.vat_c,
                texgen_count: key.texgen_count,
                dual_texgen: key.dual_texgen,
                texgens: key.texgens,
                dual_texgens: key.dual_texgens,
            })
            .collect()
    }

    pub fn precompile_keys(&mut self, keys: &[CachedVtxKey]) -> usize {
        let mut compiled = 0;

        for cached in keys {
            let key = ParserKey {
                vertex: VtxKey {
                    vcd_lo: cached.vcd_lo,
                    vcd_hi: cached.vcd_hi,
                    vat_a: cached.vat_a,
                    vat_b: cached.vat_b,
                    vat_c: cached.vat_c,
                },
                texgen_count: cached.texgen_count,
                dual_texgen: cached.dual_texgen,
                texgens: cached.texgens,
                dual_texgens: cached.dual_texgens,
            };

            if !self.parsers.contains_key(&key) {
                self.compile(key);
                compiled += 1;
            }
        }

        compiled
    }
}

impl Default for VertexJit {
    fn default() -> Self {
        Self::new()
    }
}

pub fn resolve_arrays_for_draw(
    cp_regs: &[u32],
    key: &VtxKey,
    mem1: &[u8],
    mem2: &[u8],
    out: &mut ResolvedArrays,
) -> bool {
    let vcd_lo = key.vcd_lo();
    let vcd_hi = key.vcd_hi();
    let vat_a = key.vat_a();
    let vat_b = key.vat_b();
    let vat_c = key.vat_c();

    let data_sizes = [
        vat_a.pos_data_size(),
        vat_a.nrm_data_size(),
        vat_a.clr0_data_size(),
        vat_a.clr1_data_size(),
        vat_a.tex0_data_size(),
        vat_b.tex1_data_size(),
        vat_b.tex2_data_size(),
        vat_b.tex3_data_size(),
        vat_b.tex4_data_size(),
        vat_c.tex5_data_size(),
        vat_c.tex6_data_size(),
        vat_c.tex7_data_size(),
    ];

    let attributes = [
        vcd_lo.position(),
        vcd_lo.normal(),
        vcd_lo.color0(),
        vcd_lo.color1(),
        vcd_hi.tex0(),
        vcd_hi.tex1(),
        vcd_hi.tex2(),
        vcd_hi.tex3(),
        vcd_hi.tex4(),
        vcd_hi.tex5(),
        vcd_hi.tex6(),
        vcd_hi.tex7(),
    ];

    let banks = [mem1, mem2].map(|bank| bank.as_ptr_range());

    for (array, attribute) in attributes.into_iter().enumerate() {
        let max_index = match attribute {
            AttributeType::Index8 => u8::MAX as u64,
            AttributeType::Index16 => u16::MAX as u64,
            AttributeType::None | AttributeType::Direct => {
                out.0[array] = ResolvedArray::null();
                continue;
            }
        };

        let stride = cp_regs[ARRAY_STRIDE_REG + array];
        let host_base = self::resolve_addr(mem1, mem2, cp_regs[ARRAY_BASE_REG + array]);
        out.0[array] = ResolvedArray { host_base, stride };

        let Some(bank) = banks.iter().find(|bank| bank.contains(&host_base)) else {
            return false;
        };

        let remaining = bank.end as u64 - host_base as u64;
        let end = max_index * stride as u64 + data_sizes[array] as u64;

        if end > remaining {
            return false;
        }
    }

    true
}
