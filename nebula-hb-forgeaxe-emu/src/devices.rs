//! The Forge Axe's own I2C devices: the temperature sensors (two TMP102), the
//! supervisor (an SLG46826) and the boards' EEPROMs; its TMP464 is its
//! crate's model, its regulator and fan controller, and [`Shared`], which
//! puts a device on the bus while the board reads and sets it, are the common
//! crate's.
//!
//! [`Shared`]: nebula_emu_common::devices::Shared

use nebula_emu_common::devices::Pointer;
use rp2350_rax::devices::i2c::I2cDevice;

/// The TMP102: 16-bit registers, most significant byte first.
pub struct Tmp102 {
    pointer: Pointer,
    regs: [u16; 4],
    written: Vec<u8>,
    reading: [u8; 2],
    read_pos: usize,
    /// °C.
    pub temperature: f64,
}

impl Default for Tmp102 {
    fn default() -> Self {
        Tmp102 {
            pointer: Pointer::default(),
            regs: [0, 0x60a0, 0x4b00, 0x5000],
            written: Vec::new(),
            reading: [0; 2],
            read_pos: 0,
            temperature: 25.0,
        }
    }
}

impl Tmp102 {
    fn value(&self, reg: u8) -> u16 {
        match reg & 0x03 {
            // 12 bits left aligned, 1/16 °C
            0x00 => ((self.temperature * 16.0).round().clamp(-2048.0, 2047.0) as i16 as u16) << 4,
            r => self.regs[usize::from(r)],
        }
    }
}

impl I2cDevice for Tmp102 {
    fn start(&mut self, read: bool) -> bool {
        self.pointer.start(read);
        self.written.clear();
        if read {
            self.reading = self.value(self.pointer.reg).to_be_bytes();
            self.read_pos = 0;
        }
        true
    }

    fn write(&mut self, byte: u8) -> bool {
        if self.pointer.write(byte).is_some() {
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
        let reg = self.pointer.reg & 0x03;
        if self.written.len() >= 2 && reg != 0 {
            self.regs[usize::from(reg)] = u16::from_be_bytes([self.written[0], self.written[1]]);
        }
        self.written.clear();
    }
}

/// A 2-kbit EEPROM: one byte of word address, sequential reads and writes
/// wrapping at 256.
pub struct Eeprom {
    data: [u8; 256],
    addr: u8,
    expect_addr: bool,
}

impl Eeprom {
    pub fn new(data: [u8; 256]) -> Self {
        Eeprom {
            data,
            addr: 0,
            expect_addr: false,
        }
    }

    pub fn data(&self) -> &[u8; 256] {
        &self.data
    }
}

impl I2cDevice for Eeprom {
    fn start(&mut self, read: bool) -> bool {
        self.expect_addr = !read;
        true
    }

    fn write(&mut self, byte: u8) -> bool {
        if self.expect_addr {
            self.addr = byte;
            self.expect_addr = false;
        } else {
            self.data[usize::from(self.addr)] = byte;
            self.addr = self.addr.wrapping_add(1);
        }
        true
    }

    fn read(&mut self, _ack: bool) -> u8 {
        let b = self.data[usize::from(self.addr)];
        self.addr = self.addr.wrapping_add(1);
        b
    }
}

/// CRC-16/IBM-3740: polynomial 0x1021, initial value 0xFFFF, not reflected.
pub fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0xffffu16;
    for &b in data {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// A board's record: `"Br"`, the layout's hash, the board's type and
/// version (ASCII, NUL padded), its data erased, the CRC.
pub fn forge_record(hw_type: &str, hw_version: &str) -> [u8; 256] {
    let mut rec = [0xff; 256];
    rec[..2].copy_from_slice(b"Br");
    rec[2..10].copy_from_slice(&[0xa9, 0x8a, 0xec, 0x0f, 0x86, 0x45, 0x89, 0x51]);
    rec[10..30].fill(0);
    rec[10..10 + hw_type.len()].copy_from_slice(hw_type.as_bytes());
    rec[14..14 + hw_version.len()].copy_from_slice(hw_version.as_bytes());
    let crc = crc16(&rec[..254]);
    rec[254..].copy_from_slice(&crc.to_le_bytes());
    rec
}

/// The SLG46826's register 0x7A, a virtual input the host pulses: the
/// supervisor counts its rising edges; the board decides what a silence
/// does.
pub struct Slg46826 {
    pointer: Pointer,
    regs: [u8; 256],
    /// Rising edges of the virtual input since the board last took them.
    pub edges: u32,
}

const SLG_VIRTUAL_INPUT: u8 = 0x7a;

impl Default for Slg46826 {
    fn default() -> Self {
        Slg46826 {
            pointer: Pointer::default(),
            regs: [0; 256],
            edges: 0,
        }
    }
}

impl I2cDevice for Slg46826 {
    fn start(&mut self, read: bool) -> bool {
        self.pointer.start(read);
        true
    }

    fn write(&mut self, byte: u8) -> bool {
        if let Some(reg) = self.pointer.write(byte) {
            if reg == SLG_VIRTUAL_INPUT && self.regs[usize::from(reg)] & 1 == 0 && byte & 1 != 0 {
                self.edges += 1;
            }
            self.regs[usize::from(reg)] = byte;
            self.pointer.reg = reg.wrapping_add(1);
        }
        true
    }

    fn read(&mut self, _ack: bool) -> u8 {
        let reg = self.pointer.reg;
        self.pointer.reg = reg.wrapping_add(1);
        self.regs[usize::from(reg)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dev: &mut impl I2cDevice, bytes: &[u8]) {
        dev.start(false);
        for &b in bytes {
            dev.write(b);
        }
        dev.stop();
    }

    fn write_read(dev: &mut impl I2cDevice, bytes: &[u8], n: usize) -> Vec<u8> {
        dev.start(false);
        for &b in bytes {
            dev.write(b);
        }
        dev.start(true);
        let out = (0..n).map(|i| dev.read(i + 1 < n)).collect();
        dev.stop();
        out
    }

    #[test]
    fn eeprom_holds_a_valid_record() {
        let mut e = Eeprom::new(forge_record("HB", "FAHB0001"));
        let r = write_read(&mut e, &[0x00], 256);
        assert_eq!(&r[..2], b"Br");
        assert_eq!(&r[10..12], b"HB");
        assert_eq!(&r[14..22], b"FAHB0001");
        assert_eq!(crc16(&r[..254]), u16::from_le_bytes([r[254], r[255]]));
        assert_eq!(crc16(b"123456789"), 0x29b1);
    }

    #[test]
    fn slg46826_counts_rising_edges() {
        let mut s = Slg46826::default();
        for _ in 0..3 {
            write(&mut s, &[SLG_VIRTUAL_INPUT, 0]);
            write(&mut s, &[SLG_VIRTUAL_INPUT, 1]);
            write(&mut s, &[SLG_VIRTUAL_INPUT, 0]);
        }
        assert_eq!(s.edges, 3);
    }
}
