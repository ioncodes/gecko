use super::constants::{CACHED_ALIAS, MEM2_BASE, MEM2_END, RAM_END, UNCACHED_ALIAS};
use super::{
    CODE_LINE_BYTES, CODE_LINE_MASK, CODE_LINE_SHIFT, FASTMEM_PAGE_BYTES, FASTMEM_PAGE_SHIFT, Memory, Mmio, PHYS_MASK,
};
use crate::system::SystemId;

pub(crate) const LINE_BYTES: usize = CODE_LINE_BYTES as usize;
const WAYS: usize = 8;
const SETS: usize = 128;
const READY_FLAGS: usize = ready_index(PHYS_MASK) + 1;

pub(crate) fn is_cached_ram(phys: u32) -> bool {
    phys <= RAM_END || (MEM2_BASE..=MEM2_END).contains(&phys)
}

const fn ready_index(phys: u32) -> usize {
    (phys >> CODE_LINE_SHIFT) as usize + 1
}

fn set_index(address: u32) -> usize {
    (address >> CODE_LINE_SHIFT) as usize % SETS
}

struct Bank {
    base: u32,
    data: Memory,
    clean: Vec<u8>,
    valid: Vec<bool>,
}

impl Bank {
    fn new(base: u32, data: Memory) -> Self {
        let len = data.len();

        Self {
            base,
            data,
            clean: vec![0; len],
            valid: vec![false; len / LINE_BYTES],
        }
    }

    fn load(&mut self, start: usize, line: &[u8; LINE_BYTES]) {
        let range = start..start + LINE_BYTES;

        self.data[range.clone()].copy_from_slice(line);
        self.clean[range].copy_from_slice(line);
        self.valid[start / LINE_BYTES] = true;
    }
}

pub(crate) struct DataCache {
    enabled: bool,
    mem1: Bank,
    mem2: Bank,
    pub(crate) ready: Vec<u8>,
    resident: [[Option<u32>; WAYS]; SETS],
    next_way: [usize; SETS],
}

impl DataCache {
    fn bank(&self, phys: u32) -> (&Bank, usize) {
        let bank = if phys <= RAM_END { &self.mem1 } else { &self.mem2 };
        let offset = (phys - bank.base) as usize;

        (bank, offset)
    }

    fn bank_mut(&mut self, phys: u32) -> (&mut Bank, usize) {
        let bank = if phys <= RAM_END {
            &mut self.mem1
        } else {
            &mut self.mem2
        };
        let offset = (phys - bank.base) as usize;

        (bank, offset)
    }

    fn is_valid(&self, address: u32) -> bool {
        let (bank, offset) = self.bank(address);

        bank.valid[offset / LINE_BYTES]
    }

    fn page_pointer(&self, phys: u32) -> usize {
        if !self.enabled {
            return 0;
        }

        let (bank, offset) = self.bank(phys);

        bank.data.as_ptr() as usize + offset
    }

    fn invalidate_all(&mut self) {
        self.resident.fill([None; WAYS]);
        self.next_way.fill(0);
        self.mem1.valid.fill(false);
        self.mem2.valid.fill(false);
    }

    fn invalidate_line(&mut self, address: u32) {
        let (bank, offset) = self.bank_mut(address);
        bank.valid[offset / LINE_BYTES] = false;

        if let Some(slot) = self.resident[set_index(address)]
            .iter_mut()
            .find(|slot| **slot == Some(address))
        {
            *slot = None;
        }

        self.ready[ready_index(address)] = u8::from(!self.enabled);
    }

    fn refresh_ready(&mut self) {
        for bank in [&self.mem1, &self.mem2] {
            let first = ready_index(bank.base);
            let flags = &mut self.ready[first..first + bank.valid.len()];

            for (flag, &valid) in flags.iter_mut().zip(&bank.valid) {
                *flag = u8::from(!self.enabled || valid);
            }
        }
    }
}

impl<const SYSTEM: SystemId> Mmio<SYSTEM> {
    pub(crate) fn enable_data_cache(&mut self) {
        #[cfg(feature = "jit")]
        let shared = self.fastmem.is_some();

        #[cfg(feature = "jit")]
        let allocate = |len| {
            if shared {
                Memory::shared(len).expect("allocate cached RAM")
            } else {
                Memory::owned(len)
            }
        };

        #[cfg(not(feature = "jit"))]
        let allocate = |len| vec![0; len];

        let cache = DataCache {
            enabled: false,
            mem1: Bank::new(0, allocate(self.ram.len())),
            mem2: Bank::new(MEM2_BASE, allocate(self.mem2.len())),
            ready: vec![1; READY_FLAGS],
            resident: [[None; WAYS]; SETS],
            next_way: [0; SETS],
        };

        #[cfg(feature = "jit")]
        if shared {
            let mapping = super::fastmem::Fastmem::with_cache(
                &self.ram,
                &self.mem2,
                &self.lcache,
                &cache.mem1.data,
                &cache.mem2.data,
            )
            .expect("map cached RAM");

            self.fastmem_base = mapping.base();
            self.fastmem = Some(mapping);
        }

        self.data_cache = Some(cache);
        self.refresh_data_cache_pages();
    }

