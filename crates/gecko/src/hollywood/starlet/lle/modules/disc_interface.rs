use crate::dvd::regs::{AccessMode, DiControlRegister, DiCoverRegister, DiStatusRegister, TransferMode};
use crate::dvd::{Command, DRIVE_INFO, DvdInterface, ERROR_MEDIUM_NOT_PRESENT, drive_error_response, resolve_command};
use crate::hollywood::starlet::arm::Cpu;
use crate::hollywood::starlet::hle::di::{self, DiscContext, DiskInterface as DiscDevice};
use crate::hollywood::starlet::hle::vec_data;
use crate::mmio::Mmio;
use crate::system::SystemId;
use zerocopy::byteorder::big_endian::U32;
use zerocopy::{FromBytes, Immutable, KnownLayout};

const IOCTL_ENTRIES: [u32; 5] = [0x2020_0400, 0x2020_03B8, 0x2020_0690, 0x2020_06E0, 0x2020_0284];
const IOCTLV_ENTRIES: [u32; 3] = [0x2020_0284, 0x2020_0254, 0x2020_010C];
const ENTRY_INSTRUCTION: u32 = 0xB5F0;
const IOCTL_SECOND_INSTRUCTION: u32 = 0x4657;
const IOCTLV_SECOND_INSTRUCTIONS: [u32; 2] = [0x68C2, 0x68C4];

const BRIDGED_IOCTLS: [u32; 7] = [
    di::IOCTL_DVD_INQUIRY,
    di::IOCTL_DVD_LOW_READ,
    di::IOCTL_DVD_LOW_UNENCRYPTED_READ,
    di::IOCTL_DVD_LOW_REQUEST_ERROR,
    di::IOCTL_DVD_LOW_REPORT_KEY,
    di::IOCTL_DVD_LOW_STOP_MOTOR,
    di::IOCTL_DVD_LOW_READ_DISK_BCA,
];
const COMMAND_0: u32 = 0x08;
const COMMAND_1: u32 = 0x0C;
const COMMAND_2: u32 = 0x10;
const DMA_ADDRESS: u32 = 0x14;
const DMA_LENGTH: u32 = 0x18;
const CONTROL: u32 = 0x1C;
const IMMEDIATE: u32 = 0x20;

struct PartitionOpen {
    return_address: u32,
    stack: u32,
    offset: u64,
}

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
    commands: [u32; 3],
    dma_address: u32,
    dma_length: u32,
    control: DiControlRegister,
    immediate: u32,
    partition_open: Option<PartitionOpen>,
}

