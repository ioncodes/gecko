use std::io;
use std::ops::{Deref, DerefMut, Range, RangeInclusive};

use region::Protection;

use super::constants::*;
use super::{FASTMEM_PAGE_BYTES, FASTMEM_PAGE_SHIFT, PHYS_MASK, RAM_ALIASES};

pub(crate) mod fault;

#[cfg(unix)]
mod unix;

#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as os;

#[cfg(windows)]
use windows as os;

pub(crate) const GUEST_ADDRESS_SPACE: usize = 1 << 32;
pub(crate) const RESERVATION_BYTES: usize = GUEST_ADDRESS_SPACE + VIEW_GRANULARITY;
const VIEW_GRANULARITY: usize = 64 << 10;

pub(crate) fn enabled() -> bool {
    !cfg!(any(feature = "hooks", feature = "no-fastmem"))
}

pub struct Memory {
    backing: Backing,
    len: usize,
}

enum Backing {
    Shared(os::Shared),
    Owned(Vec<u8>),
}

impl Memory {
    pub(crate) fn new(len: usize) -> Self {
        if !enabled() {
            return Self::owned(len);
        }

        Self::shared(len).unwrap_or_else(|_| Self::owned(len))
    }

    fn owned(len: usize) -> Self {
        Self {
            backing: Backing::Owned(vec![0; len]),
            len,
        }
    }

    fn shared(len: usize) -> io::Result<Self> {
        if len == 0 {
            return Ok(Self::owned(0));
        }

        let backing = os::Shared::new(len.next_multiple_of(VIEW_GRANULARITY))?;

        Ok(Self {
            backing: Backing::Shared(backing),
            len,
        })
    }
}

impl Deref for Memory {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &[u8] {
        match &self.backing {
            Backing::Owned(data) => data,
            Backing::Shared(data) => unsafe { std::slice::from_raw_parts(data.address() as *const u8, self.len) },
        }
    }
}

impl DerefMut for Memory {
    #[inline]
    fn deref_mut(&mut self) -> &mut [u8] {
        match &mut self.backing {
            Backing::Owned(data) => data,
            Backing::Shared(data) => unsafe { std::slice::from_raw_parts_mut(data.address() as *mut u8, self.len) },
        }
    }
}

struct View {
    ea: u32,
    len: usize,
    backing: usize,
}

impl View {
    fn contains(&self, ea: usize) -> bool {
        (self.ea as usize..self.ea as usize + self.len).contains(&ea)
    }
}

pub(crate) struct AddressSpace {
    reservation: os::Reservation,
    views: Vec<View>,
}

impl AddressSpace {
    pub(crate) fn new() -> io::Result<Self> {
        if !fault::install() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "cannot install the fastmem fault handler",
            ));
        }

        Ok(Self {
            reservation: os::Reservation::new(RESERVATION_BYTES)?,
            views: Vec::new(),
        })
    }

    pub(crate) fn map(
        &mut self,
        ea: u32,
        memory: &Memory,
        range: Range<usize>,
        protection: Protection,
    ) -> io::Result<()> {
        let Backing::Shared(backing) = &memory.backing else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "fastmem views need shared backing",
            ));
        };
        let len = range.len();
        let mapped = len.next_multiple_of(VIEW_GRANULARITY);

        self.reservation.map(ea as usize, mapped, backing, range.start)?;
        self.protect(ea as usize, len, protection)?;

        if mapped > len {
            self.protect(ea as usize + len, mapped - len, Protection::NONE)?;
        }

        self.views.push(View {
            ea,
            len,
            backing: memory.as_ptr() as usize + range.start,
        });

        Ok(())
    }

    pub(crate) fn base(&self) -> usize {
        self.reservation.base()
    }

    fn protect(&self, ea: usize, len: usize, protection: Protection) -> io::Result<()> {
        let address = (self.base() + ea) as *const u8;

        unsafe { region::protect(address, len, protection) }.map_err(io::Error::other)
    }

    fn view(&self, ea: usize) -> Option<&View> {
        self.views.iter().find(|view| view.contains(ea))
    }

    pub(crate) fn ranges(&self) -> impl Iterator<Item = RangeInclusive<u32>> {
        self.views.iter().map(|view| view.ea..=view.ea + (view.len as u32 - 1))
    }

    pub(crate) fn slice(&self, ea: u32, len: usize) -> Option<&[u8]> {
        let view = self.view(ea as usize)?;
        if len > view.len - (ea as usize - view.ea as usize) {
            return None;
        }

        Some(unsafe { std::slice::from_raw_parts((self.base() + ea as usize) as *const u8, len) })
    }
}