    fn data_cache(&self) -> &DataCache {
        self.data_cache.as_ref().expect("data cache enabled")
    }

    fn data_cache_mut(&mut self) -> &mut DataCache {
        self.data_cache.as_mut().expect("data cache enabled")
    }

    pub(crate) fn data_cache_page_host(&self, ea: u32, host: usize) -> usize {
        let phys = ea & PHYS_MASK;

        let Some(cache) = &self.data_cache else {
            return host;
        };

        if !is_cached_ram(phys) {
            return host;
        }

        match ea & !PHYS_MASK {
            UNCACHED_ALIAS => host,
            CACHED_ALIAS if host != 0 && !self.efb_writeback_pages.contains(&(phys >> FASTMEM_PAGE_SHIFT)) => {
                cache.page_pointer(phys)
            }
            _ => 0,
        }
    }

    fn refresh_data_cache_pages(&mut self) {
        for (base, len) in [(0, self.ram.len()), (MEM2_BASE, self.mem2.len())] {
            for offset in (0..len).step_by(FASTMEM_PAGE_BYTES) {
                let phys = base + offset as u32;
                let host = self.data_cache().page_pointer(phys);

                self.set_fastmem_page(phys, 0);
                self.set_fastmem_page(phys | CACHED_ALIAS, host);
            }
        }
    }

    pub(crate) fn configure_data_cache(&mut self, enabled: bool, invalidate: bool) {
        let Some(cache) = &mut self.data_cache else {
            return;
        };

        let changed = cache.enabled != enabled;
        cache.enabled = enabled;

        if invalidate {
            cache.invalidate_all();
        }

        if changed || invalidate {
            cache.refresh_ready();
        }

        if changed {
            self.refresh_data_cache_pages();
        }
    }

    fn fill_data_line(&mut self, phys: u32) {
        let address = phys & CODE_LINE_MASK;
        let set = set_index(address);

        let cache = self.data_cache();
        if cache.is_valid(address) {
            return;
        }

        let way = cache.resident[set]
            .iter()
            .position(Option::is_none)
            .unwrap_or(cache.next_way[set]);

        if let Some(evicted) = cache.resident[set][way] {
            self.maintain_data_cache(evicted, true, true);
        }

        let line: [u8; LINE_BYTES] = self.phys_slice(address, LINE_BYTES).try_into().unwrap();

        let cache = self.data_cache_mut();
        cache.resident[set][way] = Some(address);
        cache.next_way[set] = (way + 1) % WAYS;
        cache.ready[ready_index(address)] = 1;

        let (bank, start) = cache.bank_mut(address);
        bank.load(start, &line);
    }

    fn fill_data_range(&mut self, phys: u32, len: usize) {
        self.fill_data_line(phys);

        if phys as usize % LINE_BYTES + len > LINE_BYTES {
            self.fill_data_line(phys + len as u32 - 1);
        }
    }

    pub(crate) fn cached_read<const N: usize>(&mut self, phys: u32) -> [u8; N] {
        self.fill_data_range(phys, N);

        let (bank, offset) = self.data_cache().bank(phys);

        bank.data[offset..offset + N].try_into().unwrap()
    }

    pub(crate) fn cached_write(&mut self, phys: u32, data: &[u8]) {
        self.fill_data_range(phys, data.len());

        let (bank, offset) = self.data_cache_mut().bank_mut(phys);

        bank.data[offset..offset + data.len()].copy_from_slice(data);
    }

    pub(crate) fn maintain_data_cache(&mut self, phys: u32, writeback: bool, invalidate: bool) {
        if is_cached_ram(phys) && self.data_cache.is_some() {
            self.maintain_data_line(phys & CODE_LINE_MASK, writeback, invalidate);
        }

        if writeback {
            self.mark_memory_dirty_range(phys & CODE_LINE_MASK, CODE_LINE_BYTES);
        }
    }

    fn maintain_data_line(&mut self, address: u32, writeback: bool, invalidate: bool) {
        let cache = self.data_cache_mut();
        if !cache.is_valid(address) {
            return;
        }

        let (bank, start) = cache.bank_mut(address);
        let range = start..start + LINE_BYTES;
        let line: [u8; LINE_BYTES] = bank.data[range.clone()].try_into().unwrap();
        let dirty = writeback && line[..] != bank.clean[range.clone()];

        if dirty {
            bank.clean[range].copy_from_slice(&line);
        }

        if invalidate {
            cache.invalidate_line(address);
        }

        if dirty {
            self.phys_slice_mut(address, LINE_BYTES).copy_from_slice(&line);
        }
    }
}
