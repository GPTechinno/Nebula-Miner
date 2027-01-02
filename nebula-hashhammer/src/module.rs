//! What the board needs of the chip that drives it.

use core::convert::Infallible;

use bm13xx_chain::Baud;
use embassy_time::Duration;
use embedded_hal::digital::OutputPin;
use embedded_hal_async::i2c::I2c;
use embedded_io_async::{Read, ReadReady, Write};

/// The chip in the board's module connector.
pub trait Module: 'static {
    /// The board's bus at [`crate::board::I2C_HZ`], on the board's pull-ups
    /// alone.
    type I2c: I2c + 'static;
    /// The chips' serial line, at [`crate::board::ASIC_BAUDRATE`] first.
    type Uart: Read + ReadReady + Write + Baud + 'static;
    type Output: OutputPin<Error = Infallible> + 'static;
    type Watchdog: Watchdog + 'static;

    /// SDA and SCL are both high now.
    fn bus_lines_high() -> bool;

    /// The serial line's TX, which idles high, drives the board, or floats:
    /// a board without supply must not be fed through it.
    fn drive_tx(on: bool);

    /// Restarts the firmware.
    fn restart() -> !;
}

/// Restarts the firmware when it is not fed for its period.
pub trait Watchdog {
    fn start(&mut self, period: Duration);
    fn feed(&mut self);
}

/// Drives `pin` high or low.
pub(crate) fn drive(pin: &mut impl OutputPin<Error = Infallible>, high: bool) {
    let Ok(()) = pin.set_state(high.into());
}
