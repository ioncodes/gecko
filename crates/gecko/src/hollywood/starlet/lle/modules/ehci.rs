mod drive;
mod schedule;
mod storage;

use crate::hollywood::starlet::lle::bus::Memory;
use crate::hollywood::starlet::lle::scheduler::STEPS_PER_MICROSECOND;
use crate::system::SystemId;
use drive::Drive;
use std::collections::BTreeMap;
use std::path::Path;

const MICROFRAME: u64 = 125 * STEPS_PER_MICROSECOND;
// Schedule passes return the USBSTS event bits to latch, not qTD status codes.
const EVENT_TRANSFER_COMPLETE: u32 = 1;
const EVENT_TRANSFER_ERROR: u32 = 2;
const EVENT_PORT_CHANGE: u32 = 4;
const EVENT_ASYNC_ADVANCE: u32 = 1 << 5;
const EVENT_MASK: u32 = 0x3f;
const DOORBELL: u32 = 1 << 6;
const CONNECTED: u32 = 1;
const CONNECT_CHANGE: u32 = 2;
const ENABLED: u32 = 4;
const SUSPEND: u32 = 1 << 7;
const RESET: u32 = 1 << 8;
/// Line status J: a full-speed device.
const LINE_J: u32 = 2 << 10;
const POWER: u32 = 1 << 12;
const OWNER: u32 = 1 << 13;
const WAKE_ENABLES: u32 = 7 << 20;

const STRUCTURAL_PARAMETERS: u32 = 0x04;
const COMMAND: u32 = 0x10;
const STATUS: u32 = 0x14;
const INTERRUPT_ENABLE: u32 = 0x18;
const FRAME_INDEX: u32 = 0x1C;
const SEGMENT: u32 = 0x20;
const PERIODIC_LIST: u32 = 0x24;
const ASYNC_LIST: u32 = 0x28;
const CONFIGURATION: u32 = 0x50;
const PORT_START: u32 = 0x54;
const PORT_END: u32 = 0x5C;
const PORT_COUNT: u8 = 3;
const INTERRUPT_THRESHOLD: u8 = 8;

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
struct StructuralParameters {
    #[bits(0..=3)]
    pub port_count: u8,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
struct Command {
    #[bits(0)]
    pub run: bool,
    #[bits(1)]
    pub reset: bool,
    #[bits(4)]
    pub periodic_enable: bool,
    #[bits(5)]
    pub async_enable: bool,
    #[bits(16..=23)]
    pub interrupt_threshold: u8,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
struct Status {
    #[bits(0..=5)]
    pub interrupts: u8,
    #[bits(12)]
    pub halted: bool,
    #[bits(14)]
    pub periodic_active: bool,
    #[bits(15)]
    pub async_active: bool,
}

pub(crate) struct Ehci {
    command: Command,
    registers: BTreeMap<u32, u32>,
    drive: Option<Drive>,
    events: u32,
    mask: u32,
    frame: u32,
    last_tick: u64,
}

impl Default for Ehci {
    fn default() -> Self {
        Self {
            command: Command::zeroed().with_interrupt_threshold(INTERRUPT_THRESHOLD),
            registers: BTreeMap::new(),
            drive: None,
            events: 0,
            mask: 0,
            frame: 0,
            last_tick: 0,
        }
    }
}

impl Ehci {
    pub(crate) fn attach(&mut self, path: &Path, read_only: bool) -> std::io::Result<()> {
        self.drive = Some(Drive::open(path, read_only)?);
        self.reset();
        Ok(())
    }

    pub(crate) fn reset(&mut self) {
        self.registers.clear();
        self.reset_controller();
    }

    fn reset_controller(&mut self) {
        // HCRESET leaves Hollywood's USB PHY registers outside the operational block intact.
        self.command = Command::zeroed().with_interrupt_threshold(INTERRUPT_THRESHOLD);
        self.events = 0;
        self.mask = 0;
        self.frame = 0;
        self.registers
            .retain(|&offset, _| !(COMMAND..=PORT_END).contains(&offset));
        if let Some(drive) = &mut self.drive {
            drive.reset();
        }
    }

