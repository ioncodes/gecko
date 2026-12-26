use std::ptr;
#[cfg(feature = "jit-stats")]
use std::sync::atomic::Ordering;

use crate::jit_backend::{Config, Jit, JitError};
use jit_gir::{CodeDependency, GuestMem};
use jit_rt::{DataMemory, Direct, Fastmem, MemoryAccess, MemoryAccessCallbacks, PageTable};
use rustc_hash::FxHashMap;

#[cfg(not(feature = "hooks"))]
use crate::mmio::constants::{GX_FIFO_BASE, GX_FIFO_END, UNCACHED_ALIAS};
#[cfg(not(target_family = "wasm"))]
use crate::mmio::fastmem::RESERVATION_BYTES;
use crate::mmio::{CODE_LINE_BYTES, FASTMEM_PAGE_SHIFT, Mmio};
use crate::system::{System, SystemId};

use super::block::BlockSpec;
use super::frontend::{CodeLocation, GekkoFrontend, HostMemory};

const FAULT_PATCH_THRESHOLD: u32 = 2;

const ARENA_CAPACITY: usize = 128 << 20;

#[cfg(feature = "jit-stats")]
pub static RAM_CALLBACKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(feature = "jit-stats")]
pub static OTHER_CALLBACKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(feature = "jit-stats")]
fn count_callback(address: u32) {
    let counter = if crate::mmio::data_cache::is_cached_ram(address & crate::mmio::PHYS_MASK) {
        &RAM_CALLBACKS
    } else {
        &OTHER_CALLBACKS
    };

    counter.fetch_add(1, Ordering::Relaxed);
}

struct MemoryContext<const SYSTEM: SystemId> {
    system: *mut System<SYSTEM>,
}

unsafe extern "C" fn read<const SYSTEM: SystemId>(context: *mut u8, address: u64, size: u32) -> u64 {
    let context = unsafe { &*context.cast::<MemoryContext<SYSTEM>>() };
    let system = unsafe { &mut *context.system };
    let address = address as u32;

    #[cfg(feature = "jit-stats")]
    count_callback(address);

    let value = match size {
        1 => system.read_u8(address) as u64,
        2 => system.read_u16(address) as u64,
        4 => system.read_u32(address) as u64,
        8 => system.read_f64(address).to_bits(),
        _ => unreachable!("memory read width {size}"),
    };

    system.request_jit_exit_if_needed();
    value
}

unsafe extern "C" fn write<const SYSTEM: SystemId>(context: *mut u8, address: u64, size: u32, value: u64) {
    let context = unsafe { &*context.cast::<MemoryContext<SYSTEM>>() };
    let system = unsafe { &mut *context.system };
    let address = address as u32;

    #[cfg(feature = "jit-stats")]
    count_callback(address);

    #[cfg(not(feature = "hooks"))]
    if (UNCACHED_ALIAS | GX_FIFO_BASE..=UNCACHED_ALIAS | GX_FIFO_END).contains(&address) && size <= 4 {
        match size {
            1 => crate::flipper::cp::gather_pipe_write_u8(system, value as u8),
            2 => crate::flipper::cp::gather_pipe_write_u16(system, value as u16),
            _ => crate::flipper::cp::gather_pipe_write_u32(system, value as u32),
        }

        system.request_jit_exit_if_needed();
        return;
    }

    match size {
        1 => system.write_u8(address, value as u8),
        2 => system.write_u16(address, value as u16),
        4 => system.write_u32(address, value as u32),
        8 => system.write_f64(address, f64::from_bits(value)),
        _ => unreachable!("memory write width {size}"),
    }

    system.request_jit_exit_if_needed();
}

impl<const SYSTEM: SystemId> GuestMem for Mmio<SYSTEM> {
    fn read(&self, address: u64, bytes: &mut [u8]) -> bool {
        if bytes.len() != 4 {
            return false;
        }

        let Some(word) = self.try_fetch_instruction(address as u32 & !3) else {
            return false;
        };

        bytes.copy_from_slice(&word.to_be_bytes());
        true
    }

    fn code_dependencies(&self, address: u64, length: usize, output: &mut Vec<CodeDependency>) {
        Self::for_each_code_line(address as u32, length as u32, |line| {
            let dependency = CodeDependency(crate::mmio::virt_to_phys(line) as u64);

            if output.last() != Some(&dependency) {
                output.push(dependency);
            }
        });
    }
}

