pub mod arm;
pub mod hle;
pub mod lle;

use self::hle::IosDevice;
use crate::savestate::{StateError, StateReader, StateWriter};
use crate::{System, SystemId};

pub enum Starlet {
    Hle(hle::StarletHle),
    Lle(lle::StarletLle),
}

impl Starlet {
    pub fn new() -> Self {
        Self::Hle(hle::StarletHle::new())
    }

    pub(crate) fn initialize(&mut self) {
        match self {
            Self::Hle(hle) => hle.initialize_devices(),
            Self::Lle(lle) => lle.initialize(),
        }
    }

    pub(crate) fn is_lle(&self) -> bool {
        matches!(self, Self::Lle(_))
    }

    pub(crate) fn broadway_reset_held(&self) -> bool {
        matches!(self, Self::Lle(lle) if lle.broadway_reset_held())
    }

    pub(crate) fn read_broadway_word(&self, address: u32) -> Option<u32> {
        match self {
            Self::Lle(lle) => lle.read_broadway_word(address),
            Self::Hle(_) => None,
        }
    }

    pub(crate) fn write_broadway_word(&mut self, address: u32, value: u32) -> bool {
        match self {
            Self::Lle(lle) => lle.write_broadway_word(address, value),
            Self::Hle(_) => false,
        }
    }

    pub(crate) fn take_broadway_boot(&mut self) -> Option<[u8; lle::EXI_BOOT_SIZE]> {
        match self {
            Self::Hle(_) => None,
            Self::Lle(lle) => lle.take_broadway_boot(),
        }
    }

    pub(crate) fn prepare_disc_boot(&mut self, game_code: [u8; 4], title_id: u64) {
        match self {
            Self::Hle(hle) => hle.prepare_disc_boot(game_code, title_id),
            Self::Lle(_) => {}
        }
    }

    fn hle_mut(&mut self) -> &mut hle::StarletHle {
        match self {
            Self::Hle(hle) => hle,
            Self::Lle(lle) => lle.unimplemented(),
        }
    }

    pub fn set_wiimote_buttons(&mut self, buttons: u16) -> bool {
        match self {
            Self::Hle(hle) => hle.set_wiimote_buttons(buttons),
            Self::Lle(lle) => lle.bluetooth.device.set_wiimote_buttons(buttons),
        }
    }

    pub fn set_wiimote_shake(&mut self, active: bool) {
        match self {
            Self::Hle(hle) => hle.set_wiimote_shake(active),
            Self::Lle(lle) => lle.bluetooth.device.set_wiimote_shake(active),
        }
    }

    pub fn set_widescreen(&mut self, widescreen: bool) {
        match self {
            Self::Hle(hle) => hle.set_widescreen(widescreen),
            Self::Lle(_) => {}
        }
    }

    pub fn set_wiimote_options(&mut self, attached: bool, sideways: bool) {
        match self {
            Self::Hle(hle) => hle.set_wiimote_options(attached, sideways),
            Self::Lle(lle) => lle.bluetooth.device.set_wiimote_options(attached, sideways),
        }
    }

    pub fn set_wiimote_accel(&mut self, accel: Option<[f32; 3]>) {
        match self {
            Self::Hle(hle) => hle.set_wiimote_accel(accel),
            Self::Lle(lle) => lle.bluetooth.device.set_wiimote_accel(accel),
        }
    }

    pub fn wiimote_rumble(&self) -> bool {
        match self {
            Self::Hle(hle) => hle.wiimote_rumble(),
            Self::Lle(lle) => lle.bluetooth.device.wiimote_rumble(),
        }
    }

    pub fn set_nunchuk(&mut self, buttons: u8, stick_x: u8, stick_y: u8) -> bool {
        match self {
            Self::Hle(hle) => hle.set_nunchuk(buttons, stick_x, stick_y),
            Self::Lle(lle) => lle.bluetooth.device.set_nunchuk(buttons, stick_x, stick_y),
        }
    }

    pub fn set_ir_pointer(&mut self, pointer: Option<(u16, u16)>) -> bool {
        match self {
            Self::Hle(hle) => hle.set_ir_pointer(pointer),
            Self::Lle(lle) => lle.bluetooth.device.set_ir_pointer(pointer),
        }
    }

    pub(crate) fn tick_wiimote(&mut self) {
        match self {
            Self::Hle(hle) => hle.tick_wiimote(),
            Self::Lle(lle) => lle.bluetooth.device.tick_input_report(),
        }
    }

    pub fn save_state(&mut self, w: &mut StateWriter) {
        match self {
            Self::Hle(hle) => hle.save_state(w),
            Self::Lle(lle) => lle.unimplemented(),
        }
    }

    pub fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        match self {
            Self::Hle(hle) => hle.load_state(r),
            Self::Lle(lle) => lle.unimplemented(),
        }
    }
}

pub(crate) fn on_ppc_request<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>) {
    match &sys.starlet {
        Starlet::Hle(_) => hle::on_ppc_request(sys),
        Starlet::Lle(_) => {}
    }
}

pub(crate) fn on_ppc_ack<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>) {
    match &sys.starlet {
        Starlet::Hle(_) => hle::schedule_drain(sys),
        Starlet::Lle(_) => {}
    }
}

pub(crate) fn deliver_pending<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>) {
    match &sys.starlet {
        Starlet::Hle(_) => hle::deliver_pending(sys),
        Starlet::Lle(_) => {}
    }
}

pub(crate) fn run<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>, broadway_cycles: u64) {
    match &mut sys.starlet {
        Starlet::Hle(_) => {}
        Starlet::Lle(lle) => {
            lle.run(
                &mut sys.mmio,
                &mut sys.hollywood.ipc,
                &mut sys.hollywood.irq,
                &mut sys.di,
                &mut sys.exi,
                &mut sys.sd_card,
                broadway_cycles,
            );
            crate::hollywood::ipc::refresh_interrupt(sys);
            crate::flipper::exi::refresh_interrupts(sys);
        }
    }
}
