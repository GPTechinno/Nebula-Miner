//! The M5IOE1 I/O expander on the internal I2C bus: its outputs switch the
//! board's rails. Its registers are pairs, little endian, a bit for each of
//! its pins G1 to G14 (G1 bit 0).

use esp_hal::{
    Async,
    i2c::master::{Error, I2c},
};

const ADDRESS: u8 = 0x4F;
/// 1: output.
const GPIO_MODE: u8 = 0x03;
const GPIO_OUT: u8 = 0x05;
/// 1: open drain.
const GPIO_DRV: u8 = 0x13;

/// The shared 3.3 V rail: the MBUS, the TF card, the IMU, the infrared and
/// the Ethernet PHY.
pub const RAIL_3V3: u8 = 12;
/// The 5 V of the USB-C host port.
pub const USB_C_HOST_5V: u8 = 4;

pub struct Ioe<'d> {
    i2c: I2c<'d, Async>,
}

impl<'d> Ioe<'d> {
    pub fn new(i2c: I2c<'d, Async>) -> Self {
        Self { i2c }
    }

    async fn update(&mut self, reg: u8, mask: u16, value: u16) -> Result<(), Error> {
        let mut pair = [0; 2];
        self.i2c
            .write_read_async(ADDRESS, &[reg], &mut pair)
            .await?;
        let new = (u16::from_le_bytes(pair) & !mask) | (value & mask);
        let [low, high] = new.to_le_bytes();
        self.i2c.write_async(ADDRESS, &[reg, low, high]).await
    }

    /// Drives pin G`pin` push-pull, high or low: the level is set before the
    /// pin becomes an output.
    pub async fn output(&mut self, pin: u8, high: bool) -> Result<(), Error> {
        let bit = 1 << (pin - 1);
        self.update(GPIO_DRV, bit, 0).await?;
        self.update(GPIO_OUT, bit, if high { bit } else { 0 })
            .await?;
        self.update(GPIO_MODE, bit, bit).await
    }
}
