use super::Wii;
use crate::hollywood::ipc::{IOS_IOCTL, IOS_IOCTLV, IOS_OPEN};
use crate::hollywood::regs::PpcMsg;
use crate::hollywood::starlet::hle::di::{DI_RET_OK, IOCTL_DVD_LOW_OPEN_PARTITION, IOCTL_DVD_READ_DISC_ID};
use crate::mmio::traits::{MmioAccess, WriteMask};
use crate::mmio::virt_to_phys;
use std::mem::offset_of;
use zerocopy::byteorder::big_endian::U32;
use zerocopy::{FromZeros, Immutable, IntoBytes};

const IPC_BUFFER_BEGIN: u32 = 0x0000_3130;

const REQUEST: u32 = 0x00;
const DEVICE_PATH: u32 = 0x40;
const COMMAND: u32 = 0x60;
const COMMAND_SIZE: u32 = size_of::<DiCommand>() as u32;
const VECTORS: u32 = 0x80;
const ES_RESULT: u32 = 0xC0;
const ES_RESULT_SIZE: u32 = 0x20;
const DISC_ID: u32 = 0xE0;
const DISC_ID_SIZE: u32 = 0x20;
const TMD: u32 = 0x100;
const TMD_SIZE: u32 = 0x49E4;

const DEVICE: &[u8] = b"/dev/di\0";
const OPEN_NONE: u32 = 0;
const PARTITION_OFFSET_SHIFT: u32 = 2;

#[repr(C)]
#[derive(IntoBytes, Immutable)]
struct Request {
    command: U32,
    result: U32,
    fd: U32,
    arguments: [U32; 5],
}

#[repr(C)]
#[derive(FromZeros, IntoBytes, Immutable)]
struct DiCommand {
    command: u8,
    _padding: [u8; 3],
    argument: U32,
    _reserved: [U32; 6],
}

#[repr(C)]
#[derive(FromZeros, IntoBytes, Immutable)]
struct IoVector {
    address: U32,
    length: U32,
}

struct DiscLaunch<'a> {
    emu: &'a mut Wii,
    buffer: u32,
}

pub(super) fn open_disc_partition(emu: &mut Wii, partition_offset: u64) {
    let buffer = virt_to_phys(emu.mmio.phys_read_u32(IPC_BUFFER_BEGIN));
    let mut launch = DiscLaunch { emu, buffer };

    let fd = launch.open_device();
    launch.read_disc_id(fd);
    launch.open_partition(fd, partition_offset);

    tracing::info!(
        partition_offset = format!("{partition_offset:#011X}"),
        "disc partition opened and title verified by IOS"
    );
}

impl DiscLaunch<'_> {
    fn open_device(&mut self) -> u32 {
        self.write(DEVICE_PATH, DEVICE);

        let result = self.request(IOS_OPEN, 0, [self.address(DEVICE_PATH), OPEN_NONE, 0, 0, 0]);
        let Ok(fd) = u32::try_from(result) else {
            panic!("IOS refused to open /dev/di for the disc launch: {result}");
        };

        fd
    }

    fn read_disc_id(&mut self, fd: u32) {
        self.write_command(IOCTL_DVD_READ_DISC_ID, 0);

        let arguments = [
            IOCTL_DVD_READ_DISC_ID,
            self.address(COMMAND),
            COMMAND_SIZE,
            self.address(DISC_ID),
            DISC_ID_SIZE,
        ];
        let result = self.request(IOS_IOCTL, fd, arguments);

        assert_eq!(result, DI_RET_OK, "DI rejected ReadDiscID for the disc launch");
    }

    fn open_partition(&mut self, fd: u32, partition_offset: u64) {
        let offset = u32::try_from(partition_offset >> PARTITION_OFFSET_SHIFT)
            .expect("disc partition offset exceeds the DI offset range");
        self.write_command(IOCTL_DVD_LOW_OPEN_PARTITION, offset);

        let inputs = [
            self.vector(COMMAND, COMMAND_SIZE),
            IoVector::new_zeroed(),
            IoVector::new_zeroed(),
        ];
        let outputs = [self.vector(TMD, TMD_SIZE), self.vector(ES_RESULT, ES_RESULT_SIZE)];
        self.write(VECTORS, &inputs);
        self.write(VECTORS + size_of_val(&inputs) as u32, &outputs);

        let arguments = [
            IOCTL_DVD_LOW_OPEN_PARTITION,
            inputs.len() as u32,
            outputs.len() as u32,
            self.address(VECTORS),
            0,
        ];
        let result = self.request(IOS_IOCTLV, fd, arguments);

        assert_eq!(
            result,
            DI_RET_OK,
            "DI rejected OpenPartition for the disc launch (ES result {})",
            self.read(ES_RESULT) as i32
        );
    }

    fn write_command(&mut self, command: u32, argument: u32) {
        let mut buffer = DiCommand::new_zeroed();
        buffer.command = u8::try_from(command).expect("DI command fits in its command byte");
        buffer.argument = argument.into();

        self.write(COMMAND, &buffer);
    }

    fn request(&mut self, command: u32, fd: u32, arguments: [u32; 5]) -> i32 {
        let request = Request {
            command: command.into(),
            result: U32::ZERO,
            fd: fd.into(),
            arguments: arguments.map(U32::new),
        };
        self.write(REQUEST, &request);

        let address = self.address(REQUEST);
        PpcMsg::from_raw(address).write(self.emu, WriteMask::FULL_U32);
        Wii::ipc_control()
            .with_execute(true)
            .write(self.emu, WriteMask::FULL_U32);

        Wii::wait_for_starlet(self.emu, "IOS did not acknowledge the disc launch request", |emu| {
            emu.hollywood.ipc.ppcctrl.arm_post_ack()
        });
        Wii::ipc_control()
            .with_arm_post_ack(true)
            .write(self.emu, WriteMask::FULL_U32);

        Wii::wait_for_starlet(self.emu, "IOS did not answer the disc launch request", |emu| {
            emu.hollywood.ipc.ppcctrl.arm_response()
        });
        assert_eq!(
            self.emu.hollywood.ipc.armmsg.raw(),
            address,
            "IOS answered a different request during the disc launch"
        );

        Wii::acknowledge_ipc(
            self.emu,
            Wii::ipc_control().with_arm_response(true).with_ack_response(true),
            "IOS did not accept the disc launch acknowledgement",
        );

        self.read(REQUEST + offset_of!(Request, result) as u32) as i32
    }

    fn vector(&self, offset: u32, length: u32) -> IoVector {
        IoVector {
            address: self.address(offset).into(),
            length: length.into(),
        }
    }

    fn address(&self, offset: u32) -> u32 {
        self.buffer + offset
    }

    fn read(&self, offset: u32) -> u32 {
        self.emu.mmio.phys_read_u32(self.address(offset))
    }

    fn write(&mut self, offset: u32, value: &(impl IntoBytes + Immutable + ?Sized)) {
        let bytes = value.as_bytes();
        let address = self.address(offset);

        self.emu
            .mmio
            .phys_slice_mut(address, bytes.len())
            .copy_from_slice(bytes);
    }
}
