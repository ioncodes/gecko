use crate::dvd::{DRIVE_INFO, DvdInterface, drive_error_response};
use crate::hollywood::starlet::hle::{DeviceContext, IPC_EINVAL, IosDevice};
use crate::mmio::Mmio;
use crate::system::{SystemId, WII};
use zerocopy::byteorder::big_endian::U32;
use zerocopy::{FromBytes, Immutable, KnownLayout};

pub const IOCTL_DVD_INQUIRY: u32 = 0x12;
pub const IOCTL_DVD_READ_DISC_ID: u32 = 0x70;
pub const IOCTL_DVD_LOW_READ: u32 = 0x71;
pub const IOCTL_DVD_LOW_GET_COVER_REGISTER: u32 = 0x7A;
pub const IOCTL_DVD_LOW_CLEAR_COVER_INTERRUPT: u32 = 0x86;
pub const IOCTL_DVD_LOW_OPEN_PARTITION: u32 = 0x8B;
pub const IOCTL_DVD_LOW_CLOSE_PARTITION: u32 = 0x8C;
pub const IOCTL_DVD_LOW_UNENCRYPTED_READ: u32 = 0x8D;
pub const IOCTL_DVD_LOW_GET_STATUS_REGISTER: u32 = 0x95;
pub const IOCTL_DVD_LOW_GET_CONTROL_REGISTER: u32 = 0x96;
pub const IOCTL_DVD_LOW_REPORT_KEY: u32 = 0xA4;
pub const IOCTL_DVD_LOW_READ_DISK_BCA: u32 = 0xDA;
pub const IOCTL_DVD_LOW_REQUEST_ERROR: u32 = 0xE0;
pub const IOCTL_DVD_LOW_STOP_MOTOR: u32 = 0xE3;

pub(crate) const DI_RET_OK: i32 = 1;
const DI_RET_ERROR: i32 = 2;
const DI_RET_SECURITY_ERROR: i32 = 0x20;
const DI_RET_BAD_ALIGNMENT: i32 = 0x80;

pub(crate) const DI_ERROR_OK: u32 = 0x00000000;
pub(crate) const DI_ERROR_LBA_OUT_OF_RANGE: u32 = 0x00052100;
const DI_ERROR_INVALID_COMMAND: u32 = 0x00052000;

const DI_DMA_ALIGNMENT: u32 = 0x20;

pub(crate) struct DiscContext<'a, const SYSTEM: SystemId> {
    pub(crate) mmio: &'a mut Mmio<SYSTEM>,
    pub(crate) di: &'a mut DvdInterface,
}

impl<'a> DiscContext<'a, { WII }> {
    fn from_device(ctx: &'a mut DeviceContext<'_>) -> Self {
        Self {
            mmio: ctx.mmio,
            di: ctx.di,
        }
    }
}

pub struct DiskInterface {
    pub last_error: u32,
    partition_offset: Option<u64>,
}

pub(crate) fn partition_offset<const SYSTEM: SystemId>(mmio: &Mmio<SYSTEM>, in_ptr: u32) -> u64 {
    u64::from(mmio.phys_read_u32(in_ptr + 4)) << 2
}

impl DiskInterface {
    pub fn new() -> Self {
        Self {
            last_error: DI_ERROR_OK,
            partition_offset: None,
        }
    }

    pub(crate) fn select_partition(&mut self, offset: Option<u64>) {
        self.partition_offset = offset;
    }
}

impl IosDevice for DiskInterface {
    fn ioctlv(&mut self, ctx: &mut DeviceContext<'_>, cmd: u32, in_count: u32, io_count: u32, vec_ptr: u32) -> i32 {
        self.handle_ioctlv(&mut DiscContext::from_device(ctx), cmd, in_count, io_count, vec_ptr)
    }

    fn save_state(&mut self, w: &mut crate::savestate::StateWriter) {
        w.u32(self.last_error);
        w.bool(self.partition_offset.is_some());
        w.u64(self.partition_offset.unwrap_or_default());
    }

