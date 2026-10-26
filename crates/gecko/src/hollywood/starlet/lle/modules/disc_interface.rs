use crate::dvd::regs::DiCoverRegister;

pub(crate) struct DiscInterface {
    cover: DiCoverRegister,
}

impl Default for DiscInterface {
    fn default() -> Self {
        Self {
            cover: DiCoverRegister::zeroed().with_cover_status(true),
        }
    }
}

impl DiscInterface {
    pub(crate) fn read_cover(&self) -> u32 {
        self.cover.raw()
    }

    pub(crate) fn write_cover(&mut self, value: u32) {
        let control = DiCoverRegister::from_raw(value);
        self.cover.set_cover_interrupt_mask(control.cover_interrupt_mask());
        if control.cover_interrupt() {
            self.cover.set_cover_interrupt(false);
        }
    }
}