    pub(crate) fn attached(&self) -> bool {
        self.drive.is_some()
    }

    pub(crate) fn irq_pending(&self) -> bool {
        self.attached() && self.events & self.mask != 0
    }

    pub(crate) fn tick<const SYSTEM: SystemId>(&mut self, now: u64, memory: &mut Memory<SYSTEM>) {
        let tick = now / MICROFRAME;
        let elapsed = tick.saturating_sub(self.last_tick);
        self.last_tick = tick;
        if !self.attached() || !self.command.run() || elapsed == 0 {
            return;
        }
        self.frame = self.frame.wrapping_add(elapsed as u32) & 0x3fff;
        if !self.command.async_enable() || self.read(PORT_START) & (ENABLED | SUSPEND) != ENABLED {
            return;
        }
        let start = self.read(ASYNC_LIST);
        if let Some(drive) = &mut self.drive {
            self.events |= schedule::poll(memory, drive, start);
        }
    }

    pub(crate) fn read(&self, offset: u32) -> u32 {
        match offset {
            0 if self.attached() => 0x0100_0010, // EHCI 1.0, operational registers at 0x10
            8 | 12 if self.attached() => 0,
            STRUCTURAL_PARAMETERS => StructuralParameters::zeroed().with_port_count(PORT_COUNT).raw(),
            COMMAND => self.command.raw(),
            STATUS => Status::zeroed()
                .with_interrupts((self.events & EVENT_MASK) as u8)
                .with_halted(!self.command.run())
                .with_periodic_active(self.command.run() && self.command.periodic_enable())
                .with_async_active(self.command.run() && self.command.async_enable())
                .raw(),
            INTERRUPT_ENABLE if self.attached() => self.mask,
            FRAME_INDEX if self.attached() => self.frame,
            INTERRUPT_ENABLE
            | FRAME_INDEX
            | SEGMENT
            | PERIODIC_LIST
            | ASYNC_LIST
            | CONFIGURATION
            | PORT_START..=PORT_END => self.registers.get(&offset).copied().unwrap_or(0),
            _ => {
                tracing::error!(offset = format!("{offset:#04X}"), "unhandled EHCI register read");
                self.registers.get(&offset).copied().unwrap_or(0)
            }
        }
    }

    pub(crate) fn write(&mut self, offset: u32, value: u32) {
        match offset {
            COMMAND => {
                let command = Command::from_raw(value);
                if command.reset() {
                    self.reset_controller();
                } else if !self.attached() {
                    self.command = command;
                } else {
                    // No prefetched queue heads survive a pass (EHCI 4.8.2).
                    if value & DOORBELL != 0 {
                        self.events |= EVENT_ASYNC_ADVANCE;
                    }
                    self.command = Command::from_raw(value & !DOORBELL);
                }
            }
            STATUS => self.events &= !value,
            INTERRUPT_ENABLE if self.attached() => self.mask = value & EVENT_MASK,
            FRAME_INDEX if self.attached() => self.frame = value & 0x3fff,
            CONFIGURATION if self.attached() => self.route_ports(value & 1),
            PORT_START..=PORT_END if self.attached() => self.write_port(offset, value),
            // Without a drive, preserve the original stub's unmasked register readback.
            INTERRUPT_ENABLE | FRAME_INDEX | SEGMENT | PERIODIC_LIST | ASYNC_LIST | CONFIGURATION => {
                self.registers.insert(offset, value);
            }
            PORT_START..=PORT_END if value & !(POWER | OWNER) == 0 => {
                self.registers.insert(offset, value);
            }
            _ => {
                tracing::error!(
                    offset = format!("{offset:#04X}"),
                    value = format!("{value:08X}"),
                    "unhandled EHCI register write"
                );
                self.registers.insert(offset, value);
            }
        }
    }

