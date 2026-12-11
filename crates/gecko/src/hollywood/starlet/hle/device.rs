use crate::dvd::DvdInterface;
use crate::flipper::pi::ProcessorInterface;
use crate::mmio::Mmio;
use crate::scheduler::Scheduler;
use crate::sdcard::SdCard;
use crate::system::{SystemId, WII};

pub const IPC_EINVAL: i32 = -4;
pub const IPC_ENOENT: i32 = -6;

pub const IPC_HUNG: i32 = i32::MIN;

pub struct DeviceContext<'a> {
    pub mmio: &'a mut Mmio<{ WII }>,
    pub scheduler: &'a mut Scheduler<{ WII }>,
    pub di: &'a mut DvdInterface,
    pub sd_card: &'a mut SdCard,
    pub pi: &'a mut ProcessorInterface,
    pub device_path: String,
    pub reload_ios: Option<&'static crate::wii::ios::MemoryValues>,
}

/// Guest address of ioctlv vector `idx`.
#[inline(always)]
pub(crate) fn vec_data<const SYS: SystemId>(mmio: &Mmio<SYS>, vec_ptr: u32, idx: u32) -> u32 {
    mmio.phys_read_u32(vec_ptr + idx * 8)
}

/// Length of ioctlv vector `idx`.
#[inline(always)]
pub(crate) fn vec_len<const SYS: SystemId>(mmio: &Mmio<SYS>, vec_ptr: u32, idx: u32) -> u32 {
    mmio.phys_read_u32(vec_ptr + idx * 8 + 4)
}

/// Whether the ioctlv vectors have exactly the lengths in `lens`.
pub(crate) fn vec_lens_match<const SYS: SystemId>(mmio: &Mmio<SYS>, vec_ptr: u32, lens: &[u32]) -> bool {
    (0..)
        .zip(lens)
        .all(|(idx, &len)| self::vec_len(mmio, vec_ptr, idx) == len)
}

pub trait IosDevice: Send {
    fn open(&mut self, _ctx: &mut DeviceContext<'_>, _mode: u32) -> i32 {
        0
    }

    fn close(&mut self, _ctx: &mut DeviceContext<'_>) -> i32 {
        0
    }

    fn read(&mut self, ctx: &mut DeviceContext<'_>, out_ptr: u32, out_len: u32) -> i32 {
        tracing::warn!(
            device = &ctx.device_path,
            out_ptr = format!("{out_ptr:#010X}"),
            out_len,
            "IOS_Read: unimplemented"
        );
        IPC_EINVAL
    }

    fn write(&mut self, ctx: &mut DeviceContext<'_>, in_ptr: u32, in_len: u32) -> i32 {
        tracing::warn!(
            device = &ctx.device_path,
            in_ptr = format!("{in_ptr:#010X}"),
            in_len,
            "IOS_Write: unimplemented"
        );
        IPC_EINVAL
    }

    fn seek(&mut self, ctx: &mut DeviceContext<'_>, offset: i32, whence: i32) -> i32 {
        tracing::warn!(device = &ctx.device_path, offset, whence, "IOS_Seek: unimplemented");
        0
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
        tracing::warn!(
            device = &ctx.device_path,
            cmd = format!("{cmd:#010X}"),
            in_buf = format!("{:02X?}", ctx.mmio.phys_slice(in_ptr, in_len as usize)),
            in_len,
            out_buf = format!("{:02X?}", ctx.mmio.phys_slice(out_ptr, out_len as usize)),
            out_len,
            "IOS_Ioctl: unimplemented"
        );
        IPC_EINVAL
    }

    fn ioctlv(&mut self, ctx: &mut DeviceContext<'_>, cmd: u32, in_count: u32, io_count: u32, vec_ptr: u32) -> i32 {
        tracing::warn!(
            device = &ctx.device_path,
            cmd = format!("{cmd:#010X}"),
            in_count,
            io_count,
            vec_ptr = format!("{vec_ptr:#010X}"),
            "IOS_Ioctlv: unimplemented"
        );
        IPC_EINVAL
    }

    fn set_wiimote_buttons(&mut self, _buttons: u16) -> bool {
        false
    }

    fn save_state(&mut self, _w: &mut crate::savestate::StateWriter) {}

    fn load_state(&mut self, _r: &mut crate::savestate::StateReader<'_>) -> Result<(), crate::savestate::StateError> {
        Ok(())
    }

    fn host_file_state(&mut self) -> Option<(u32, u64)> {
        None
    }

    fn set_wiimote_shake(&mut self, _active: bool) {}

    fn set_widescreen(&mut self, _widescreen: bool) {}

    fn set_wiimote_options(&mut self, _attached: bool, _sideways: bool) {}

    fn set_wiimote_accel(&mut self, _accel: Option<[f32; 3]>) {}

    fn wiimote_rumble(&self) -> bool {
        false
    }

    fn set_nunchuk(&mut self, _buttons: u8, _stick_x: u8, _stick_y: u8) -> bool {
        false
    }

    fn set_ir_pointer(&mut self, _pointer: Option<(u16, u16)>) -> bool {
        false
    }

    fn tick_input_report(&mut self) {}
}
