//! The M5IOE1 I/O expander on the CoreP4X's internal I2C bus, at 0x4F.
//!
//! The first byte written after a START addresses a register; the bytes
//! written next go to it and the registers after it, and reads go from it
//! on, a register a byte. Its registers are pairs, little endian, a bit for
//! each of its pins G1 to G14 (G1 bit 0): 0x03 the pins' mode (1 output),
//! 0x05 their output levels, 0x07 their input levels (read only: an output
//! reads its own level, an input what the board drives on it), 0x13 open
//! drain (1); the others keep what is written.

use std::sync::{Arc, Mutex};

use esp32p4_rax::devices::i2c::I2cDevice;

pub const ADDRESS: u8 = 0x4F;
const MODE: u8 = 0x03;
const OUTPUT: u8 = 0x05;
const INPUT: u8 = 0x07;
/// G1 to G14.
const PINS: u16 = (1 << 14) - 1;

struct State {
    regs: [u8; 256],
    /// The levels the board drives on the inputs.
    inputs: u16,
}

impl State {
    fn pair(&self, reg: u8) -> u16 {
        let r = usize::from(reg);
        u16::from_le_bytes([self.regs[r], self.regs[r + 1]])
    }

    /// The level of each pin.
    fn levels(&self) -> u16 {
        let mode = self.pair(MODE);
        ((self.pair(OUTPUT) & mode) | (self.inputs & !mode)) & PINS
    }

    fn read(&self, reg: u8) -> u8 {
        match reg {
            INPUT => self.levels() as u8,
            r if r == INPUT + 1 => (self.levels() >> 8) as u8,
            r => self.regs[usize::from(r)],
        }
    }

    fn write(&mut self, reg: u8, byte: u8) {
        if reg != INPUT && reg != INPUT + 1 {
            self.regs[usize::from(reg)] = byte;
        }
    }
}

/// The expander's pins, as the board sees them.
#[derive(Clone)]
pub struct Pins(Arc<Mutex<State>>);

impl Pins {
    /// Whether pin G`pin` (1 to 14) is an output driven high.
    pub fn driven_high(&self, pin: u8) -> bool {
        let s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let bit = 1 << (pin - 1);
        s.pair(MODE) & s.pair(OUTPUT) & bit != 0
    }
}

/// The expander on the bus.
pub struct M5ioe1 {
    state: Arc<Mutex<State>>,
    pointer: u8,
    /// The next byte written addresses a register.
    first: bool,
}

impl M5ioe1 {
    /// The expander at power-up: every pin an input, every register zero.
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                regs: [0; 256],
                inputs: 0,
            })),
            pointer: 0,
            first: false,
        }
    }

    /// Its pins, shared with the device.
    pub fn pins(&self) -> Pins {
        Pins(self.state.clone())
    }
}

impl I2cDevice for M5ioe1 {
    fn start(&mut self, read: bool) -> bool {
        self.first = !read;
        true
    }

    fn write(&mut self, byte: u8) -> bool {
        if self.first {
            self.first = false;
            self.pointer = byte;
        } else {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.write(self.pointer, byte);
            self.pointer = self.pointer.wrapping_add(1);
        }
        true
    }

    fn read(&mut self, _ack: bool) -> u8 {
        let byte = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .read(self.pointer);
        self.pointer = self.pointer.wrapping_add(1);
        byte
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dev: &mut M5ioe1, bytes: &[u8]) {
        assert!(dev.start(false));
        for &b in bytes {
            assert!(dev.write(b));
        }
        dev.stop();
    }

    fn read_pair(dev: &mut M5ioe1, reg: u8) -> u16 {
        dev.start(false);
        dev.write(reg);
        dev.start(true);
        let low = dev.read(true);
        let high = dev.read(false);
        dev.stop();
        u16::from_le_bytes([low, high])
    }

    #[test]
    fn a_pin_made_a_high_output_drives_its_rail() {
        let mut dev = M5ioe1::new();
        let pins = dev.pins();
        // G12 high, then an output
        write(&mut dev, &[OUTPUT, 0x00, 0x08]);
        assert!(!pins.driven_high(12));
        write(&mut dev, &[MODE, 0x00, 0x08]);
        assert!(pins.driven_high(12));
        assert!(!pins.driven_high(4));
        assert_eq!(read_pair(&mut dev, MODE), 0x0800);
    }

    #[test]
    fn an_output_reads_its_own_level_an_input_the_boards() {
        let mut dev = M5ioe1::new();
        dev.state.lock().unwrap().inputs = 0b10;
        // G1 an output driven high, G2 an input the board holds high
        write(&mut dev, &[OUTPUT, 0x03, 0x00]);
        write(&mut dev, &[MODE, 0x01, 0x00]);
        assert_eq!(read_pair(&mut dev, INPUT), 0b11);
        // the input levels are read only
        write(&mut dev, &[INPUT, 0xFF, 0xFF]);
        assert_eq!(read_pair(&mut dev, INPUT), 0b11);
    }

    #[test]
    fn the_other_registers_keep_what_is_written() {
        let mut dev = M5ioe1::new();
        write(&mut dev, &[0x13, 0x34, 0x12]);
        assert_eq!(read_pair(&mut dev, 0x13), 0x1234);
    }
}
