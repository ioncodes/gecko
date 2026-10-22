pub struct StarletLle;

impl StarletLle {
    pub fn new() -> Self {
        Self
    }

    pub(crate) fn initialize(&mut self) {
        self.unimplemented()
    }

    pub(super) fn unimplemented(&self) -> ! {
        unimplemented!("Starlet LLE is not implemented yet")
    }
}