    fn load_state(&mut self, r: &mut crate::savestate::StateReader<'_>) -> Result<(), crate::savestate::StateError> {
        self.last_error = r.u32()?;
        self.partition_offset = None;
        if r.remaining() != 0 {
            let open = r.bool()?;
            let partition_offset = r.u64()?;
            self.partition_offset = open.then_some(partition_offset);
        }
        Ok(())
    }

    fn ioctl(
        &mut self,
        ctx: &mut DeviceContext<'_>,
        cmd: u32,
        in_ptr: u32,
        in_len: u32,
        out_ptr: u32,
        out_len: u32,
    ) -> i32 {
        let result = self.handle_ioctl(
            &mut DiscContext::from_device(ctx),
            cmd,
            in_ptr,
            in_len,
            out_ptr,
            out_len,
        );
        if cmd == IOCTL_DVD_LOW_CLEAR_COVER_INTERRUPT {
            ctx.di.refresh_interrupt(ctx.pi);
        }
        result
    }
}

impl DiskInterface {
    pub(crate) fn handle_ioctlv<const SYSTEM: SystemId>(
        &mut self,
        ctx: &mut DiscContext<'_, SYSTEM>,
        cmd: u32,
        in_count: u32,
        io_count: u32,
        vec_ptr: u32,
    ) -> i32 {
        match cmd {
            IOCTL_DVD_LOW_OPEN_PARTITION => self.dvd_low_open_partition(ctx, in_count, io_count, vec_ptr),
            _ => {
                tracing::warn!(
                    cmd = format!("{cmd:#010X}"),
                    in_count,
                    io_count,
                    vec_ptr = format!("{vec_ptr:#010X}"),
                    "Unknown IOCTLV"
                );
                IPC_EINVAL
            }
        }
    }

    pub(crate) fn handle_ioctl<const SYSTEM: SystemId>(
        &mut self,
        ctx: &mut DiscContext<'_, SYSTEM>,
        cmd: u32,
        in_ptr: u32,
        in_len: u32,
        out_ptr: u32,
        out_len: u32,
    ) -> i32 {
        match cmd {
            IOCTL_DVD_INQUIRY => self.dvd_inquiry(ctx, out_ptr, out_len),
            IOCTL_DVD_READ_DISC_ID => self.dvd_read_disc_id(ctx, out_ptr, out_len),
            IOCTL_DVD_LOW_CLOSE_PARTITION => self.dvd_low_close_partition(),
            IOCTL_DVD_LOW_UNENCRYPTED_READ => self.dvd_low_unencrypted_read(ctx, in_ptr, out_ptr, out_len),
            IOCTL_DVD_LOW_REQUEST_ERROR => self.dvd_low_request_error(ctx, in_ptr, out_ptr, out_len),
            IOCTL_DVD_LOW_REPORT_KEY => self.dvd_low_report_key(ctx, in_ptr, out_ptr, out_len),
            IOCTL_DVD_LOW_CLEAR_COVER_INTERRUPT => self.dvd_low_clear_cover_interrupt(ctx, in_ptr, out_ptr, out_len),
            IOCTL_DVD_LOW_READ => self.dvd_low_read(ctx, in_ptr, out_ptr, out_len),
            IOCTL_DVD_LOW_GET_STATUS_REGISTER => self.dvd_low_get_status_register(ctx, out_ptr, out_len),
            IOCTL_DVD_LOW_GET_COVER_REGISTER => self.dvd_low_get_cover_register(ctx, out_ptr, out_len),
            IOCTL_DVD_LOW_GET_CONTROL_REGISTER => self.dvd_low_get_control_register(ctx, out_ptr, out_len),
            IOCTL_DVD_LOW_STOP_MOTOR => self.dvd_low_stop_motor(ctx, in_ptr, out_ptr, out_len),
            IOCTL_DVD_LOW_READ_DISK_BCA => self.dvd_low_read_disk_bca(ctx, out_ptr, out_len),
            _ => {
                tracing::warn!(
                    cmd = format!("{cmd:08X}"),
                    in_buf = format!("{:02X?}", ctx.mmio.phys_slice(in_ptr, in_len as usize)),
                    in_len,
                    out_buf = format!("{:02X?}", ctx.mmio.phys_slice(out_ptr, out_len as usize)),
                    out_len,
                    "Unknown IOCTL"
                );
                IPC_EINVAL
            }
        }
    }

