pub(super) const NAND_BASE: u32 = 0x0D01_0000;
pub(super) const NAND_END: u32 = NAND_BASE + ENGINE_SIZE - 1;
pub(super) const AES_BASE: u32 = 0x0D02_0000;
pub(super) const AES_END: u32 = AES_BASE + ENGINE_SIZE - 1;
pub(super) const SHA_BASE: u32 = 0x0D03_0000;
pub(super) const SHA_END: u32 = SHA_BASE + ENGINE_SIZE - 1;
const ENGINE_SIZE: u32 = 0x20;

pub(super) const EHCI_BASE: u32 = 0x0D04_0000;
pub(super) const EHCI_END: u32 = EHCI_BASE + PERIPHERAL_SIZE - 1;
pub(super) const USB0_BASE: u32 = 0x0D05_0000;
pub(super) const USB0_END: u32 = USB0_BASE + PERIPHERAL_SIZE - 1;
pub(super) const USB1_BASE: u32 = 0x0D06_0000;
pub(super) const USB1_END: u32 = USB1_BASE + PERIPHERAL_SIZE - 1;
pub(super) const SD_CARD_BASE: u32 = 0x0D07_0000;
pub(super) const SD_CARD_END: u32 = SD_CARD_BASE + PERIPHERAL_SIZE - 1;
pub(super) const SDIO_BASE: u32 = 0x0D08_0000;
pub(super) const SDIO_END: u32 = SDIO_BASE + PERIPHERAL_SIZE - 1;
const PERIPHERAL_SIZE: u32 = 0x100;

pub(super) const DI_STATUS: u32 = 0x0D80_6000;
pub(super) const DI_COVER: u32 = 0x0D80_6004;
pub(super) const DI_TRANSFER_START: u32 = 0x0D80_6008;
pub(super) const DI_TRANSFER_END: u32 = 0x0D80_6020;

pub(super) const HW_BASE: u32 = 0x0D80_0000;
pub(super) const HW_END: u32 = HW_BASE + HW_SIZE - 1;
pub(super) const HW_SIZE: u32 = 0x400;

pub(super) const NAND_CTRL: u32 = 0x00;
pub(super) const NAND_CONFIG: u32 = 0x04;
pub(super) const NAND_ADDR0: u32 = 0x08;
pub(super) const NAND_ADDR1: u32 = 0x0C;
pub(super) const NAND_DATABUF: u32 = 0x10;
pub(super) const NAND_ECCBUF: u32 = 0x14;

pub(super) const AES_CTRL: u32 = 0x00;
pub(super) const AES_SRC: u32 = 0x04;
pub(super) const AES_DEST: u32 = 0x08;
pub(super) const AES_KEY: u32 = 0x0C;
pub(super) const AES_IV: u32 = 0x10;

pub(super) const SHA_CTRL: u32 = 0x00;
pub(super) const SHA_SRC: u32 = 0x04;
pub(super) const SHA_H0: u32 = 0x08;
pub(super) const SHA_H4: u32 = 0x18;

pub(super) const HW_IPC_PPCMSG: u32 = 0x000;
pub(super) const HW_IPC_PPCCTRL: u32 = 0x004;
pub(super) const HW_IPC_ARMMSG: u32 = 0x008;
pub(super) const HW_IPC_ARMCTRL: u32 = 0x00C;
pub(super) const HW_TIMER: u32 = 0x010;
pub(super) const HW_ALARM: u32 = 0x014;
pub(super) const HW_PPCIRQFLAG: u32 = 0x030;
pub(super) const HW_PPCIRQMASK: u32 = 0x034;
pub(super) const HW_ARMIRQFLAG: u32 = 0x038;
pub(super) const HW_ARMIRQMASK: u32 = 0x03C;
pub(super) const HW_SRNPROT: u32 = 0x060;
pub(super) const HW_AHBPROT: u32 = 0x064;
pub(super) const HW_EXICTRL: u32 = 0x070;
pub(super) const HW_USB_RESET: u32 = 0x088;
pub(super) const HW_GPIO1BINTFLAG: u32 = 0x0D0;
pub(super) const HW_GPIO1OUT: u32 = 0x0E0;
pub(super) const HW_GPIO1IN: u32 = 0x0E8;
pub(super) const HW_GPIO1INTFLAG: u32 = 0x0F0;
pub(super) const HW_DIFLAGS: u32 = 0x180;
pub(super) const HW_SPARE0: u32 = 0x188;
pub(super) const HW_BOOT0: u32 = 0x18C;
pub(super) const HW_RESETS: u32 = 0x194;
pub(super) const HW_PLLSYS: u32 = 0x1B0;
pub(super) const HW_PLLSYSEXT: u32 = 0x1B4;
pub(super) const HW_EFUSEADDR: u32 = 0x1EC;
pub(super) const HW_EFUSEDATA: u32 = 0x1F0;
pub(super) const HW_VERSION: u32 = 0x214;