    fn route_ports(&mut self, configured: u32) {
        // EHCI 2.3.8: ports route to the companions until software sets CF.
        if self.read(CONFIGURATION) == configured {
            return;
        }
        self.registers.insert(CONFIGURATION, configured);
        for offset in (PORT_START..=PORT_END).step_by(4) {
            let owner = if configured == 0 { OWNER } else { 0 };
            self.registers.insert(offset, POWER | owner);
        }
        if configured != 0 {
            self.registers.insert(PORT_START, POWER | CONNECTED | CONNECT_CHANGE);
            // The third port has a built-in full-speed device on a real Wii. d2x's own EHCI
            // driver waits until this port reads anything but a bare 0x1000 before it starts.
            self.registers.insert(PORT_END, POWER | CONNECTED | LINE_J);
            self.events |= EVENT_PORT_CHANGE;
        }
    }

    fn write_port(&mut self, offset: u32, value: u32) {
        let old = self.read(offset);
        let mut port = POWER | (value & (OWNER | RESET | SUSPEND | WAKE_ENABLES));
        if offset == PORT_START
            && self.read(CONFIGURATION) != 0
            && value & OWNER == 0
            && let Some(drive) = &mut self.drive
        {
            // PORTSC change bits are write-one-to-clear. Only completing a high-speed
            // reset can set Enable; software may clear it but cannot set it directly.
            port |= CONNECTED | (old & CONNECT_CHANGE & !value);
            if old & OWNER != 0 {
                port |= CONNECT_CHANGE;
                self.events |= EVENT_PORT_CHANGE;
            }
            if value & RESET == 0 && old & RESET != 0 {
                drive.reset();
                port |= ENABLED;
            } else if value & RESET == 0 {
                port |= old & value & ENABLED;
            }
        }
        self.registers.insert(offset, port);
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    #[test]
    fn empty_controller_preserves_stub_registers() {
        let mut controller = Ehci::default();
        let offsets = [
            0,
            8,
            12,
            FRAME_INDEX,
            INTERRUPT_ENABLE,
            PORT_START,
            PORT_END,
            CONFIGURATION,
        ];
        for offset in offsets {
            assert_eq!(controller.read(offset), 0);
            controller.write(offset, 0xffff_ffff);
        }
        controller.write(COMMAND, DOORBELL | 0x31);
        assert_eq!(controller.read(COMMAND), DOORBELL | 0x31);
        assert_eq!(controller.read(STATUS), 3 << 14);
        assert!(!controller.irq_pending());
        for offset in offsets {
            assert_eq!(controller.read(offset), u32::MAX);
        }
        controller.write(COMMAND, 2);
        for offset in offsets {
            assert_eq!(controller.read(offset), if offset < COMMAND { u32::MAX } else { 0 });
        }
    }

    #[test]
    fn routing_reset_and_interrupt_acknowledgement() {
        let image = tempfile::NamedTempFile::new().unwrap();
        image.as_file().set_len(512).unwrap();
        let mut controller = Ehci::default();
        controller.attach(image.path(), false).unwrap();
        assert_eq!(controller.read(PORT_START) & CONNECTED, 0);
        controller.write(CONFIGURATION, 1);
        assert_eq!(controller.read(PORT_START), POWER | CONNECTED | CONNECT_CHANGE);
        assert_eq!(controller.read(PORT_START + 4), POWER);
        assert_eq!(controller.read(PORT_END), POWER | CONNECTED | LINE_J);
        assert!(!controller.irq_pending());
        controller.write(INTERRUPT_ENABLE, EVENT_PORT_CHANGE | EVENT_ASYNC_ADVANCE);
        assert!(controller.irq_pending());
        controller.write(STATUS, EVENT_PORT_CHANGE);
        assert!(!controller.irq_pending());
        controller.write(PORT_START, CONNECT_CHANGE | RESET);
        controller.write(PORT_START, 0);
        assert_eq!(controller.read(PORT_START), POWER | CONNECTED | ENABLED);
        controller.write(COMMAND, DOORBELL | 0x21);
        assert_eq!(controller.read(COMMAND) & DOORBELL, 0);
        assert!(controller.irq_pending());
        controller.write(COMMAND, 2);
        assert_eq!(controller.read(STATUS), 1 << 12);
        controller.write(CONFIGURATION, 1);
        assert_ne!(controller.read(PORT_START) & CONNECTED, 0);
    }
}
