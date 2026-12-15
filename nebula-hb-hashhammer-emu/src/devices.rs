//! The HashHammer's own I2C devices: the I/O expander (a TCA9535) and
//! [`Gated`], the board's bus switches, which let the module reach a device
//! only while the board is powered, its bus handed to the module and the board
//! selected.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use rp2040_rax::devices::i2c::I2cDevice;

/// A device behind the board's bus switches.
pub struct Gated<D> {
    device: D,
    open: Arc<AtomicBool>,
}

impl<D> Gated<D> {
    pub fn new(device: D, open: Arc<AtomicBool>) -> Self {
        Self { device, open }
    }
}

impl<D: I2cDevice> I2cDevice for Gated<D> {
    fn start(&mut self, read: bool) -> bool {
        self.open.load(Ordering::Relaxed) && self.device.start(read)
    }
    fn write(&mut self, byte: u8) -> bool {
        self.open.load(Ordering::Relaxed) && self.device.write(byte)
    }
    fn read(&mut self, ack: bool) -> u8 {
        if self.open.load(Ordering::Relaxed) {
            self.device.read(ack)
        } else {
            0xff
        }
    }
    fn stop(&mut self) {
        self.device.stop()
    }
}

/// The TCA9535: two 8-bit ports as 16 bits (port 1 high), a register
/// pointer that alternates within its pair, no pull-ups.
pub struct Tca9535 {
    pointer: u8,
    expect_pointer: bool,
    output: u16,
    polarity: u16,
    /// A set bit is an input.
    config: u16,
    /// The levels the board puts on the input pins.
    pub inputs: u16,
}

impl Default for Tca9535 {
    fn default() -> Self {
        Self {
            pointer: 0,
            expect_pointer: false,
            output: 0xffff,
            polarity: 0,
            config: 0xffff,
            inputs: 0,
        }
    }
}

impl Tca9535 {
    /// Back to its power-on state, the board's side kept.
    pub fn reset(&mut self) {
        *self = Self {
            inputs: self.inputs,
            ..Self::default()
        };
    }

    /// The pins it drives.
    pub fn driven(&self) -> u16 {
        !self.config
    }

    /// The level of each pin: an output's latch, an input's from the board.
    pub fn levels(&self) -> u16 {
        (self.output & !self.config) | (self.inputs & self.config)
    }

    fn register(&mut self, reg: u8) -> &mut u16 {
        match reg & 0x06 {
            0x02 => &mut self.output,
            0x04 => &mut self.polarity,
            _ => &mut self.config,
        }
    }

    fn value(&self, reg: u8) -> u8 {
        let word = match reg & 0x06 {
            0x00 => self.levels() ^ self.polarity,
            0x02 => self.output,
            0x04 => self.polarity,
            _ => self.config,
        };
        word.to_le_bytes()[usize::from(reg & 1)]
    }
}

impl I2cDevice for Tca9535 {
    fn start(&mut self, read: bool) -> bool {
        self.expect_pointer = !read;
        true
    }

    fn write(&mut self, byte: u8) -> bool {
        if self.expect_pointer {
            self.pointer = byte & 0x07;
            self.expect_pointer = false;
        } else if self.pointer & 0x06 != 0 {
            let shift = 8 * (self.pointer & 1);
            let reg = self.register(self.pointer);
            *reg = (*reg & !(0xff << shift)) | (u16::from(byte) << shift);
            self.pointer ^= 1;
        }
        true
    }

    fn read(&mut self, _ack: bool) -> u8 {
        let v = self.value(self.pointer);
        self.pointer ^= 1;
        v
    }
}