    fn dvd_low_open_partition<const SYSTEM: SystemId>(
        &mut self,
        ctx: &mut DiscContext<'_, SYSTEM>,
        in_count: u32,
        io_count: u32,
        vec_ptr: u32,
    ) -> i32 {
        if in_count != 3 || io_count != 2 {
            return DI_RET_SECURITY_ERROR;
        }
        if !super::vec_lens_match(ctx.mmio, vec_ptr, &[0x20]) || super::vec_len(ctx.mmio, vec_ptr, 4) < 4 {
            return DI_RET_SECURITY_ERROR;
        }

        let in_ptr = super::vec_data(ctx.mmio, vec_ptr, 0);
        let tmd_ptr = super::vec_data(ctx.mmio, vec_ptr, 3);
        let result_ptr = super::vec_data(ctx.mmio, vec_ptr, 4);
        if (in_ptr & 3) != 0 || !tmd_ptr.is_multiple_of(DI_DMA_ALIGNMENT) || (result_ptr & 3) != 0 {
            return DI_RET_BAD_ALIGNMENT;
        }

        let partition_offset = self::partition_offset(ctx.mmio, in_ptr);
        let Some(dvd) = ctx.di.dvd.as_ref() else {
            self.last_error = DI_ERROR_LBA_OUT_OF_RANGE;
            return DI_RET_ERROR;
        };

        if !dvd.header().is_wii() || !dvd.has_partition(partition_offset) {
            self.last_error = DI_ERROR_LBA_OUT_OF_RANGE;
            return DI_RET_ERROR;
        }

        let (tmd_size, tmd_offset) = dvd.partition_tmd_descriptor(partition_offset);
        if super::vec_len(ctx.mmio, vec_ptr, 3) < tmd_size {
            return DI_RET_SECURITY_ERROR;
        }

        dvd.read_raw_disc(tmd_offset, ctx.mmio.phys_slice_mut(tmd_ptr, tmd_size as usize));
        ctx.mmio.phys_write_u32(result_ptr, 0);

        #[cfg(feature = "jit")]
        ctx.mmio.queue_icbi_for_range(tmd_ptr, tmd_size);

        self.last_error = DI_ERROR_OK;
        self.partition_offset = Some(partition_offset);

        tracing::debug!(
            partition_offset = format!("{partition_offset:#011X}"),
            tmd_size,
            dst = format!("{tmd_ptr:#010X}"),
            "DVDLowOpenPartition"
        );
        DI_RET_OK
    }

    #[inline(always)]
    fn dvd_low_close_partition(&mut self) -> i32 {
        self.partition_offset = None;
        DI_RET_OK
    }

    #[inline(always)]
    fn dvd_inquiry<const SYSTEM: SystemId>(
        &mut self,
        ctx: &mut DiscContext<'_, SYSTEM>,
        out_ptr: u32,
        out_len: u32,
    ) -> i32 {
        if !out_ptr.is_multiple_of(DI_DMA_ALIGNMENT) {
            return DI_RET_BAD_ALIGNMENT;
        }
        if out_len < DRIVE_INFO.len() as u32 {
            return DI_RET_SECURITY_ERROR;
        }

        ctx.mmio
            .phys_slice_mut(out_ptr, DRIVE_INFO.len())
            .copy_from_slice(&DRIVE_INFO);

        #[cfg(feature = "jit")]
        ctx.mmio.queue_icbi_for_range(out_ptr, DRIVE_INFO.len() as u32);

        self.last_error = DI_ERROR_OK;
        DI_RET_OK
    }

