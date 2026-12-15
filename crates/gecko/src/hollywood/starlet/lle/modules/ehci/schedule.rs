use super::drive::{Drive, IN};
use super::{EVENT_TRANSFER_COMPLETE, EVENT_TRANSFER_ERROR};
use crate::hollywood::starlet::lle::bus::Memory;
use crate::system::SystemId;

const TERMINATE: u32 = 1;
const POINTER: u32 = !31;
const ACTIVE: u32 = 1 << 7;
const HALTED: u32 = 1 << 6;
const DATA_BUFFER_ERROR: u32 = 1 << 5;
const INTERRUPT: u32 = 1 << 15;
const TOGGLE: u32 = 1 << 31;
const LENGTH: u32 = 0x7fff << 16;
const PAGE: u32 = 7 << 12;
const OFFSET: u32 = 0xfff;

// EHCI 3.5: two links, a token and five 4 KiB buffer pointers.
struct Transfer {
    next: u32,
    alternate: u32,
    token: u32,
    buffers: [u32; 5],
}

impl Transfer {
    fn parse(data: &[u8]) -> Self {
        let mut words = data
            .chunks_exact(4)
            .map(|word| u32::from_le_bytes(word.try_into().unwrap()));
        Self {
            next: words.next().unwrap(),
            alternate: words.next().unwrap(),
            token: words.next().unwrap(),
            buffers: std::array::from_fn(|_| words.next().unwrap()),
        }
    }

    fn length(&self) -> usize {
        ((self.token & LENGTH) >> 16) as usize
    }

    fn pid(&self) -> u8 {
        ((self.token >> 8) & 3) as u8
    }

    fn link(&self) -> u32 {
        if self.length() != 0 && self.alternate & TERMINATE == 0 {
            self.alternate
        } else {
            self.next
        }
    }

    fn visit_pages(&self, mut data: &mut [u8], mut visit: impl FnMut(u32, &mut [u8])) {
        let page = ((self.token & PAGE) >> 12) as usize;
        let mut offset = self.buffers[0] & OFFSET;
        for pointer in &self.buffers[page..] {
            if data.is_empty() {
                break;
            }
            let count = data.len().min((4096 - offset) as usize);
            let (chunk, rest) = data.split_at_mut(count);
            visit((pointer & !OFFSET) | offset, chunk);
            offset = 0;
            data = rest;
        }
    }

    fn execute<const SYSTEM: SystemId>(
        &mut self,
        memory: &mut Memory<SYSTEM>,
        drive: &mut Drive,
        endpoint: u32,
    ) -> u32 {
        let page = (self.token & PAGE) >> 12;
        let offset = self.buffers[0] & OFFSET;
        let max_packet = ((endpoint >> 16) & 0x7ff) as usize;
        self.token &= !ACTIVE;
        if page >= 5 || offset + self.length() as u32 > (5 - page) * 4096 || max_packet == 0 {
            self.token |= HALTED | DATA_BUFFER_ERROR;
            return EVENT_TRANSFER_ERROR;
        }

        let mut data = vec![0; self.length()];
        if self.pid() != IN {
            self.visit_pages(&mut data, |address, chunk| {
                chunk.copy_from_slice(&memory.read(address, chunk.len()))
            });
        }
        let number = ((endpoint >> 8) & 15) as u8;
        let Some(count) = drive.transfer(number, self.pid(), &mut data) else {
            tracing::warn!(number, token = self.token, "USB endpoint stalled");
            self.token |= HALTED;
            return EVENT_TRANSFER_ERROR;
        };
        if self.pid() == IN {
            self.visit_pages(&mut data[..count], |address, chunk| memory.write(address, chunk));
        }

        let short = count < data.len();
        let packets = if short || count == 0 {
            count / max_packet + 1
        } else {
            count.div_ceil(max_packet)
        };
        if packets % 2 != 0 {
            self.token ^= TOGGLE;
        }
        let end = offset + count as u32;
        self.buffers[0] = (self.buffers[0] & !OFFSET) | (end & OFFSET);
        self.token &= !(LENGTH | PAGE);
        self.token |= ((data.len() - count) as u32) << 16;
        self.token |= (page + end / 4096) << 12;
        if short || self.token & INTERRUPT != 0 {
            EVENT_TRANSFER_COMPLETE
        } else {
            0
        }
    }

    fn write_overlay<const SYSTEM: SystemId>(&self, memory: &mut Memory<SYSTEM>, head: u32, current: u32) {
        let mut overlay = [0; 36];
        let words = [current, self.next, self.alternate, self.token];
        for (chunk, word) in overlay.chunks_exact_mut(4).zip(words.into_iter().chain(self.buffers)) {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        memory.write(head + 12, &overlay);
        memory.write(current + 8, &self.token.to_le_bytes());
    }
}

fn process_head<const SYSTEM: SystemId>(memory: &mut Memory<SYSTEM>, drive: &mut Drive, head: u32, data: &[u8]) -> u32 {
    let endpoint = u32::from_le_bytes(data[4..8].try_into().unwrap());
    if endpoint & 0x7f != u32::from(drive.address) {
        return 0;
    }
    let mut current = u32::from_le_bytes(data[12..16].try_into().unwrap()) & POINTER;
    let mut overlay = Transfer::parse(&data[16..]);
    if overlay.token & HALTED != 0 {
        return 0;
    }
    if overlay.token & ACTIVE == 0 {
        let link = overlay.link();
        if link & TERMINATE != 0 {
            return 0;
        }
        current = link & POINTER;
        let mut transfer = Transfer::parse(&memory.read(current, 32));
        if transfer.token & ACTIVE == 0 {
            return 0;
        }
        // With DTC clear the endpoint, not the qTD, owns the data toggle.
        if endpoint & (1 << 14) == 0 {
            transfer.token = (transfer.token & !TOGGLE) | (overlay.token & TOGGLE);
        }
        overlay = transfer;
    }
    let events = overlay.execute(memory, drive, endpoint);
    overlay.write_overlay(memory, head, current);
    events
}

pub(super) fn poll<const SYSTEM: SystemId>(memory: &mut Memory<SYSTEM>, drive: &mut Drive, start: u32) -> u32 {
    let mut head = start & POINTER;
    let mut events = 0;
    // One qTD per endpoint per pass. Bound malformed rings that never return to the head.
    for _ in 0..256 {
        let data = memory.read(head, 48);
        let link = u32::from_le_bytes(data[..4].try_into().unwrap());
        if link & 7 != 2 {
            tracing::warn!(head, link, "invalid EHCI asynchronous queue link");
            break;
        }
        events |= process_head(memory, drive, head, &data);
        head = link & POINTER;
        if head == start & POINTER {
            break;
        }
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_packet_uses_alternate_and_pages_are_not_contiguous() {
        let words = [0x120u32, 0x160, 0x0008_8180, 0x1ffe, 0x9000, 0, 0, 0];
        let data: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        let mut transfer = Transfer::parse(&data);
        assert_eq!(transfer.pid(), IN);
        assert_eq!(transfer.length(), 8);
        let mut pages = Vec::new();
        transfer.visit_pages(&mut [0; 8], |address, bytes| pages.push((address, bytes.len())));
        assert_eq!(pages, [(0x1ffe, 2), (0x9000, 6)]);
        assert_eq!(transfer.link(), 0x160);
        transfer.token &= !LENGTH;
        assert_eq!(transfer.link(), 0x120);
    }
}
