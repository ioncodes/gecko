use crate::dvd::DvdInterface;
use crate::dvd::regs::{DiCoverRegister, DiStatusRegister};
use crate::hollywood::starlet::arm::Cpu;
use crate::hollywood::starlet::hle::di::{self, DiscContext, DiskInterface as DiscDevice};
use crate::mmio::Mmio;
use crate::system::SystemId;
use zerocopy::byteorder::big_endian::U32;
use zerocopy::{FromBytes, Immutable, KnownLayout};

const IOCTL_ENTRY: u32 = 0x2020_0400;
const IOCTLV_ENTRY: u32 = 0x2020_0284;
const ENTRY_INSTRUCTION: u32 = 0xB5F0;

const BRIDGED_IOCTLS: [u32; 9] = [
    di::IOCTL_DVD_INQUIRY,
    di::IOCTL_DVD_READ_DISC_ID,
    di::IOCTL_DVD_LOW_READ,
    di::IOCTL_DVD_LOW_CLOSE_PARTITION,
    di::IOCTL_DVD_LOW_UNENCRYPTED_READ,
    di::IOCTL_DVD_LOW_REQUEST_ERROR,
    di::IOCTL_DVD_LOW_REPORT_KEY,
    di::IOCTL_DVD_LOW_STOP_MOTOR,
    di::IOCTL_DVD_LOW_READ_DISK_BCA,
];
const BRIDGED_IOCTLVS: [u32; 1] = [di::IOCTL_DVD_LOW_OPEN_PARTITION];

#[repr(C)]
#[derive(FromBytes, KnownLayout, Immutable)]
struct IoctlRequest {
    command: U32,
    input: U32,
    input_length: U32,
    output: U32,
    output_length: U32,
}

#[repr(C)]
#[derive(FromBytes, KnownLayout, Immutable)]
struct IoctlvRequest {
    command: U32,
    input_count: U32,
    output_count: U32,
    vectors: U32,
}

pub(crate) enum Entry {
    Ioctl,
    Ioctlv,
}

pub(crate) struct DiscInterface {
    status: DiStatusRegister,
    cover: DiCoverRegister,
    device: DiscDevice,
}

impl Default for DiscInterface {
    fn default() -> Self {
        Self {
            status: DiStatusRegister::zeroed(),
            cover: DiCoverRegister::zeroed().with_cover_status(true),
            device: DiscDevice::new(),
        }
    }
}

impl DiscInterface {
    pub(crate) fn set_cover(&mut self, open: bool) {
        if self.cover.cover_status() == open {
            return;
        }

        self.cover.set_cover_status(open);
        self.cover.set_cover_interrupt(true);
        self.device = DiscDevice::new();
    }

    pub(crate) fn interrupt_pending(&self) -> bool {
        self.cover.interrupt_pending()
    }

    pub(crate) fn read_status(&self) -> u32 {
        self.status.raw()
    }

    pub(crate) fn write_status(&mut self, value: u32) {
        let written = DiStatusRegister::from_raw(value);
        if written.brk() {
            unimplemented!("DIP transfer break request {value:#010X}");
        }

        self.status = self.status.apply_write(written);
    }

    pub(crate) fn read_cover(&self) -> u32 {
        self.cover.raw()
    }

    pub(crate) fn write_cover(&mut self, value: u32) {
        self.cover = self.cover.apply_write(DiCoverRegister::from_raw(value));
    }

    pub(crate) fn entry(cpu: &Cpu) -> Option<Entry> {
        let (address, instruction) = cpu.pipeline.pending()[0]?;
        let entry = match address {
            IOCTL_ENTRY => Entry::Ioctl,
            IOCTLV_ENTRY => Entry::Ioctlv,
            _ => return None,
        };

        assert!(
            cpu.is_thumb() && instruction == ENTRY_INSTRUCTION,
            "unsupported DIP bridge entry at {address:#010X}"
        );
        Some(entry)
    }

    pub(crate) fn dispatch<const SYSTEM: SystemId>(
        &mut self,
        cpu: &mut Cpu,
        mmio: &mut Mmio<SYSTEM>,
        dvd: &mut DvdInterface,
        entry: Entry,
        request: u32,
    ) {
        let mut context = DiscContext { mmio, di: dvd };
        let (command, result) = match entry {
            Entry::Ioctl => self.ioctl(&mut context, request),
            Entry::Ioctlv => self.ioctlv(&mut context, request),
        };
        let command = format_args!("{command:#04X}");

        let Some(result) = result else {
            tracing::debug!(command, "native DIP request");
            return;
        };

        tracing::debug!(command, result, "LLE disc bridge");
        cpu.registers[0] = result as u32;
        cpu.branch_exchange(cpu.lr());
    }

    fn ioctl<const SYSTEM: SystemId>(
        &mut self,
        context: &mut DiscContext<'_, SYSTEM>,
        request: u32,
    ) -> (u32, Option<i32>) {
        let request = context.mmio.phys_read_struct::<IoctlRequest>(request);
        let command = request.command.get();
        if !BRIDGED_IOCTLS.contains(&command) {
            return (command, None);
        }

        let result = self.device.handle_ioctl(
            context,
            command,
            request.input.get(),
            request.input_length.get(),
            request.output.get(),
            request.output_length.get(),
        );
        (command, Some(result))
    }

    fn ioctlv<const SYSTEM: SystemId>(
        &mut self,
        context: &mut DiscContext<'_, SYSTEM>,
        request: u32,
    ) -> (u32, Option<i32>) {
        let request = context.mmio.phys_read_struct::<IoctlvRequest>(request);
        let command = request.command.get();
        if !BRIDGED_IOCTLVS.contains(&command) {
            return (command, None);
        }

        let result = self.device.handle_ioctlv(
            context,
            command,
            request.input_count.get(),
            request.output_count.get(),
            request.vectors.get(),
        );
        (command, Some(result))
    }
}
