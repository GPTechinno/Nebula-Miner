//! The end of the control board's flash, kept out of the program's by
//! `memory.x`: the board's diagnoses.

use embassy_rp::{
    Peri,
    flash::{Blocking, ERASE_SIZE, Error, Flash},
    peripherals::FLASH,
};
use nebula_diag::store::{self, PAGE, SLOT_PAGES, SLOTS};

const FLASH_SIZE: usize = 16 * 1024 * 1024;
/// What `memory.x` leaves at the flash's end.
const KEPT: usize = 64 * 1024;
const SLOT: usize = PAGE * SLOT_PAGES as usize;
const _: () = assert!(SLOT.is_multiple_of(ERASE_SIZE) && SLOT * SLOTS as usize <= KEPT);

/// The interrupts wait while it is written: 1 ms a page, and up to 0.8 s a
/// slot to erase, which is done with the chips off.
pub struct Store(Flash<'static, FLASH, Blocking, FLASH_SIZE>);

impl Store {
    pub fn new(flash: Peri<'static, FLASH>) -> Self {
        Self(Flash::new_blocking(flash))
    }
}

fn offset(slot: u8, page: u8) -> u32 {
    (FLASH_SIZE - KEPT + usize::from(slot) * SLOT + usize::from(page) * PAGE) as u32
}

impl store::Flash for Store {
    type Error = Error;

    fn read(&mut self, slot: u8, page: u8, buf: &mut [u8; PAGE]) -> Result<(), Error> {
        self.0.blocking_read(offset(slot, page), buf)
    }

    fn program(&mut self, slot: u8, page: u8, data: &[u8; PAGE]) -> Result<(), Error> {
        self.0.blocking_write(offset(slot, page), data)
    }

    fn erase(&mut self, slot: u8) -> Result<(), Error> {
        let from = offset(slot, 0);
        self.0.blocking_erase(from, from + SLOT as u32)
    }
}