impl Default for DiscInterface {
    fn default() -> Self {
        Self {
            status: DiStatusRegister::zeroed(),
            cover: DiCoverRegister::zeroed().with_cover_status(true),
            device: DiscDevice::new(),
            commands: [0; 3],
            dma_address: 0,
            dma_length: 0,
            control: DiControlRegister::zeroed(),
            immediate: 0,
            partition_open: None,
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
        self.partition_open = None;
    }

    pub(crate) fn interrupt_pending(&self) -> bool {
        self.cover.interrupt_pending() || self.status.interrupt_pending()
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

    #[cfg(feature = "jit")]
    pub(crate) fn dispatch_address(address: u32) -> bool {
        IOCTL_ENTRIES.contains(&address) || IOCTLV_ENTRIES.contains(&address)
    }

    pub(crate) fn entry(&mut self, cpu: &Cpu) -> Option<Entry> {
        let [Some((address, instruction)), next] = cpu.pipeline.pending() else {
            return None;
        };
        if let Some(open) = self
            .partition_open
            .take_if(|open| address == open.return_address && cpu.sp() == open.stack)
            && cpu.registers[0] as i32 == di::DI_RET_OK
        {
            self.device.select_partition(Some(open.offset));
        }

        if !cpu.is_thumb() || instruction != ENTRY_INSTRUCTION {
            return None;
        }

        let (_, second) = next?;
        if IOCTL_ENTRIES.contains(&address) && second == IOCTL_SECOND_INSTRUCTION {
            Some(Entry::Ioctl)
        } else if IOCTLV_ENTRIES.contains(&address) && IOCTLV_SECOND_INSTRUCTIONS.contains(&second) {
            Some(Entry::Ioctlv)
        } else {
            None
        }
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
            Entry::Ioctlv => self.ioctlv(cpu, &mut context, request),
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
        if command == di::IOCTL_DVD_LOW_CLOSE_PARTITION {
            self.device.select_partition(None);
        }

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
        cpu: &Cpu,
        context: &mut DiscContext<'_, SYSTEM>,
        request: u32,
    ) -> (u32, Option<i32>) {
        let request = context.mmio.phys_read_struct::<IoctlvRequest>(request);
        let command = request.command.get();
        if command == di::IOCTL_DVD_LOW_OPEN_PARTITION {
            let input = vec_data(context.mmio, request.vectors.get(), 0);
            self.partition_open = Some(PartitionOpen {
                return_address: cpu.lr() & !1,
                stack: cpu.sp(),
                offset: di::partition_offset(context.mmio, input),
            });
        }

        (command, None)
    }

    pub(crate) fn read_transfer(&self, offset: u32) -> u32 {
        match offset {
            COMMAND_0 => self.commands[0],
            COMMAND_1 => self.commands[1],
            COMMAND_2 => self.commands[2],
            DMA_ADDRESS => self.dma_address,
            DMA_LENGTH => self.dma_length,
            CONTROL => self.control.raw(),
            IMMEDIATE => self.immediate,
            _ => unreachable!(),
        }
    }

    pub(crate) fn write_transfer(&mut self, offset: u32, value: u32) {
        match offset {
            COMMAND_0 => self.commands[0] = value,
            COMMAND_1 => self.commands[1] = value,
            COMMAND_2 => self.commands[2] = value,
            DMA_ADDRESS => self.dma_address = value,
            DMA_LENGTH => self.dma_length = value,
            CONTROL => self.control = DiControlRegister::from_raw(value),
            _ => unimplemented!("DIP transfer register {offset:#04X} = {value:#010X}"),
        }
    }

    pub(crate) fn transfer<const SYSTEM: SystemId>(&mut self, mmio: &mut Mmio<SYSTEM>, dvd: &DvdInterface) {
        if !self.control.tstart() {
            return;
        }

        let dma_read = self.control.dma() == TransferMode::Dma && self.control.access_mode() == AccessMode::Read;
        let immediate_transfer = self.control.dma() == TransferMode::Immediate;
        match resolve_command(self.commands) {
            Some(Command::DriveInfo) if dma_read => self.write_drive_info(mmio),
            Some(Command::RequestError) if immediate_transfer => self.request_error(dvd),
            Some(Command::StopMotor) if immediate_transfer => self.status.set_transfer_complete(true),
            Some(Command::ReadSectorData) if dma_read => self.read_disc(mmio, dvd, (self.commands[1] as usize) << 2),
            Some(Command::ReadDiskId) if dma_read => self.read_disc(mmio, dvd, 0),
            _ => panic!(
                "unsupported DIP transfer: {:08X?}, control={:08X}",
                self.commands,
                self.control.raw()
            ),
        }

        self.control.set_tstart(false);
    }

    fn write_drive_info<const SYSTEM: SystemId>(&mut self, mmio: &mut Mmio<SYSTEM>) {
        assert_eq!(self.dma_length as usize, DRIVE_INFO.len());
        mmio.phys_slice_mut(self.dma_address, DRIVE_INFO.len())
            .copy_from_slice(&DRIVE_INFO);
        self.complete_dma(mmio);
    }

    fn request_error(&mut self, dvd: &DvdInterface) {
        self.immediate = drive_error_response(self.cover.cover_status(), dvd.dvd.is_some(), self.device.last_error);
        self.device.last_error = di::DI_ERROR_OK;
        self.status.set_transfer_complete(true);
    }

    fn read_disc<const SYSTEM: SystemId>(&mut self, mmio: &mut Mmio<SYSTEM>, dvd: &DvdInterface, position: usize) {
        assert_eq!(self.dma_length, self.commands[2]);

        let Some(disc) = &dvd.dvd else {
            self.device.last_error = ERROR_MEDIUM_NOT_PRESENT;
            self.status.set_device_error(true);
            return;
        };

        if position as u64 + u64::from(self.dma_length) > disc.disc_size() {
            tracing::debug!(position, length = self.dma_length, "DIP read past end of disc");
            self.device.last_error = di::DI_ERROR_LBA_OUT_OF_RANGE;
            self.status.set_device_error(true);
            return;
        }

        disc.read_raw_disc(
            position,
            mmio.phys_slice_mut(self.dma_address, self.dma_length as usize),
        );
        self.complete_dma(mmio);
    }

    fn complete_dma<const SYSTEM: SystemId>(
        &mut self,
        #[cfg_attr(not(feature = "jit"), allow(unused_variables))] mmio: &mut Mmio<SYSTEM>,
    ) {
        #[cfg(feature = "jit")]
        mmio.queue_icbi_for_range(self.dma_address, self.dma_length);

        self.dma_address += self.dma_length;
        self.dma_length = 0;
        self.status.set_transfer_complete(true);
    }
}
