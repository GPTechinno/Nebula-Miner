//! The M5IOE1 I/O expander on the CoreP4X's internal I2C bus, at 0x4F.
//!
//! The first byte written after a START addresses a register; the bytes
//! written next go to it and the registers after it, and reads go from it
//! on, a register a byte. Its registers are pairs, little endian, a bit for
//! each of its pins G1 to G14 (G1 bit 0): 0x03 the pins' mode (1 output),
//! 0x05 their output levels, 0x07 their input levels (read only: an output
//! reads its own level, an input what the board drives on it), 0x13 open
//! drain (1); PWM channel `n` at 0x1B + 2 `n` (its duty in bits 11:0, of
//! 4095; bit 14 inverts it, bit 15 enables it), every channel's frequency
//! at 0x25 (Hz); the others keep what is written.

use std::sync::{Arc, Mutex};

use esp32p4_rax::devices::i2c::I2cDevice;

pub const ADDRESS: u8 = 0x4F;
const MODE: u8 = 0x03;
const OUTPUT: u8 = 0x05;
const INPUT: u8 = 0x07;
const PWM_DUTY: u8 = 0x1B;
const PWM_FREQUENCY: u8 = 0x25;
const PWM_ENABLE: u16 = 1 << 15;
const PWM_INVERT: u16 = 1 << 14;
/// A PWM channel's duty when its output is always high.
pub const PWM_FULL: u16 = 0x0FFF;
/// G1 to G14.
const PINS: u16 = (1 << 14) - 1;

/// A PWM channel's settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pwm {
    pub enabled: bool,
    /// Its duty, of [`PWM_FULL`].
    pub duty: u16,
    pub inverted: bool,
    /// Every channel's frequency, Hz.
    pub frequency: u16,
}

impl Pwm {
    /// The share of each period its output is high, of [`PWM_FULL`].
    pub fn high(&self) -> u16 {
        if self.inverted {
            PWM_FULL - self.duty
        } else {
            self.duty
        }
    }
}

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
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether pin G`pin` (1 to 14) is an output driven high.
    pub fn driven_high(&self, pin: u8) -> bool {
        let s = self.state();
        s.pair(MODE) & s.pair(OUTPUT) & (1 << (pin - 1)) != 0
    }

    /// Whether pin G`pin` (1 to 14) is an output driven low, push-pull or
    /// open drain.
    pub fn driven_low(&self, pin: u8) -> bool {
        let s = self.state();
        s.pair(MODE) & !s.pair(OUTPUT) & (1 << (pin - 1)) != 0
    }

    /// Whether pin G`pin` (1 to 14) is an output.
    pub fn is_output(&self, pin: u8) -> bool {
        self.state().pair(MODE) & (1 << (pin - 1)) != 0
    }

    /// PWM channel `channel`'s settings.
    pub fn pwm(&self, channel: u8) -> Pwm {
        let s = self.state();
        let duty = s.pair(PWM_DUTY + 2 * channel);
        Pwm {
            enabled: duty & PWM_ENABLE != 0,
            duty: duty & PWM_FULL,
            inverted: duty & PWM_INVERT != 0,
            frequency: s.pair(PWM_FREQUENCY),
        }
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
    fn an_open_drain_output_drives_low_or_lets_go() {
        let mut dev = M5ioe1::new();
        let pins = dev.pins();
        assert!(!pins.driven_low(11) && !pins.is_output(11));
        // G11 open drain, low, an output
        write(&mut dev, &[0x13, 0x00, 0x04]);
        write(&mut dev, &[OUTPUT, 0x00, 0x00]);
        write(&mut dev, &[MODE, 0x00, 0x04]);
        assert!(pins.driven_low(11));
        // released
        write(&mut dev, &[OUTPUT, 0x00, 0x04]);
        assert!(!pins.driven_low(11) && pins.is_output(11));
    }

    #[test]
    fn a_pwm_channel_has_its_duty_frequency_and_enable() {
        let mut dev = M5ioe1::new();
        let pins = dev.pins();
        assert_eq!(pins.pwm(0), Pwm::default());
        // 50 kHz; channel 0 at its full duty, enabled; channel 1 a quarter, inverted
        write(&mut dev, &[PWM_FREQUENCY, 0x50, 0xC3]);
        write(&mut dev, &[PWM_DUTY, 0xFF, 0x8F]);
        write(&mut dev, &[PWM_DUTY + 2, 0x00, 0x44]);
        let p = pins.pwm(0);
        assert!(p.enabled && !p.inverted);
        assert_eq!((p.duty, p.frequency, p.high()), (4095, 50_000, 4095));
        let p = pins.pwm(1);
        assert!(!p.enabled && p.inverted);
        assert_eq!((p.duty, p.high()), (0x400, 4095 - 0x400));
    }

    #[test]
    fn the_other_registers_keep_what_is_written() {
        let mut dev = M5ioe1::new();
        write(&mut dev, &[0x13, 0x34, 0x12]);
        assert_eq!(read_pair(&mut dev, 0x13), 0x1234);
    }
}
