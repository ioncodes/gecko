use crate::hollywood::ipc::{IOS_CLOSE, IOS_IOCTLV, IOS_OPEN};
use crate::hollywood::starlet::arm::Cpu;
use crate::hollywood::starlet::hle::IPC_EINVAL;
use crate::hollywood::starlet::hle::usb::{Bluetooth as BluetoothDevice, SensorBarPosition};
use crate::mmio::Mmio;
use crate::system::SystemId;

const DEVICE_PATH: &[u8] = b"/dev/usb/oh1/57e/305\0";
const DEVICE_HANDLE: u16 = 0x7FFE;

struct Firmware {
    request_dispatch: u32,
    request_reply: u32,
    request_receive: u32,
    request_received: u32,
    request_queue: u32,
    create_timer: u32,
    restart_timer: u32,
    stop_timer: u32,
}

impl Firmware {
    fn for_address(address: u32) -> Option<&'static Self> {
        FIRMWARES.iter().find(|firmware| {
            [
                firmware.request_dispatch,
                firmware.request_receive,
                firmware.request_received,
            ]
            .contains(&address)
        })
    }

    fn return_address(&self) -> u32 {
        self.request_receive | THUMB_BIT
    }

    fn call(&self, cpu: &mut Cpu, function: u32, arguments: &[u32]) {
        cpu.registers[..arguments.len()].copy_from_slice(arguments);
        cpu.set_lr(self.return_address());
        cpu.set_pc(function);
    }

    fn reply(&self, cpu: &mut Cpu, request: u32, result: i32) {
        cpu.registers[5] = request;
        cpu.registers[1] = result as u32;
        cpu.set_pc(self.request_reply);
    }
}

const IOS80: Firmware = Firmware {
    request_dispatch: 0x138B_23D8,
    request_reply: 0x138B_23EC,
    request_receive: 0x138B_23F2,
    request_received: 0x138B_23CE,
    request_queue: 0x138B_5004,
    create_timer: 0x138B_367C,
    restart_timer: 0x138B_3654,
    stop_timer: 0x138B_3664,
};

const IOS9: Firmware = Firmware {
    request_dispatch: 0x1348_23C8,
    request_reply: 0x1348_23DC,
    request_receive: 0x1348_23E2,
    request_received: 0x1348_23BE,
    request_queue: 0x1348_5004,
    create_timer: 0x1348_3510,
    restart_timer: 0x1348_34E8,
    stop_timer: 0x1348_34F8,
};

static FIRMWARES: [Firmware; 2] = [IOS80, IOS9];
const DISPATCH_INSTRUCTION: u32 = 0x682B;
const REPLY_INSTRUCTION: u16 = 0x1C28;
const RECEIVE_INSTRUCTION: u32 = 0x4B9F;
const RECEIVED_INSTRUCTION: u32 = 0x9D00;

const THUMB_BIT: u32 = 1;
const POLL_MESSAGE: u32 = 0xFFFF_FFFE;
const POLL_INTERVAL_US: u32 = 1000;
const ONE_SHOT: u32 = 0;

const REQUEST_COMMAND: u32 = 0;
const REQUEST_HANDLE: u32 = 0x0A;
const REQUEST_ARGUMENT: u32 = 0x0C;
const REQUEST_VECTORS: u32 = 0x18;

enum PollTimer {
    Uninitialized,
    Creating,
    Ready(u32),
    Stopping(u32),
    Restarting(u32),
}

pub(crate) struct Bluetooth {
    pub(crate) device: BluetoothDevice,
    pending_reads: Vec<u32>,
    closing: Option<u32>,
    poll_timer: PollTimer,
}

impl Bluetooth {
    #[cfg(feature = "jit")]
    pub(crate) fn dispatch_address(address: u32) -> bool {
        Firmware::for_address(address).is_some()
    }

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
        let Some(firmware) = Firmware::for_address(address) else {
            return;
        };

        if address == firmware.request_receive {
            self.complete_reads(cpu, mmio, instruction, firmware);
            return;
        }
        if address == firmware.request_received && mmio.phys_read_u32(cpu.sp()) == POLL_MESSAGE {
            assert!(cpu.is_thumb() && instruction == RECEIVED_INSTRUCTION);
            cpu.set_pc(firmware.request_receive);
            return;
        }
        if address != firmware.request_dispatch {
            return;
        }

        assert!(
            cpu.is_thumb()
                && instruction == DISPATCH_INSTRUCTION
                && mmio.phys_read_u16(firmware.request_reply) == REPLY_INSTRUCTION,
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
                    cpu.set_pc(firmware.request_receive);
                    return;
                }
                IOS_CLOSE => 0,
                IOS_IOCTLV => {
                    let Some(result) = Self::transfer(&mut self.device, mmio, request) else {
                        self.pending_reads.push(request);
                        cpu.set_pc(firmware.request_receive);
                        return;
                    };
                    result
                }
                _ => IPC_EINVAL,
            }
        };

        tracing::debug!(command, result, "LLE Bluetooth bridge");
        firmware.reply(cpu, request, result);
    }

    fn complete_reads<const SYSTEM: SystemId>(
        &mut self,
        cpu: &mut Cpu,
        mmio: &mut Mmio<SYSTEM>,
        instruction: u32,
        firmware: &Firmware,
    ) {
        if self.pending_reads.is_empty() && self.closing.is_none() {
            return;
        }
        assert!(
            cpu.is_thumb() && instruction == RECEIVE_INSTRUCTION,
            "unsupported OH1 receive entry"
        );

        if self.closing.is_some() {
            match self.pending_reads.pop() {
                Some(pending) => firmware.reply(cpu, pending, IPC_EINVAL),
                None => firmware.reply(cpu, self.closing.take().unwrap(), 0),
            }
            return;
        }

        match self.poll_timer {
            PollTimer::Uninitialized => {
                let queue = mmio.phys_read_u32(firmware.request_queue);

                self.poll_timer = PollTimer::Creating;
                firmware.call(
                    cpu,
                    firmware.create_timer,
                    &[POLL_INTERVAL_US, ONE_SHOT, queue, POLL_MESSAGE],
                );
                return;
            }
            PollTimer::Creating => {
                let timer = cpu.registers[0];
                assert!((timer as i32) >= 0, "Bluetooth timer creation failed: {}", timer as i32);

                self.poll_timer = PollTimer::Ready(timer);
                tracing::debug!(timer, "OH1 poll timer created");
            }
            PollTimer::Ready(timer) => {
                self.poll_timer = PollTimer::Stopping(timer);
                firmware.call(cpu, firmware.stop_timer, &[timer]);
                return;
            }
            PollTimer::Stopping(timer) => {
                self.poll_timer = PollTimer::Restarting(timer);
                firmware.call(cpu, firmware.restart_timer, &[timer, POLL_INTERVAL_US, ONE_SHOT]);
                return;
            }
            PollTimer::Restarting(timer) => {
                let result = cpu.registers[0] as i32;
                if result < 0 {
                    tracing::warn!(timer, result, "OH1 poll timer restart failed, recreating it");
                    self.poll_timer = PollTimer::Uninitialized;
                    return;
                }

                self.poll_timer = PollTimer::Ready(timer);
            }
        }

        let ready = self
            .pending_reads
            .iter()
            .enumerate()
            .find_map(|(index, &request)| Some((index, Self::transfer(&mut self.device, mmio, request)?)));
        if let Some((index, result)) = ready {
            let request = self.pending_reads.remove(index);
            firmware.reply(cpu, request, result);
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
}