struct Instance<const SYSTEM: SystemId> {
    jit: Jit<'static, GekkoFrontend<SYSTEM>>,
    blocks: FxHashMap<CodeLocation, BlockSpec>,
    base: usize,
}

impl<const SYSTEM: SystemId> Instance<SYSTEM> {
    fn new(
        memory: &mut MemoryContext<SYSTEM>,
        mmio: &Mmio<SYSTEM>,
        base: usize,
        cache_ready: Option<usize>,
        host_memory: HostMemory,
    ) -> Self {
        let callbacks = MemoryAccessCallbacks {
            user_context: ptr::from_mut(memory).cast(),
            read: read::<SYSTEM>,
            write: write::<SYSTEM>,
        };

        let (access, memory) = if base == 0 {
            (MemoryAccess::Callbacks, DataMemory::Callbacks(callbacks))
        } else {
            #[cfg(not(target_family = "wasm"))]
            let direct = unsafe { Direct::from_raw_parts(base as *mut u8, RESERVATION_BYTES) };

            #[cfg(target_family = "wasm")]
            let direct = unsafe { Direct::from_raw_parts(ptr::null_mut(), 0) };

            let fastmem = Fastmem {
                direct,
                callbacks,
                page_table: Some(PageTable {
                    base: mmio.fastmem_lut_ptr as *const usize,
                    shift: FASTMEM_PAGE_SHIFT,
                }),
            };

            (MemoryAccess::Fastmem, DataMemory::Fastmem(fastmem))
        };

        let frontend = GekkoFrontend::new(cache_ready, host_memory);
        let config = Config {
            access,
            pinned: frontend.pinned_slots(),
            max_block_instructions: super::block::MAX_BLOCK_INSTRS,
            dispatch_shift: 2,
            arena_capacity: ARENA_CAPACITY,
            fault_patch_threshold: FAULT_PATCH_THRESHOLD,
            #[cfg(target_family = "wasm")]
            store_page_table: Some(PageTable {
                base: base as *const usize,
                shift: crate::mmio::fastmem::STORE_PAGE_SHIFT,
            }),
            ..Config::default()
        };

        Self {
            jit: Jit::new(frontend, config, memory).expect("PowerPC JIT initialization"),
            blocks: FxHashMap::default(),
            base,
        }
    }

    fn compile(&mut self, mmio: &mut Mmio<SYSTEM>, location: CodeLocation) {
        let mut compilation = self.jit.precompile(mmio, location);

        // Code of dropped blocks is not reused, so a guest that keeps writing
        // new code (an emulator with its own recompiler) fills the arena.
        // Start over with an empty one: what still runs is compiled again.
        if matches!(compilation, Err(JitError::Arena(_))) {
            tracing::info!("PowerPC JIT code arena is full: starting over with an empty one");
            self.jit.clear().expect("PowerPC JIT cache reset");
            self.blocks.clear();
            mmio.clear_code_refcount();
            compilation = self.jit.precompile(mmio, location);
        }

        let compilation = compilation.unwrap_or_else(|error| panic!("PowerPC JIT block {location:?}: {error}"));

        if !compilation.compiled {
            return;
        }

        #[cfg(feature = "jit-map")]
        if let Some(code) = self.jit.code(location) {
            crate::jit::register_jit_code("ppc", location.pc, code.as_ptr() as usize, code.len());
        }

        let spec = self.jit.frontend().block();

        if spec.instrs.is_empty() {
            return;
        }

        for dependency in compilation.activated_dependencies {
            mmio.mark_code(dependency.0 as u32, CODE_LINE_BYTES);
        }

        self.blocks.insert(location, spec.clone());
    }
}

pub struct GekkoJit<const SYSTEM: SystemId> {
    instance: Option<Instance<SYSTEM>>,
    memory: Box<MemoryContext<SYSTEM>>,
    pub(crate) drain_scratch: Vec<u32>,
    #[cfg(feature = "jit-stats")]
    listing_baseline: FxHashMap<CodeLocation, u64>,
}

unsafe impl<const SYSTEM: SystemId> Send for GekkoJit<SYSTEM> {}

