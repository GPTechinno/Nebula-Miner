//! The ESP32-S3 as the board's module.

use bm13xx_chain::Baud;
use embassy_time::Duration;
use embedded_io_async::{ErrorType, Read, ReadReady, Write};
use esp_hal::{
    Async,
    gpio::{DriveMode, Flex, InputConfig, Output, OutputConfig, Pin, Pull},
    i2c::master::I2c,
    peripherals::GPIO,
    rtc_cntl::{Rwdt, RwdtStage},
    uart::{Config, IoError, Uart},
};
use nebula_hashhammer::module::{self, Module};

/// The bus's pins: SDA on GPIO10, SCL on GPIO47.
const SDA: u32 = 1 << 10;
const SCL: u32 = 1 << (47 - 32);
/// The serial line's TX pin, GPIO37.
const TX: u32 = 1 << (37 - 32);

pub struct Esp32S3;

impl Module for Esp32S3 {
    type I2c = I2c<'static, Async>;
    type Uart = AsicUart;
    type Output = Output<'static>;
    type Watchdog = Dog;

    fn bus_lines_high() -> bool {
        let gpio = GPIO::regs();
        gpio.in_().read().bits() & SDA != 0 && gpio.in1().read().bits() & SCL != 0
    }

    fn drive_tx(on: bool) {
        let gpio = GPIO::regs();
        if on {
            gpio.enable1_w1ts().write(|w| unsafe { w.bits(TX) });
        } else {
            gpio.enable1_w1tc().write(|w| unsafe { w.bits(TX) });
        }
    }

    fn restart() -> ! {
        esp_hal::system::software_reset()
    }
}

/// A line of the I2C bus: open drain, without the ESP32-S3's own pull-up,
/// which would hide that the board's 3.3 V is off.
pub fn bus_line(pin: impl Pin + 'static) -> Flex<'static> {
    let mut line = Flex::new(pin);
    line.set_high();
    line.apply_output_config(
        &OutputConfig::default()
            .with_drive_mode(DriveMode::OpenDrain)
            .with_pull(Pull::None),
    );
    line.apply_input_config(&InputConfig::default().with_pull(Pull::None));
    line.set_output_enable(true);
    line.set_input_enable(true);
    line
}

/// The RTC watchdog, which resets the whole chip.
pub struct Dog(pub Rwdt);

impl module::Watchdog for Dog {
    fn start(&mut self, period: Duration) {
        self.0.enable();
        self.0.set_timeout(
            RwdtStage::Stage0,
            esp_hal::time::Duration::from_millis(period.as_millis()),
        );
        self.0.feed();
    }

    fn feed(&mut self) {
        // a probe that connects turns it off
        self.0.enable();
        self.0.feed();
    }
}

/// The chips' serial line, with the baud rate bm13xx-chain changes.
pub struct AsicUart {
    uart: Uart<'static, Async>,
    config: Config,
}

impl AsicUart {
    /// `config` is the one `uart` was made with.
    pub fn new(uart: Uart<'static, Async>, config: Config) -> Self {
        Self { uart, config }
    }
}

impl Baud for AsicUart {
    fn set_baudrate(&mut self, baudrate: u32) {
        self.config = self.config.with_baudrate(baudrate);
        if let Err(e) = self.uart.apply_config(&self.config) {
            defmt::error!("the chips' line at {=u32} baud: {}", baudrate, e);
        }
    }
}

impl ErrorType for AsicUart {
    type Error = IoError;
}

impl Read for AsicUart {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, IoError> {
        Read::read(&mut self.uart, buf).await
    }
}

impl ReadReady for AsicUart {
    fn read_ready(&mut self) -> Result<bool, IoError> {
        ReadReady::read_ready(&mut self.uart)
    }
}

impl Write for AsicUart {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, IoError> {
        Write::write(&mut self.uart, buf).await
    }

    async fn flush(&mut self) -> Result<(), IoError> {
        Write::flush(&mut self.uart).await
    }
}