    #[inline(always)]
    fn dvd_read_disc_id<const SYSTEM: SystemId>(
        &mut self,
        ctx: &mut DiscContext<'_, SYSTEM>,
        out_ptr: u32,
        out_len: u32,
    ) -> i32 {
        if !out_ptr.is_multiple_of(DI_DMA_ALIGNMENT) {
            return DI_RET_BAD_ALIGNMENT;
        }
        if out_len < 0x20 {
            return DI_RET_SECURITY_ERROR;
        }

        let Some(dvd) = ctx.di.dvd.as_ref() else {
            self.last_error = DI_ERROR_LBA_OUT_OF_RANGE;
            return DI_RET_ERROR;
        };

        let dst = ctx.mmio.phys_slice_mut(out_ptr, 0x20);
        dvd.read_raw_disc(0, dst);

        #[cfg(feature = "jit")]
        ctx.mmio.queue_icbi_for_range(out_ptr, 0x20);

        self.last_error = DI_ERROR_OK;

        tracing::debug!(dst = format!("{out_ptr:#010X}"), "DVDLowReadDiskID");
        DI_RET_OK
    }

    #[inline(always)]
    fn dvd_low_unencrypted_read<const SYSTEM: SystemId>(
        &mut self,
        ctx: &mut DiscContext<'_, SYSTEM>,
        in_ptr: u32,
        out_ptr: u32,
        out_len: u32,
    ) -> i32 {
        let input = ctx.mmio.phys_read_struct::<DvdLowUnencryptedRead>(in_ptr);
        let length = input.length.get();
        let pos_bytes = input.position_bytes();
        let end_bytes = pos_bytes + length as u64;

        if !out_ptr.is_multiple_of(DI_DMA_ALIGNMENT) || !length.is_multiple_of(DI_DMA_ALIGNMENT) {
            return DI_RET_BAD_ALIGNMENT;
        }

        if out_len < length {
            return DI_RET_BAD_ALIGNMENT;
        }

        let range_idx = UNENCRYPTED_RANGES
            .iter()
            .position(|r| pos_bytes >= r.start && end_bytes <= r.end);
        let Some(range_idx) = range_idx else {
            return DI_RET_SECURITY_ERROR;
        };

        if range_idx == 0 {
            let Some(dvd) = ctx.di.dvd.as_ref() else {
                self.last_error = DI_ERROR_LBA_OUT_OF_RANGE;
                return DI_RET_ERROR;
            };

            let dst = ctx.mmio.phys_slice_mut(out_ptr, length as usize);
            dvd.read_raw_disc(pos_bytes as usize, dst);
            #[cfg(feature = "jit")]
            ctx.mmio.queue_icbi_for_range(out_ptr, length);
            self.last_error = DI_ERROR_OK;

            tracing::debug!(
                pos = format!("{pos_bytes:#011X}"),
                len = format!("{length:#X}"),
                dst = format!("{out_ptr:#010X}"),
                "DVDLowUnencryptedRead"
            );

            DI_RET_OK
        } else {
            self.last_error = DI_ERROR_LBA_OUT_OF_RANGE;

            tracing::warn!(
                pos = format!("{pos_bytes:#011X}"),
                len = format!("{length:#X}"),
                range_idx,
                "DVDLowUnencryptedRead: LBA out of range, if you see this error it's likely a Nintendo anti-piracy check. Ignore it."
            );

            DI_RET_ERROR
        }
    }

    #[inline(always)]
    fn dvd_low_request_error<const SYSTEM: SystemId>(
        &mut self,
        ctx: &mut DiscContext<'_, SYSTEM>,
        _in_ptr: u32,
        out_ptr: u32,
        _out_len: u32,
    ) -> i32 {
        let response = drive_error_response(ctx.di.cover.cover_status(), ctx.di.dvd.is_some(), self.last_error);
        ctx.mmio.phys_write_u32(out_ptr, response);
        self.last_error = DI_ERROR_OK;
        DI_RET_OK
    }

