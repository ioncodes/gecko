use std::io;
use std::ops::{Deref, DerefMut};

use super::constants::*;
use super::{FASTMEM_PAGE_BYTES, FASTMEM_PAGE_MASK, FASTMEM_PAGE_SHIFT, PHYS_MASK, RAM_ALIASES};

pub(crate) const STORE_PAGE_SHIFT: u32 = 12;
const STORE_PAGE_BYTES: usize = 1 << STORE_PAGE_SHIFT;
const STORE_PAGES: usize = 1 << (u32::BITS - STORE_PAGE_SHIFT);

pub(crate) fn enabled() -> bool {
    !cfg!(any(feature = "hooks", feature = "no-fastmem"))
}

pub struct Memory(Vec<u8>);

impl Memory {
    pub(crate) fn new(len: usize) -> Self {
        Self(vec![0; len])
    }
}

impl Deref for Memory {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl DerefMut for Memory {
    #[inline]
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.0
    }
}

pub(crate) struct Fastmem {
    stores: Vec<usize>,
    code_pages: Vec<u16>,
}

impl Fastmem {
    pub(crate) fn new(
        ram: &Memory,
        mem2: &Memory,
        _lcache: &Memory,
        cache: Option<(&Memory, &Memory)>,
    ) -> io::Result<Self> {
        let mut stores = vec![0; STORE_PAGES];

        for alias in RAM_ALIASES {
            let (ram, mem2) = match cache {
                Some(cache) if alias == CACHED_ALIAS => cache,
                _ => (ram, mem2),
            };

            for (bank, memory) in [(RAM_BASE, ram), (MEM2_BASE, mem2)] {
                for offset in (0..memory.len()).step_by(STORE_PAGE_BYTES) {
                    stores[((bank | alias) as usize + offset) >> STORE_PAGE_SHIFT] = memory.as_ptr() as usize + offset;
                }
            }
        }

        Ok(Self {
            stores,
            code_pages: vec![0; (ram.len() + mem2.len()) / STORE_PAGE_BYTES],
        })
    }

    pub(crate) fn base(&self) -> usize {
        self.stores.as_ptr() as usize
    }

    pub(crate) fn set_page(&mut self, page: usize, host: usize) -> io::Result<()> {
        let ea = page << FASTMEM_PAGE_SHIFT;

        for offset in (0..FASTMEM_PAGE_BYTES).step_by(STORE_PAGE_BYTES) {
            let phys = (ea + offset) as u32 & PHYS_MASK;
            let code = self.code_index(phys).is_some_and(|index| self.code_pages[index] != 0);

            self.stores[(ea + offset) >> STORE_PAGE_SHIFT] = if host == 0 || code { 0 } else { host + offset };
        }

        Ok(())
    }

    fn code_index(&self, phys: u32) -> Option<usize> {
        let offset = if phys <= RAM_END {
            phys as usize
        } else if (MEM2_BASE..=MEM2_END).contains(&phys) {
            RAM_SIZE + (phys - MEM2_BASE) as usize
        } else {
            return None;
        };

        let index = offset / STORE_PAGE_BYTES;
        (index < self.code_pages.len()).then_some(index)
    }

    pub(crate) fn code_line_changed(&mut self, lut: &[usize], phys: u32, added: bool) {
        let Some(index) = self.code_index(phys) else {
            return;
        };

        let count = &mut self.code_pages[index];
        let was_code = *count != 0;
        if added {
            *count += 1;
        } else {
            *count = count.checked_sub(1).expect("code page refcount underflow");
        }

        let is_code = *count != 0;
        if was_code != is_code {
            self.protect_code_page(lut, phys, is_code);
        }
    }

    fn protect_code_page(&mut self, lut: &[usize], phys: u32, code: bool) {
        let page = phys as usize & !(STORE_PAGE_BYTES - 1);

        for alias in RAM_ALIASES {
            let ea = page | alias as usize;
            let host = lut[ea >> FASTMEM_PAGE_SHIFT];

            if host != 0 {
                let offset = (ea as u32 & FASTMEM_PAGE_MASK) as usize;
                self.stores[ea >> STORE_PAGE_SHIFT] = if code { 0 } else { host + offset };
            }
        }
    }

    pub(crate) fn clear_code(&mut self, lut: &[usize]) {
        for index in 0..self.code_pages.len() {
            if self.code_pages[index] == 0 {
                continue;
            }

            self.code_pages[index] = 0;

            let offset = index * STORE_PAGE_BYTES;
            let phys = if offset < RAM_SIZE {
                offset
            } else {
                MEM2_BASE as usize + offset - RAM_SIZE
            };

            self.protect_code_page(lut, phys as u32, false);
        }
    }
}
