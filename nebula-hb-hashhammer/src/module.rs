//! The RP2040 as the board's module.

use bm13xx_chain::Baud;
use embassy_rp::{
    gpio::Output,
    i2c::{Async, I2c},
    pac,
    peripherals::I2C1,
    uart::{BufferedUart, Error},
    watchdog::Watchdog,
};
use embassy_time::Duration;
use embedded_io_async::{ErrorType, Read, ReadReady, Write};
use nebula_hashhammer::module::{self, Module};

/// The bus's SDA and SCL pins.
const LINES: u32 = (1 << 2) | (1 << 3);
/// The serial line's TX pin.
const TX: usize = 8;

pub struct Rp2040;

impl Module for Rp2040 {
    type I2c = I2c<'static, I2C1, Async>;
    type Uart = AsicUart;
    type Output = Output<'static>;
    type Watchdog = Dog;

    fn bus_lines_high() -> bool {
        pac::SIO.gpio_in(0).read() & LINES == LINES
    }

    fn drive_tx(on: bool) {
        pac::IO_BANK0.gpio(TX).ctrl().modify(|w| {
            w.set_oeover(if on {
                pac::io::vals::Oeover::NORMAL
            } else {
                pac::io::vals::Oeover::DISABLE
            })
        });
    }

    fn restart() -> ! {
        cortex_m::peripheral::SCB::sys_reset()
    }
}

/// The RP2040's watchdog, and its period once started.
pub struct Dog {
    dev: Watchdog,
    period: Duration,
}

impl Dog {
    pub fn new(dev: Watchdog) -> Self {
        Self {
            dev,
            period: Duration::MIN,
        }
    }
}

impl module::Watchdog for Dog {
    fn start(&mut self, period: Duration) {
        self.period = period;
        // a halted core no longer watches the chips
        self.dev.pause_on_debug(false);
        self.dev.start(period);
    }

    fn feed(&mut self) {
        self.dev.feed(self.period);
    }
}

/// The chips' serial line, with the baud rate bm13xx-chain changes.
pub struct AsicUart(pub BufferedUart);

impl Baud for AsicUart {
    fn set_baudrate(&mut self, baudrate: u32) {
        self.0.set_baudrate(baudrate);
    }
}

impl ErrorType for AsicUart {
    type Error = Error;
}

impl Read for AsicUart {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        self.0.read(buf).await
    }
}

impl ReadReady for AsicUart {
    fn read_ready(&mut self) -> Result<bool, Error> {
        self.0.read_ready()
    }
}

impl Write for AsicUart {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Error> {
        self.0.write(buf).await
    }

    async fn flush(&mut self) -> Result<(), Error> {
        self.0.flush().await
    }
}
