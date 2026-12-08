//! The M5IOE1 I/O expander on the internal I2C bus: its outputs switch the
//! board's rails and drive the screen's reset and backlight. Its registers are
//! pairs, little endian, a bit for each of its pins G1 to G14 (G1 bit 0).

use esp_hal::{
    Async, Blocking,
    i2c::master::{Error, I2c},
};

const ADDRESS: u8 = 0x4F;
/// 1: output.
const GPIO_MODE: u8 = 0x03;
const GPIO_OUT: u8 = 0x05;
/// 1: open drain.
const GPIO_DRV: u8 = 0x13;
/// PWM channel `n`'s pair at `PWM_DUTY + 2 n`: the duty in 12 bits, bit 15 to
/// enable it, bit 14 to invert it.
const PWM_DUTY: u8 = 0x1B;
const PWM_ENABLE: u16 = 1 << 15;
/// The frequency of every PWM channel, Hz.
const PWM_FREQUENCY: u8 = 0x25;

/// The shared 3.3 V rail: the MBUS, the TF card, the IMU, the infrared and
/// the Ethernet PHY.
pub const RAIL_3V3: u8 = 12;
/// The 5 V of the USB-C host port.
pub const USB_C_HOST_5V: u8 = 4;
/// The screen's supply switch.
pub const LCD_POWER: u8 = 10;
/// The screen's reset, active low, pulled up on the board.
pub const LCD_RESET: u8 = 11;
/// The screen's backlight: its boost converter's control input.
pub const LCD_BACKLIGHT: u8 = 9;
/// The PWM channel on G9.
pub const LCD_BACKLIGHT_PWM: u8 = 0;

pub struct Ioe<'d> {
    i2c: I2c<'d, Async>,
}

impl<'d> Ioe<'d> {
    pub fn new(i2c: I2c<'d, Async>) -> Self {
        Self { i2c }
    }

    /// The bus, for a driver on another thread to take.
    pub fn release(self) -> I2c<'d, Blocking> {
        self.i2c.into_blocking()
    }

    async fn update(&mut self, reg: u8, mask: u16, value: u16) -> Result<(), Error> {
        let mut pair = [0; 2];
        self.i2c
            .write_read_async(ADDRESS, &[reg], &mut pair)
            .await?;
        let new = (u16::from_le_bytes(pair) & !mask) | (value & mask);
        self.write(reg, new).await
    }

    async fn write(&mut self, reg: u8, value: u16) -> Result<(), Error> {
        let [low, high] = value.to_le_bytes();
        self.i2c.write_async(ADDRESS, &[reg, low, high]).await
    }

    /// Drives pin G`pin` push-pull, high or low: the level is set before the
    /// pin becomes an output.
    pub async fn output(&mut self, pin: u8, high: bool) -> Result<(), Error> {
        self.drive(pin, high, false).await
    }

    /// Drives pin G`pin` open drain: low, or released.
    pub async fn open_drain(&mut self, pin: u8, high: bool) -> Result<(), Error> {
        self.drive(pin, high, true).await
    }

    async fn drive(&mut self, pin: u8, high: bool, open_drain: bool) -> Result<(), Error> {
        let bit = 1 << (pin - 1);
        self.update(GPIO_DRV, bit, if open_drain { bit } else { 0 })
            .await?;
        self.update(GPIO_OUT, bit, if high { bit } else { 0 })
            .await?;
        self.update(GPIO_MODE, bit, bit).await
    }

    /// Sets PWM `channel` on pin G`pin`: every channel's frequency, its duty
    /// (of 4095), on or off; the pin then drives it push-pull.
    pub async fn pwm(
        &mut self,
        channel: u8,
        pin: u8,
        frequency_hz: u16,
        duty: u16,
        on: bool,
    ) -> Result<(), Error> {
        self.write(PWM_FREQUENCY, frequency_hz).await?;
        let enable = if on { PWM_ENABLE } else { 0 };
        self.write(PWM_DUTY + 2 * channel, (duty & 0x0FFF) | enable)
            .await?;
        let bit = 1 << (pin - 1);
        self.update(GPIO_MODE, bit, bit).await?;
        self.update(GPIO_DRV, bit, 0).await
    }
}