impl<const SYSTEM: SystemId> GekkoJit<SYSTEM> {
    pub fn new() -> Self {
        Self {
            instance: None,
            memory: Box::new(MemoryContext {
                system: ptr::null_mut(),
            }),
            drain_scratch: Vec::new(),
            #[cfg(feature = "jit-stats")]
            listing_baseline: FxHashMap::default(),
        }
    }

    fn bind(&mut self, system: &mut System<SYSTEM>) -> &mut Instance<SYSTEM> {
        let base = system.mmio.fastmem_base;
        let cache_ready = system
            .mmio
            .data_cache
            .as_ref()
            .map(|cache| cache.ready.as_ptr() as usize);

        #[cfg(unix)]
        let base = if crate::mmio::fastmem::fault::prepare_thread() {
            base
        } else {
            0
        };

        let host_memory = HostMemory::new(&system.mmio);

        self.instance.take_if(|instance| {
            let frontend = instance.jit.frontend();

            instance.base != base || frontend.cache_ready != cache_ready || frontend.host_memory != host_memory
        });

        if self.instance.is_none() {
            self.flush_with_refcount(&mut system.mmio);
        }

        self.instance
            .get_or_insert_with(|| Instance::new(&mut self.memory, &system.mmio, base, cache_ready, host_memory))
    }

    pub fn run_block(&mut self, system: &mut System<SYSTEM>) {
        self.memory.system = system;

        let instance = self.bind(system);
        instance.jit.frontend().refresh_gqr_ids(&mut system.gekko);

        let mut location = CodeLocation::at(system.gekko.pc);
        #[cfg(not(target_family = "wasm"))]
        let _active = crate::mmio::fastmem::fault::enter(&instance.jit);

        while let Some(missing) = instance
            .jit
            .run_cached(location, system)
            .expect("PowerPC JIT execution")
        {
            instance.compile(&mut system.mmio, missing);
            location = missing;
        }

        self.memory.system = ptr::null_mut();
    }

    pub fn invalidate_line(&mut self, mmio: &mut Mmio<SYSTEM>, line: u32) -> bool {
        let Some(instance) = &mut self.instance else {
            return false;
        };

        let removed = instance
            .jit
            .invalidate_dependency(CodeDependency(line as u64))
            .expect("PowerPC JIT invalidation");

        for location in &removed.locations {
            instance.blocks.remove(location);
        }

        for dependency in removed.released_dependencies {
            mmio.unmark_code(dependency.0 as u32, CODE_LINE_BYTES);
        }

        !removed.locations.is_empty()
    }

    pub fn flush(&mut self) {
        if let Some(instance) = &mut self.instance {
            instance.jit.clear().expect("PowerPC JIT cache reset");
            instance.jit.frontend().forget_gqr_ids();
            instance.blocks.clear();
        }

        self.drain_scratch.clear();
    }

    pub fn flush_with_refcount(&mut self, mmio: &mut Mmio<SYSTEM>) {
        self.flush();
        mmio.clear_code_refcount();
        mmio.pending_icbi.clear();
        mmio.jit_dirty = 0;
        mmio.jit_invalidate_all = false;
    }

    pub fn cached_blocks(&self) -> Vec<crate::jit::cache::CachedBlockPpc> {
        let Some(instance) = &self.instance else {
            return Vec::new();
        };

        instance
            .blocks
            .iter()
            .filter(|(location, _)| location.quantization.is_none())
            .filter(|(_, spec)| {
                spec.pcs()
                    .enumerate()
                    .all(|(index, pc)| pc == spec.start_pc.wrapping_add(index as u32 * 4))
            })
            .map(|(_, spec)| crate::jit::cache::CachedBlockPpc {
                pc: spec.start_pc,
                instr_count: spec.len() as u16,
                hash: crate::jit::cache::hash_words(spec.instrs.iter().copied()),
            })
            .collect()
    }

    #[cfg(feature = "jit-stats")]
    pub fn idle_counts(&self) -> (u64, u64) {
        self.instance
            .as_ref()
            .map_or((0, 0), |instance| instance.jit.frontend().idle_counts())
    }