pub(super) const USB_RESET_ALL: u32 = 0xFE;

pub(super) const EXI_BOOT_BASE: u32 = 0x0D80_6840;
pub(crate) const EXI_BOOT_SIZE: usize = 64;
pub(super) const EXI_BOOT_END: u32 = EXI_BOOT_BASE + EXI_BOOT_SIZE as u32 - 1;

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
pub(super) struct Resets {
    #[bits(4)]
    pub broadway_reset_released: bool,
    #[bits(5)]
    pub broadway_reset5_released: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
pub(super) struct DiFlags {
    #[bits(20)]
    pub boot_code: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone)]
pub(super) struct ExiControl {
    #[bits(0)]
    pub enabled: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
pub(super) struct ArmInterrupts {
    #[bits(0)]
    pub timer: bool,
    #[bits(1)]
    pub nand: bool,
    #[bits(2)]
    pub aes: bool,
    #[bits(3)]
    pub sha: bool,
    #[bits(4)]
    pub ehci: bool,
    #[bits(7)]
    pub sd_card: bool,
    #[bits(8)]
    pub sdio: bool,
    #[bits(18)]
    pub disc_interface: bool,
    #[bits(31)]
    pub ipc: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
pub(super) struct Spare0 {
    #[bits(16)]
    pub bit16: bool,
    #[bits(25)]
    pub bit25: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
pub(super) struct Boot0 {
    #[bits(0..=3)]
    pub status: u8,
    #[bits(12)]
    pub rom_disabled: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
pub(super) struct SramProtection {
    #[bits(3)]
    pub broadway_access: bool,
    #[bits(5)]
    pub bank_swap: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
pub(super) struct NandCtrl {
    #[bits(31)]
    pub exec: bool,
    #[bits(30)]
    pub irq: bool,
    #[bits(29)]
    pub error: bool,
    #[bits(24..=28)]
    pub address_mask: u8,
    #[bits(16..=23)]
    pub command: u8,
    #[bits(15)]
    pub wait: bool,
    #[bits(14)]
    pub write: bool,
    #[bits(13)]
    pub read: bool,
    #[bits(12)]
    pub ecc: bool,
    #[bits(0..=11)]
    pub len: u16,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
pub(super) struct AesCtrl {
    #[bits(31)]
    pub exec: bool,
    #[bits(30)]
    pub irq: bool,
    #[bits(29)]
    pub error: bool,
    #[bits(28)]
    pub enable: bool,
    #[bits(27)]
    pub decrypt: bool,
    #[bits(12)]
    pub chain: bool,
    #[bits(0..=11)]
    pub blocks: u16,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
pub(super) struct ShaCtrl {
    #[bits(31)]
    pub exec: bool,
    #[bits(30)]
    pub irq: bool,
    #[bits(29)]
    pub error: bool,
    #[bits(0..=9)]
    pub blocks: u16,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
pub(super) struct Gpio1Out {
    #[bits(10)]
    pub seeprom_select: bool,
    #[bits(11)]
    pub seeprom_clock: bool,
    #[bits(12)]
    pub seeprom_data: bool,
    #[bits(16..=23)]
    pub debug: u8,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
pub(super) struct Gpio1In {
    #[bits(13)]
    pub seeprom_data: bool,
}

#[chapa::bitfield(u32, order = lsb0)]
#[derive(Copy, Clone, Debug)]
pub(super) struct EfuseAddr {
    #[bits(31)]
    pub read: bool,
    #[bits(0..=4)]
    pub word: u8,
}
