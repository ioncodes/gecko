use std::collections::BTreeMap;

const REVISION: u32 = 0x00;
const CONTROL: u32 = 0x04;
const COMMAND_STATUS: u32 = 0x08;
const INTERRUPT_ENABLE: u32 = 0x10;
const INTERRUPT_DISABLE: u32 = 0x14;
const ROOT_HUB_DESCRIPTOR_A: u32 = 0x48;

const OHCI_REVISION: u32 = 0x10;

#[chapa::bitenum]
#[derive(Debug, PartialEq, Eq)]
enum FunctionalState {
    Reset = 0,
    Resume = 1,
    Operational = 2,
    #[fallback]
    Suspend = 3,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug, Default)]
struct Control {
    #[bits(6..=7)]
    pub state: FunctionalState,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct CommandStatus {
    #[bits(0)]
    pub reset: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug, Default)]
struct InterruptEnable {
    #[bits(31)]
    pub master: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
struct RootHubDescriptorA {
    #[bits(0..=7)]
    pub port_count: u8,
    #[bits(24..=31)]
    pub power_good_time: u8,
}

#[derive(Default)]
pub(crate) struct Usb {
    unhandled_registers: BTreeMap<u32, u32>,
    control: Control,
    interrupt_enable: InterruptEnable,
}

impl Usb {
    pub(crate) fn read(&self, offset: u32) -> u32 {
        if let Some(&value) = self.unhandled_registers.get(&offset) {
            tracing::error!(offset = format!("{offset:#04X}"), "unhandled OHCI register read");
            return value;
        }

        match offset {
            REVISION => OHCI_REVISION,
            CONTROL => self.control.raw(),
            COMMAND_STATUS => CommandStatus::zeroed().raw(),
            INTERRUPT_ENABLE | INTERRUPT_DISABLE => self.interrupt_enable.raw(),
            ROOT_HUB_DESCRIPTOR_A => RootHubDescriptorA::zeroed()
                .with_port_count(1)
                .with_power_good_time(1)
                .raw(),
            _ => {
                tracing::error!(offset = format!("{offset:#04X}"), "unhandled OHCI register read");
                0
            }
        }
    }

    pub(crate) fn write(&mut self, offset: u32, value: u32) {
        self.unhandled_registers.remove(&offset);
        match offset {
            COMMAND_STATUS if value & !CommandStatus::RESET_MASK == 0 => {
                if CommandStatus::from_raw(value).reset() {
                    *self = Self {
                        control: Control::zeroed().with_state(FunctionalState::Suspend),
                        ..Self::default()
                    };
                }
            }
            INTERRUPT_ENABLE | INTERRUPT_DISABLE if value & !InterruptEnable::MASTER_MASK == 0 => {
                if InterruptEnable::from_raw(value).master() {
                    self.interrupt_enable.set_master(offset == INTERRUPT_ENABLE);
                }
            }
            _ => {
                tracing::error!(
                    offset = format!("{offset:#04X}"),
                    value = format!("{value:08X}"),
                    "unhandled OHCI register write"
                );
                self.unhandled_registers.insert(offset, value);
            }
        }
    }
}