    #[cfg(feature = "jit-stats")]
    pub fn fault_statistics(&self) -> crate::jit_backend::FaultStatistics {
        self.instance
            .as_ref()
            .map(|instance| instance.jit.fault_statistics())
            .unwrap_or_default()
    }

    #[cfg(feature = "jit-stats")]
    fn statistics(&self) -> Vec<(u64, &BlockSpec)> {
        let Some(instance) = &self.instance else {
            return Vec::new();
        };

        let mut entries: Vec<_> = instance
            .jit
            .frontend()
            .execution_counts()
            .filter_map(|(location, count)| instance.blocks.get(&location).map(|spec| (count, spec)))
            .collect();

        entries.sort_by_key(|(count, spec)| std::cmp::Reverse(count.saturating_mul(spec.len() as u64)));
        entries
    }

    #[cfg(feature = "jit-stats")]
    pub fn dump_hot_blocks_csv(&self, top_k: usize, path: &std::path::Path) -> std::io::Result<()> {
        use std::io::Write;

        let entries = self.statistics();

        crate::profile::write_file_atomic(path, |file| {
            writeln!(
                file,
                "rank,start_pc,executions,instr_count,cycles_estimated,terminator,idle_class"
            )?;

            for (rank, (count, spec)) in entries.iter().take(top_k).enumerate() {
                let idle = super::idle::classify(spec);

                writeln!(
                    file,
                    "{rank},{:#010X},{count},{},{},{:?},{idle:?}",
                    spec.start_pc,
                    spec.len(),
                    count.saturating_mul(spec.cycles()),
                    spec.terminator
                )?;
            }

            Ok(())
        })?;

        let disassembly_path = path.with_file_name(format!(
            "{}-disasm.txt",
            path.file_stem().and_then(|name| name.to_str()).unwrap_or("ppc-heatmap")
        ));

        crate::profile::write_file_atomic(&disassembly_path, |file| {
            for (count, spec) in entries.iter().take(top_k) {
                writeln!(file, "pc={:#010X} executions={count}", spec.start_pc)?;

                for (pc, &word) in spec.pcs().zip(&spec.instrs) {
                    let instruction = disasm::decode_gekko(word)
                        .map_or_else(|| "<undecoded>".to_owned(), |instruction| instruction.to_string());
                    writeln!(file, "{pc:08X} {word:08X} {instruction}")?;
                }
            }

            Ok(())
        })
    }

