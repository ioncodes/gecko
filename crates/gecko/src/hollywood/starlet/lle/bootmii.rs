use super::bus::Bus;
use crate::hollywood::starlet::arm::Cpu;
use crate::system::SystemId;

const BOOT1_PAYLOAD: u32 = 0x0002_8700;
const HEADER_SIZE: usize = 16;
const ENTRY_POINT: u32 = BOOT1_PAYLOAD + HEADER_SIZE as u32;
const BOOT_ARGUMENT: u32 = BOOT1_PAYLOAD + ARGUMENT_FIELD as u32;

const MINI_BOOT2_PAYLOAD: u32 = 0x1100_0000;
const MINI_BOOT2_ENTRY: u32 = MINI_BOOT2_PAYLOAD + HEADER_SIZE as u32;
const MINI_BOOT2_ARGUMENT: u32 = MINI_BOOT2_PAYLOAD + ARGUMENT_FIELD as u32;
const MINI_BOOT2_ARGUMENT_VALUE: u32 = 0x42;

const HEADER_SIZE_FIELD: usize = 0;
const LOADER_SIZE_FIELD: usize = 4;
const ELF_SIZE_FIELD: usize = 8;
const ARGUMENT_FIELD: usize = 12;

pub(super) struct BootMii {
    image: Option<Vec<u8>>,
}

impl BootMii {
    pub(super) fn new(image: Vec<u8>) -> Self {
        let field = |offset| {
            let bytes = image[offset..].first_chunk().unwrap();
            u32::from_be_bytes(*bytes) as usize
        };

        assert_eq!(field(HEADER_SIZE_FIELD), HEADER_SIZE, "unsupported BootMii ARM header");
        assert_eq!(
            HEADER_SIZE + field(LOADER_SIZE_FIELD) + field(ELF_SIZE_FIELD),
            image.len(),
            "invalid BootMii ARM image size"
        );

        Self { image: Some(image) }
    }

    pub(super) fn dispatch<const SYSTEM: SystemId>(&mut self, cpu: &mut Cpu, bus: &mut Bus<SYSTEM>) {
        let [Some((ENTRY_POINT, _)), _] = cpu.pipeline.pending() else {
            return;
        };
        let Some(image) = self.image.take() else {
            return;
        };

        bus.mmio
            .phys_slice_mut(BOOT1_PAYLOAD, image.len())
            .copy_from_slice(&image);
        bus.mmio.phys_write_u32(BOOT_ARGUMENT, 1);

        cpu.set_pc(ENTRY_POINT);
    }

    pub(super) fn entering_boot2<const SYSTEM: SystemId>(&self, cpu: &Cpu, bus: &Bus<SYSTEM>) -> bool {
        let [Some((MINI_BOOT2_ENTRY, _)), _] = cpu.pipeline.pending() else {
            return false;
        };

        self.image.is_none() && bus.mmio.phys_read_u32(MINI_BOOT2_ARGUMENT) == MINI_BOOT2_ARGUMENT_VALUE
    }
}
