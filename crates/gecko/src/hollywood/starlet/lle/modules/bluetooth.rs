use crate::hollywood::starlet::arm::Cpu;
use crate::hollywood::starlet::hle::{IPC_EINVAL, usb::Bluetooth as BluetoothDevice};
use crate::mmio::Mmio;
use crate::system::SystemId;

const DEVICE_PATH: &[u8] = b"/dev/usb/oh1/57e/305\0";
const DEVICE_HANDLE: u16 = 0x7FFE;

const REQUEST_DISPATCH: u32 = 0x138B_23D8;
const REQUEST_REPLY: u32 = 0x138B_23EC;
const DISPATCH_INSTRUCTION: u32 = 0x682B;
const REPLY_INSTRUCTION: u16 = 0x1C28;

const IOS_OPEN: u32 = 1;
const IOS_CLOSE: u32 = 2;
const IOS_IOCTLV: u32 = 7;
const REQUEST_COMMAND: u32 = 0;
const REQUEST_HANDLE: u32 = 0x0A;
const REQUEST_ARGUMENT: u32 = 0x0C;
const REQUEST_VECTORS: u32 = 0x18;

pub(crate) struct Bluetooth {
    pub(crate) device: BluetoothDevice,
}

impl Bluetooth {
    pub(crate) fn new() -> Self {
        Self {
            device: BluetoothDevice::new(),
        }
    }

    pub(crate) fn dispatch<const SYSTEM: SystemId>(&mut self, cpu: &mut Cpu, mmio: &mut Mmio<SYSTEM>) {
        let Some((address, instruction)) = cpu.pipeline.pending()[0] else {
            return;
        };
        if address != REQUEST_DISPATCH {
            return;
        }
        assert!(
            cpu.is_thumb()
                && instruction == DISPATCH_INSTRUCTION
                && mmio.phys_read_u16(REQUEST_REPLY) == REPLY_INSTRUCTION,
            "unsupported OH1 Bluetooth bridge entry at {address:#010X}"
        );

        let request = cpu.registers[5];
        let command = mmio.phys_read_u32(request + REQUEST_COMMAND);
        let result = if command == IOS_OPEN {
            let path = mmio.phys_read_u32(request + REQUEST_ARGUMENT);
            if !DEVICE_PATH
                .iter()
                .enumerate()
                .all(|(i, &byte)| mmio.phys_read_u8(path + i as u32) == byte)
            {
                return;
            }

            i32::from(DEVICE_HANDLE)
        } else {
            if mmio.phys_read_u16(request + REQUEST_HANDLE) != DEVICE_HANDLE {
                return;
            }

            match command {
                IOS_CLOSE => 0,
                IOS_IOCTLV => {
                    let transfer = mmio.phys_read_u32(request + REQUEST_ARGUMENT);
                    let vectors = mmio.phys_read_u32(request + REQUEST_VECTORS);
                    self.device.transfer(mmio, transfer, vectors)
                }
                _ => IPC_EINVAL,
            }
        };

        tracing::debug!(command, result, "LLE Bluetooth bridge");
        cpu.registers[1] = result as u32;
        cpu.set_pc(REQUEST_REPLY);
    }
}