    #[inline(always)]
    fn dvd_low_report_key<const SYSTEM: SystemId>(
        &mut self,
        ctx: &mut DiscContext<'_, SYSTEM>,
        in_ptr: u32,
        _out_ptr: u32,
        _out_len: u32,
    ) -> i32 {
        let input = ctx.mmio.phys_read_struct::<DvdLowReportKey>(in_ptr);
        let param1 = input.param1;
        let param2 = input.param2.get();

        // Real retail drives reject this ioctl unconditionally. Nintendo titles
        // probe with (param1=4, param2=0) immediately after the unencrypted
        // read anti-piracy check and require return=2 with the drive error
        // set to "invalid command operation code".
        self.last_error = DI_ERROR_INVALID_COMMAND;

        tracing::warn!(
            param1 = format!("{param1:#04X}"),
            param2 = format!("{param2:#010X}"),
            "DVDLowReportKey"
        );

        DI_RET_ERROR
    }

    #[inline(always)]
    fn dvd_low_clear_cover_interrupt<const SYSTEM: SystemId>(
        &mut self,
        ctx: &mut DiscContext<'_, SYSTEM>,
        _in_ptr: u32,
        _out_ptr: u32,
        _out_len: u32,
    ) -> i32 {
        ctx.di.cover = ctx.di.cover.with_cover_interrupt(false);
        DI_RET_OK
    }

    #[inline(always)]
    fn dvd_low_read<const SYSTEM: SystemId>(
        &mut self,
        ctx: &mut DiscContext<'_, SYSTEM>,
        in_ptr: u32,
        out_ptr: u32,
        out_len: u32,
    ) -> i32 {
        let input = ctx.mmio.phys_read_struct::<DvdLowRead>(in_ptr);
        let size = input.size.get();
        let pos_bytes = input.position_bytes();

        if out_len < size {
            return DI_RET_SECURITY_ERROR;
        }

        let Some(dvd) = ctx.di.dvd.as_ref() else {
            self.last_error = DI_ERROR_LBA_OUT_OF_RANGE;
            return DI_RET_ERROR;
        };

        // Past the end of the disc is a drive error (e.g. the Error #001
        // check, which expects the out-of-range read to fail).
        if pos_bytes.saturating_add(u64::from(size)) > dvd.data_partition_size() {
            self.last_error = DI_ERROR_LBA_OUT_OF_RANGE;
            return DI_RET_ERROR;
        }

        let dst = ctx.mmio.phys_slice_mut(out_ptr, size as usize);
        match self.partition_offset {
            Some(partition_offset) => dvd.read_partition_into(partition_offset, pos_bytes as usize, dst),
            None => dvd.read_disc_into(pos_bytes as usize, dst),
        }
        #[cfg(feature = "jit")]
        ctx.mmio.queue_icbi_for_range(out_ptr, size);
        self.last_error = DI_ERROR_OK;

        tracing::debug!(
            pos = format!("{pos_bytes:#011X}"),
            len = format!("{size:#X}"),
            dst = format!("{out_ptr:#010X}"),
            "DVDLowRead"
        );

        DI_RET_OK
    }

    #[inline(always)]
    fn dvd_low_get_status_register<const SYSTEM: SystemId>(
        &mut self,
        ctx: &mut DiscContext<'_, SYSTEM>,
        out_ptr: u32,
        out_len: u32,
    ) -> i32 {
        let value = ctx.di.status.raw();
        self::write_if_fits(ctx, out_ptr, out_len, value)
    }

    #[inline(always)]
    fn dvd_low_get_cover_register<const SYSTEM: SystemId>(
        &mut self,
        ctx: &mut DiscContext<'_, SYSTEM>,
        out_ptr: u32,
        out_len: u32,
    ) -> i32 {
        let value = ctx.di.cover.raw();
        self::write_if_fits(ctx, out_ptr, out_len, value)
    }

