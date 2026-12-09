//! The HashHammer's own I2C devices: the I/O expander (a TCA9535), the
//! ADS1115 that reads the dies' diodes, and [`Gated`], the board's bus
//! switches, which let the module reach a device only while the board is
//! powered, its bus handed to the module and the board selected.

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

/// The ADS1115: a single-shot conversion of the input the board sets, done
/// as soon as it starts, at the full-scale range of its configuration.
pub struct Ads1115 {
    pointer: u8,
    expect_pointer: bool,
    written: Vec<u8>,
    reading: [u8; 2],
    read_pos: usize,
    config: u16,
    thresholds: [u16; 2],
    conversion: i16,
    /// AIN0 − AIN1, V.
    pub input: f64,
}

impl Default for Ads1115 {
    fn default() -> Self {
        Self {
            pointer: 0,
            expect_pointer: false,
            written: Vec::new(),
            reading: [0; 2],
            read_pos: 0,
            config: 0x8583,
            thresholds: [0x8000, 0x7fff],
            conversion: 0,
            input: 0.0,
        }
    }
}

impl Ads1115 {
    /// The full-scale range of the PGA setting, V.
    fn full_scale(&self) -> f64 {
        match (self.config >> 9) & 0x7 {
            0 => 6.144,
            1 => 4.096,
            2 => 2.048,
            3 => 1.024,
            4 => 0.512,
            _ => 0.256,
        }
    }

    fn value(&self, reg: u8) -> u16 {
        match reg & 0x03 {
            0 => self.conversion as u16,
            1 => self.config,
            r => self.thresholds[usize::from(r - 2)],
        }
    }
}

impl I2cDevice for Ads1115 {
    fn start(&mut self, read: bool) -> bool {
        self.expect_pointer = !read;
        self.written.clear();
        if read {
            self.reading = self.value(self.pointer).to_be_bytes();
            self.read_pos = 0;
        }
        true
    }

    fn write(&mut self, byte: u8) -> bool {
        if self.expect_pointer {
            self.pointer = byte & 0x03;
            self.expect_pointer = false;
        } else {
            self.written.push(byte);
        }
        true
    }

    fn read(&mut self, _ack: bool) -> u8 {
        let b = self.reading.get(self.read_pos).copied().unwrap_or(0xff);
        self.read_pos += 1;
        b
    }

    fn stop(&mut self) {
        if self.written.len() < 2 {
            return;
        }
        let value = u16::from_be_bytes([self.written[0], self.written[1]]);
        match self.pointer {
            1 => {
                self.config = value;
                // OS set: one conversion, done at once, OS reading 1 again
                if value & 0x8000 != 0 {
                    let counts = self.input / self.full_scale() * 32768.0;
                    self.conversion = counts.round().clamp(-32768.0, 32767.0) as i16;
                }
                self.config |= 0x8000;
            }
            p @ 2..=3 => self.thresholds[usize::from(p - 2)] = value,
            _ => {}
        }
        self.written.clear();
    }
}
