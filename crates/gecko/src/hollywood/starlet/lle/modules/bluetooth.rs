use crate::hollywood::starlet::arm::Cpu;
use crate::hollywood::starlet::hle::IPC_EINVAL;
use crate::hollywood::starlet::hle::usb::{Bluetooth as BluetoothDevice, SensorBarPosition};
use crate::mmio::Mmio;
use crate::system::SystemId;

const DEVICE_PATH: &[u8] = b"/dev/usb/oh1/57e/305\0";
const DEVICE_HANDLE: u16 = 0x7FFE;

const REQUEST_DISPATCH: u32 = 0x138B_23D8;
const REQUEST_REPLY: u32 = 0x138B_23EC;
const REQUEST_RECEIVE: u32 = 0x138B_23F2;
const REQUEST_RECEIVED: u32 = 0x138B_23CE;
const REQUEST_QUEUE: u32 = 0x138B_5004;
const CREATE_TIMER: u32 = 0x138B_367C;
const DISPATCH_INSTRUCTION: u32 = 0x682B;
const REPLY_INSTRUCTION: u16 = 0x1C28;
const RECEIVE_INSTRUCTION: u32 = 0x4B9F;
const RECEIVED_INSTRUCTION: u32 = 0x9D00;

const POLL_MESSAGE: u32 = 0xFFFF_FFFE;
const POLL_INTERVAL_US: u32 = 1000;

const IOS_OPEN: u32 = 1;
const IOS_CLOSE: u32 = 2;
const IOS_IOCTLV: u32 = 7;
const REQUEST_COMMAND: u32 = 0;
const REQUEST_HANDLE: u32 = 0x0A;
const REQUEST_ARGUMENT: u32 = 0x0C;
const REQUEST_VECTORS: u32 = 0x18;

enum PollTimer {
    Uninitialized,
    Creating,
    Ready,
}

pub(crate) struct Bluetooth {
    pub(crate) device: BluetoothDevice,
    pending_reads: Vec<u32>,
    closing: Option<u32>,
    poll_timer: PollTimer,
}

impl Bluetooth {
    pub(crate) fn new(wiimote_address: [u8; 6], sensor_bar: SensorBarPosition) -> Self {
        Self {
            device: BluetoothDevice::new(wiimote_address, sensor_bar),
            pending_reads: Vec::new(),
            closing: None,
            poll_timer: PollTimer::Uninitialized,
        }
    }

    pub(crate) fn reset_driver(&mut self) {
        self.pending_reads.clear();
        self.closing = None;
        self.poll_timer = PollTimer::Uninitialized;
    }

    pub(crate) fn dispatch<const SYSTEM: SystemId>(&mut self, cpu: &mut Cpu, mmio: &mut Mmio<SYSTEM>) {
        let Some((address, instruction)) = cpu.pipeline.pending()[0] else {
            return;
        };

        match address {
            REQUEST_RECEIVE => {
                self.complete_reads(cpu, mmio, instruction);
                return;
            }
            REQUEST_RECEIVED
                if matches!(self.poll_timer, PollTimer::Ready) && mmio.phys_read_u32(cpu.sp()) == POLL_MESSAGE =>
            {
                assert!(cpu.is_thumb() && instruction == RECEIVED_INSTRUCTION);
                cpu.set_pc(REQUEST_RECEIVE);
                return;
            }
            REQUEST_DISPATCH => {}
            _ => return,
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
                IOS_CLOSE if !self.pending_reads.is_empty() => {
                    self.closing = Some(request);
                    cpu.set_pc(REQUEST_RECEIVE);
                    return;
                }
                IOS_CLOSE => 0,
                IOS_IOCTLV => {
                    let Some(result) = Self::transfer(&mut self.device, mmio, request) else {
                        self.pending_reads.push(request);
                        cpu.set_pc(REQUEST_RECEIVE);
                        return;
                    };
                    result
                }
                _ => IPC_EINVAL,
            }
        };

        tracing::debug!(command, result, "LLE Bluetooth bridge");
        Self::reply(cpu, request, result);
    }

    fn complete_reads<const SYSTEM: SystemId>(&mut self, cpu: &mut Cpu, mmio: &mut Mmio<SYSTEM>, instruction: u32) {
        if self.pending_reads.is_empty() && self.closing.is_none() {
            return;
        }
        assert!(
            cpu.is_thumb() && instruction == RECEIVE_INSTRUCTION,
            "unsupported OH1 receive entry"
        );

        if self.closing.is_some() {
            match self.pending_reads.pop() {
                Some(pending) => Self::reply(cpu, pending, IPC_EINVAL),
                None => Self::reply(cpu, self.closing.take().unwrap(), 0),
            }
            return;
        }

        match self.poll_timer {
            PollTimer::Uninitialized => {
                self.poll_timer = PollTimer::Creating;
                cpu.registers[0] = POLL_INTERVAL_US;
                cpu.registers[1] = POLL_INTERVAL_US;
                cpu.registers[2] = mmio.phys_read_u32(REQUEST_QUEUE);
                cpu.registers[3] = POLL_MESSAGE;
                cpu.set_lr(REQUEST_RECEIVE + 1);
                cpu.set_pc(CREATE_TIMER);
                return;
            }
            PollTimer::Creating => {
                assert!(
                    (cpu.registers[0] as i32) >= 0,
                    "Bluetooth timer creation failed: {}",
                    cpu.registers[0] as i32
                );
                self.poll_timer = PollTimer::Ready;
            }
            PollTimer::Ready => {}
        }

        let ready = self
            .pending_reads
            .iter()
            .enumerate()
            .find_map(|(index, &request)| Some((index, Self::transfer(&mut self.device, mmio, request)?)));
        if let Some((index, result)) = ready {
            let request = self.pending_reads.remove(index);
            Self::reply(cpu, request, result);
        }
    }

    fn transfer<const SYSTEM: SystemId>(
        device: &mut BluetoothDevice,
        mmio: &mut Mmio<SYSTEM>,
        request: u32,
    ) -> Option<i32> {
        let transfer = mmio.phys_read_u32(request + REQUEST_ARGUMENT);
        let vectors = mmio.phys_read_u32(request + REQUEST_VECTORS);
        device.transfer(mmio, transfer, vectors)
    }

    fn reply(cpu: &mut Cpu, request: u32, result: i32) {
        cpu.registers[5] = request;
        cpu.registers[1] = result as u32;
        cpu.set_pc(REQUEST_REPLY);
    }
}