    #[inline(always)]
    fn dvd_low_get_control_register<const SYSTEM: SystemId>(
        &mut self,
        ctx: &mut DiscContext<'_, SYSTEM>,
        out_ptr: u32,
        out_len: u32,
    ) -> i32 {
        let value = ctx.di.control.raw();
        self::write_if_fits(ctx, out_ptr, out_len, value)
    }

    #[inline(always)]
    fn dvd_low_read_disk_bca<const SYSTEM: SystemId>(
        &mut self,
        ctx: &mut DiscContext<'_, SYSTEM>,
        out_ptr: u32,
        out_len: u32,
    ) -> i32 {
        if !out_ptr.is_multiple_of(DI_DMA_ALIGNMENT) {
            return DI_RET_BAD_ALIGNMENT;
        }

        if out_len < 0x40 {
            return DI_RET_SECURITY_ERROR;
        }

        let dst = ctx.mmio.phys_slice_mut(out_ptr, 0x40);
        dst.fill(0);
        dst[0x33] = 1;
        self.last_error = DI_ERROR_OK;

        tracing::debug!(dst = format!("{out_ptr:#010X}"), "DVDLowReadDiskBca");

        DI_RET_OK
    }

    #[inline(always)]
    fn dvd_low_stop_motor<const SYSTEM: SystemId>(
        &mut self,
        ctx: &mut DiscContext<'_, SYSTEM>,
        in_ptr: u32,
        out_ptr: u32,
        out_len: u32,
    ) -> i32 {
        let input = ctx.mmio.phys_read_struct::<DvdLowStopMotor>(in_ptr);
        tracing::debug!(eject = input.eject, kill = input.kill, "DVDLowStopMotor");

        if out_len >= 4 {
            ctx.mmio.phys_write_u32(out_ptr, ctx.di.immbuf);
        }

        DI_RET_OK
    }
}

#[inline(always)]
fn write_if_fits<const SYSTEM: SystemId>(
    ctx: &mut DiscContext<'_, SYSTEM>,
    out_ptr: u32,
    out_len: u32,
    value: u32,
) -> i32 {
    if out_len < 4 {
        return DI_RET_SECURITY_ERROR;
    }
    ctx.mmio.phys_write_u32(out_ptr, value);
    DI_RET_OK
}

#[repr(C, packed)]
#[derive(FromBytes, KnownLayout, Immutable)]
struct DvdLowUnencryptedRead {
    pub cmd: u8,
    _pad: [u8; 3],
    pub length: U32,
    pub position: U32,
}

impl DvdLowUnencryptedRead {
    fn position_bytes(&self) -> u64 {
        (self.position.get() as u64) << 2
    }
}

#[repr(C, packed)]
#[derive(FromBytes, KnownLayout, Immutable)]
struct DvdLowReportKey {
    pub cmd: u8,
    _pad: [u8; 6],
    pub param1: u8,
    pub param2: U32,
}

#[repr(C, packed)]
#[derive(FromBytes, KnownLayout, Immutable)]
struct DvdLowStopMotor {
    pub cmd: u8,
    _pad0: [u8; 6],
    pub eject: u8,
    _pad1: [u8; 3],
    pub kill: u8,
}

#[repr(C, packed)]
#[derive(FromBytes, KnownLayout, Immutable)]
struct DvdLowRead {
    pub cmd: u8,
    _pad: [u8; 3],
    pub size: U32,
    pub position: U32,
}

impl DvdLowRead {
    fn position_bytes(&self) -> u64 {
        (self.position.get() as u64) << 2
    }
}

struct UnencryptedRange {
    start: u64,
    end: u64,
}

const UNENCRYPTED_RANGES: [UnencryptedRange; 3] = [
    UnencryptedRange {
        start: 0x0_0000_0000,
        end: 0x0_0005_0000,
    },
    UnencryptedRange {
        start: 0x1_1828_0000,
        end: 0x1_1828_0020,
    },
    UnencryptedRange {
        start: 0x1_FB50_0000,
        end: 0x1_FB50_0020,
    },
];