    #[cfg(feature = "jit-stats")]
    pub fn dump_hot_block_listings(
        &mut self,
        mmio: &Mmio<SYSTEM>,
        top_k: usize,
        depth: usize,
        directory: &std::path::Path,
    ) -> std::io::Result<()> {
        use std::fmt::Write as _;

        let Some(instance) = self.instance.as_mut() else {
            return Ok(());
        };

        let counts: FxHashMap<CodeLocation, u64> = instance.jit.frontend().execution_counts().collect();
        let baseline = std::mem::take(&mut self.listing_baseline);
        let delta = |location: &CodeLocation| {
            let count = counts.get(location).copied().unwrap_or(0);
            count.saturating_sub(baseline.get(location).copied().unwrap_or(0))
        };

        let mut total = 0u64;
        let mut hot: Vec<(u64, u64, usize, CodeLocation)> = Vec::new();

        for location in counts.keys() {
            let Some(spec) = instance.blocks.get(location) else {
                continue;
            };

            let executions = delta(location);
            let weight = executions.saturating_mul(spec.len() as u64);
            total = total.saturating_add(weight);

            if weight > 0 {
                hot.push((weight, executions, spec.len(), *location));
            }
        }

        hot.sort_unstable_by_key(|&(weight, _, _, location)| (std::cmp::Reverse(weight), location.pc));
        hot.truncate(top_k);

        std::fs::create_dir_all(directory)?;

        let separator = "=".repeat(100);
        let mut index_text = String::from("rank pc executions guest_instructions share ppc_instructions host_bytes\n");
        let (mut guest_total, mut host_total) = (0usize, 0usize);

        for (rank, &(weight, executions, guest, root)) in hot.iter().enumerate() {
            let host = instance.jit.code(root).map_or(0, <[u8]>::len);
            guest_total += guest;
            host_total += host;

            let _ = writeln!(
                index_text,
                "{rank:3} {:08X} {executions:10} {weight:12} {:5.2}% {guest:4} {host:6}",
                root.pc,
                weight as f64 * 100.0 / total.max(1) as f64
            );

            let successors_of = |location| instance.jit.successors(location).collect::<Vec<_>>();
            let mut seen = rustc_hash::FxHashSet::from_iter([root]);
            let mut chain = vec![(root, 0usize, successors_of(root))];
            let mut index = 0;

            while index < chain.len() {
                let hops = chain[index].1;

                if hops < depth {
                    for slot in 0..chain[index].2.len() {
                        let successor = chain[index].2[slot];

                        if seen.insert(successor) {
                            chain.push((successor, hops + 1, successors_of(successor)));
                        }
                    }
                }

                index += 1;
            }

            let mut text = String::new();
            let _ = writeln!(
                text,
                "hot block rank {rank} pc={:#010X} executions={executions} guest_instructions={weight} chain={} blocks\n",
                root.pc,
                chain.len()
            );

            for (location, hops, successors) in &chain {
                let successors: Vec<String> = successors
                    .iter()
                    .map(|successor| format!("{:08X}", successor.pc))
                    .collect();

                let _ = writeln!(text, "{separator}");
                let _ = writeln!(
                    text,
                    "block {location:?} hops={hops} executions={} successors=[{}]",
                    delta(location),
                    successors.join(", ")
                );
                let _ = writeln!(text, "{separator}\n");

                let Some(code) = instance.jit.code(*location) else {
                    let _ = writeln!(text, "not compiled\n");
                    continue;
                };
                let address = code.as_ptr() as u64;

                if let Some(spec) = instance.blocks.get(location) {
                    let _ = writeln!(text, "-- ppc ({} instructions, {:?})", spec.len(), spec.terminator);

                    for (pc, &word) in spec.pcs().zip(&spec.instrs) {
                        let instruction = disasm::decode_gekko(word)
                            .map_or_else(|| "<undecoded>".to_owned(), |instruction| instruction.to_string());
                        let _ = writeln!(text, "{pc:08X} {word:08X} {instruction}");
                    }

                    text.push('\n');
                }

                match instance.jit.listing(mmio, *location) {
                    Ok(listing) => {
                        let _ = writeln!(text, "-- gir\n{}\n", listing.gir);
                        let _ = writeln!(text, "-- mir\n{}\n", listing.mir);
                        let _ = writeln!(
                            text,
                            "-- host ({} bytes)\n{}\n",
                            listing.code.len(),
                            crate::jit_backend::disassemble_at(&listing.code, address)
                        );
                    }
                    Err(error) => {
                        let _ = writeln!(text, "listing failed {error}\n");
                    }
                }
            }

            let path = directory.join(format!("{rank:03}-{:08X}.txt", root.pc));
            crate::profile::write_file_atomic(&path, |file| std::io::Write::write_all(file, text.as_bytes()))?;
        }

        let _ = writeln!(
            index_text,
            "total ppc_instructions={guest_total} host_bytes={host_total} host_bytes_per_ppc={:.1}",
            host_total as f64 / guest_total.max(1) as f64
        );

        self.listing_baseline = counts;

        crate::profile::write_file_atomic(&directory.join("index.txt"), |file| {
            std::io::Write::write_all(file, index_text.as_bytes())
        })
    }

    pub fn precompile_blocks(
        &mut self,
        system: &mut System<SYSTEM>,
        blocks: &[crate::jit::cache::CachedBlockPpc],
    ) -> (usize, usize) {
        let instance = self.bind(system);

        let mut compiled = 0;
        let mut skipped = 0;

        for block in blocks {
            let location = CodeLocation::at(block.pc);

            if instance.blocks.contains_key(&location) {
                continue;
            }

            let words = (0..block.instr_count as u32)
                .map(|index| system.mmio.try_fetch_instruction(block.pc.wrapping_add(index * 4)))
                .collect::<Option<Vec<_>>>();
            let valid =
                words.is_some_and(|words| !words.is_empty() && crate::jit::cache::hash_words(words) == block.hash);

            if valid {
                instance.compile(&mut system.mmio, location);
                compiled += 1;
            } else {
                skipped += 1;
            }
        }

        (compiled, skipped)
    }
}
