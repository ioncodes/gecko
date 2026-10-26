use std::collections::BTreeMap;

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

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
struct PortControl {
    #[bits(12)]
    pub power: bool,
    #[bits(13)]
    pub companion_owner: bool,
}

pub(crate) struct Ehci {
    command: Command,
    registers: BTreeMap<u32, u32>,
}

impl Default for Ehci {
    fn default() -> Self {
        Self {
            command: Command::zeroed().with_interrupt_threshold(INTERRUPT_THRESHOLD),
            registers: BTreeMap::new(),
        }
    }
}

impl Ehci {
    pub(crate) fn read(&self, offset: u32) -> u32 {
        match offset {
            STRUCTURAL_PARAMETERS => StructuralParameters::zeroed().with_port_count(PORT_COUNT).raw(),
            COMMAND => self.command.raw(),
            STATUS => Status::zeroed()
                .with_halted(!self.command.run())
                .with_periodic_active(self.command.run() && self.command.periodic_enable())
                .with_async_active(self.command.run() && self.command.async_enable())
                .raw(),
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
                    self.command = Command::zeroed().with_interrupt_threshold(INTERRUPT_THRESHOLD);
                    self.registers
                        .retain(|&offset, _| !(COMMAND..=PORT_END).contains(&offset));
                } else {
                    self.command = command;
                }
            }
            STATUS => {}
            INTERRUPT_ENABLE | FRAME_INDEX | SEGMENT | PERIODIC_LIST | ASYNC_LIST | CONFIGURATION => {
                self.registers.insert(offset, value);
            }
            PORT_START..=PORT_END if value & !(PortControl::POWER_MASK | PortControl::COMPANION_OWNER_MASK) == 0 => {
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
}