pub(crate) struct Fastmem {
    space: AddressSpace,
    code_pages: Vec<u16>,
    host_page_bytes: usize,
    page_hosts: Vec<usize>,
}

impl Fastmem {
    pub(crate) fn new(
        ram: &Memory,
        mem2: &Memory,
        lcache: &Memory,
        cache: Option<(&Memory, &Memory)>,
    ) -> io::Result<Self> {
        let host_page_bytes = region::page::size();
        if !FASTMEM_PAGE_BYTES.is_multiple_of(host_page_bytes) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "host page size incompatible with fastmem",
            ));
        }

        let mut mapping = Self {
            space: AddressSpace::new()?,
            code_pages: vec![0; (ram.len() + mem2.len()) / host_page_bytes],
            host_page_bytes,
            page_hosts: vec![usize::MAX; super::FASTMEM_LUT_PAGES],
        };

        for alias in RAM_ALIASES {
            let (ram, mem2) = match cache {
                Some(cache) if alias == CACHED_ALIAS => cache,
                _ => (ram, mem2),
            };

            mapping.space.map(alias, ram, 0..ram.len(), Protection::READ_WRITE)?;

            if !mem2.is_empty() {
                mapping
                    .space
                    .map(MEM2_BASE | alias, mem2, 0..mem2.len(), Protection::READ_WRITE)?;
            }
        }

        mapping
            .space
            .map(LCACHE_BASE, lcache, 0..lcache.len(), Protection::NONE)?;

        Ok(mapping)
    }

    pub(crate) fn base(&self) -> usize {
        self.space.base()
    }

    pub(crate) fn set_page(&mut self, page: usize, host: usize) -> io::Result<()> {
        if self.page_hosts[page] == host {
            return Ok(());
        }

        self.page_hosts[page] = host;

        let ea = page << FASTMEM_PAGE_SHIFT;
        let Some(view) = self.space.view(ea) else {
            assert_eq!(host, 0, "LUT entry outside fastmem backing views");
            return Ok(());
        };

        assert!(
            host == 0 || host == view.backing + ea - view.ea as usize,
            "fastmem/LUT backing mismatch"
        );

        if host == 0 {
            return self.space.protect(ea, FASTMEM_PAGE_BYTES, Protection::NONE);
        }

        let protection = |offset: usize| {
            let phys = (ea + offset) as u32 & PHYS_MASK;
            let code = self.code_index(phys).is_some_and(|index| self.code_pages[index] != 0);

            if code { Protection::READ } else { Protection::READ_WRITE }
        };

        let mut start = 0;
        while start < FASTMEM_PAGE_BYTES {
            let run = protection(start);

            let mut end = start + self.host_page_bytes;
            while end < FASTMEM_PAGE_BYTES && protection(end) == run {
                end += self.host_page_bytes;
            }

            self.space.protect(ea + start, end - start, run)?;
            start = end;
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

        let index = offset / self.host_page_bytes;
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

    fn protect_code_page(&self, lut: &[usize], phys: u32, code: bool) {
        let page = phys as usize & !(self.host_page_bytes - 1);
        let protection = if code { Protection::READ } else { Protection::READ_WRITE };

        for alias in RAM_ALIASES {
            let ea = page | alias as usize;
            if lut[ea >> FASTMEM_PAGE_SHIFT] != 0 {
                self.space
                    .protect(ea, self.host_page_bytes, protection)
                    .expect("cannot update JIT code page protection");
            }
        }
    }

    pub(crate) fn clear_code(&mut self, lut: &[usize]) {
        for index in 0..self.code_pages.len() {
            if self.code_pages[index] == 0 {
                continue;
            }

            self.code_pages[index] = 0;

            let offset = index * self.host_page_bytes;
            let phys = if offset < RAM_SIZE {
                offset
            } else {
                MEM2_BASE as usize + offset - RAM_SIZE
            };

            self.protect_code_page(lut, phys as u32, false);
        }
    }
}
