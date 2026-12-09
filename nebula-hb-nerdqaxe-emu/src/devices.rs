//! [`Supplied`]: a device on the board's bus that answers only while it has
//! its supply, as the regulator, whose 5 V comes from the board's 12 V.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use rp2040_rax::devices::i2c::I2cDevice;

/// A device that answers while `supply` holds.
pub struct Supplied<D> {
    device: D,
    supply: Arc<AtomicBool>,
}

impl<D> Supplied<D> {
    pub fn new(device: D, supply: Arc<AtomicBool>) -> Self {
        Self { device, supply }
    }

    fn on(&self) -> bool {
        self.supply.load(Ordering::Relaxed)
    }
}

impl<D: I2cDevice> I2cDevice for Supplied<D> {
    fn start(&mut self, read: bool) -> bool {
        self.on() && self.device.start(read)
    }
    fn write(&mut self, byte: u8) -> bool {
        self.on() && self.device.write(byte)
    }
    fn read(&mut self, ack: bool) -> u8 {
        if self.on() {
            self.device.read(ack)
        } else {
            0xff
        }
    }
    fn stop(&mut self) {
        self.device.stop()
    }
}
