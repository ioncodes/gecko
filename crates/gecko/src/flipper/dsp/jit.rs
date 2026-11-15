mod frontend;

use crate::jit_backend::{Config, Jit};
use jit_gir::GuestMem;
use jit_rt::DataMemory;
use rustc_hash::FxHashMap;

use crate::jit::cache::{self, CachedBlockDsp};
use crate::system::{System, SystemId};

use super::Dsp;
use frontend::DspFrontend;

const MAX_BLOCK_INSTRUCTIONS: usize = 64;

impl GuestMem for Dsp {
    fn read(&self, address: u64, bytes: &mut [u8]) -> bool {
        if bytes.len() != size_of::<u16>() {
            return false;
        }

        bytes.copy_from_slice(&self.read_imem(address as u16).to_be_bytes());
        true
    }
}

pub struct DspJit<const SYSTEM: SystemId> {
    jit: Jit<'static, DspFrontend<SYSTEM>>,
    blocks: FxHashMap<u16, u16>,
}

unsafe impl<const SYSTEM: SystemId> Send for DspJit<SYSTEM> {}

impl<const SYSTEM: SystemId> DspJit<SYSTEM> {
    pub fn new() -> Self {
        let config = Config {
            max_block_instructions: MAX_BLOCK_INSTRUCTIONS,
            ..Config::default()
        };

        Self {
            jit: Jit::new(DspFrontend::new(), config, DataMemory::None).expect("DSP JIT initialization"),
            blocks: FxHashMap::default(),
        }
    }

    fn refresh(&mut self, dsp: &mut Dsp) {
        if !dsp.jit_stale {
            return;
        }

        self.jit.clear().expect("DSP JIT cache reset");
        self.jit.frontend().scan_loops(dsp);
        self.blocks.clear();
        dsp.jit_stale = false;
    }

    #[cold]
    #[inline(never)]
    fn compile(&mut self, dsp: &Dsp, pc: u16) {
        #[cfg(feature = "frame-timings")]
        let _timer = crate::profile::frame_timings::Timer::new(crate::profile::frame_timings::Kind::DspCompile);

        self.jit.frontend().wait.set(dsp.wait_table[pc as usize]);

        let compilation = self
            .jit
            .precompile(dsp, pc as u64)
            .unwrap_or_else(|error| panic!("DSP JIT block {pc:#06X}: {error}"));

        if !compilation.compiled {
            return;
        }

        #[cfg(feature = "jit-map")]
        if let Some(code) = self.jit.code(pc as u64) {
            crate::jit::register_jit_code("dsp", pc as u32, code.as_ptr() as usize, code.len());
        }

        self.blocks.insert(pc, self.jit.frontend().words);
    }

    pub fn run(&mut self, system: &mut System<SYSTEM>, budget: i32) -> u64 {
        self.refresh(&mut system.dsp);
        system.dsp.check_exceptions();
        system.dsp.jit_remaining = budget;

        let mut location = system.dsp.registers.pc as u64;

        while let Some(missing) = self.jit.run_cached(location, system).expect("DSP JIT execution") {
            self.compile(&system.dsp, missing as u16);
            location = missing;
        }

        (budget - system.dsp.jit_remaining).max(1) as u64
    }

    pub fn cached_blocks(&self, dsp: &Dsp) -> Vec<CachedBlockDsp> {
        self.blocks
            .iter()
            .map(|(&pc, &words)| CachedBlockDsp {
                pc,
                words,
                hash: cache::hash_words((0..words).map(|offset| dsp.read_imem(pc.wrapping_add(offset)) as u32)),
            })
            .collect()
    }

    pub fn precompile_blocks(&mut self, dsp: &mut Dsp, blocks: &[CachedBlockDsp]) -> (usize, usize) {
        self.refresh(dsp);

        let mut compiled = 0;
        let mut skipped = 0;

        for block in blocks {
            if self.blocks.contains_key(&block.pc) {
                continue;
            }

            let words = (0..block.words).map(|offset| dsp.read_imem(block.pc.wrapping_add(offset)) as u32);

            if block.words == 0 || cache::hash_words(words) != block.hash {
                skipped += 1;
                continue;
            }

            self.compile(dsp, block.pc);
            compiled += 1;
        }

        (compiled, skipped)
    }
}
