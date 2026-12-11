use crate::hollywood::regs::{ArmCtrl, ArmMsg, PpcCtrl, PpcMsg};
use crate::{System, SystemId};

pub(crate) const IOS_OPEN: u32 = 1;
pub(crate) const IOS_CLOSE: u32 = 2;
pub(crate) const IOS_READ: u32 = 3;
pub(crate) const IOS_WRITE: u32 = 4;
pub(crate) const IOS_SEEK: u32 = 5;
pub(crate) const IOS_IOCTL: u32 = 6;
pub(crate) const IOS_IOCTLV: u32 = 7;

#[derive(Clone, Copy)]
pub struct Ipc {
    pub ppcmsg: PpcMsg,
    pub ppcctrl: PpcCtrl,
    pub armmsg: ArmMsg,
    pub armctrl: ArmCtrl,
}

impl Ipc {
    pub fn new() -> Self {
        Ipc {
            ppcmsg: PpcMsg::from_raw(0),
            ppcctrl: PpcCtrl::from_raw(0),
            armmsg: ArmMsg::from_raw(0),
            armctrl: ArmCtrl::from_raw(0),
        }
    }

    pub(crate) fn arm_control(&self) -> ArmCtrl {
        self.armctrl
            .with_reply(self.ppcctrl.arm_response())
            .with_ppc_response_ack(self.ppcctrl.ack_response())
            .with_ppc_request(self.ppcctrl.execute())
            .with_ack_request(self.ppcctrl.arm_post_ack())
    }

    pub(crate) fn write_ppc_control(&mut self, value: PpcCtrl) {
        self.ppcctrl = value
            .with_execute(self.ppcctrl.execute() || value.execute())
            .with_ack_response(self.ppcctrl.ack_response() || value.ack_response())
            .with_arm_response(self.ppcctrl.arm_response() && !value.arm_response())
            .with_arm_post_ack(self.ppcctrl.arm_post_ack() && !value.arm_post_ack());
    }

    pub(crate) fn write_arm_control(&mut self, value: ArmCtrl) {
        self.armctrl = value;
        self.ppcctrl = self
            .ppcctrl
            .with_execute(self.ppcctrl.execute() && !value.ppc_request())
            .with_ack_response(self.ppcctrl.ack_response() && !value.ppc_response_ack())
            .with_arm_response(self.ppcctrl.arm_response() || value.reply())
            .with_arm_post_ack(self.ppcctrl.arm_post_ack() || value.ack_request());
    }

    pub(crate) fn arm_irq_pending(&self) -> bool {
        (self.ppcctrl.execute() && self.armctrl.irq_ppc_request())
            || (self.ppcctrl.ack_response() && self.armctrl.irq_ppc_response_ack())
    }

    pub(crate) fn ppc_irq_pending(&self) -> bool {
        (self.ppcctrl.arm_response() && self.ppcctrl.irq_arm_response())
            || (self.ppcctrl.arm_post_ack() && self.ppcctrl.irq_arm_post_ack())
    }
}

pub(crate) fn refresh_interrupt<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>) {
    if sys.hollywood.ipc.ppc_irq_pending() {
        sys.hollywood.irq.cause = sys.hollywood.irq.cause.with_ipc(true);
    }
    super::irq::route_to_pi(sys);
}

crate::mmio_device_dispatch! {
    read = ipc_read,
    write = ipc_write,
    registers = [
        crate::hollywood::regs::PpcMsg,
        crate::hollywood::regs::PpcCtrl,
        crate::hollywood::regs::ArmMsg,
        crate::hollywood::regs::ArmCtrl,
    ],
}
