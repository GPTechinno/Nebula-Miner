//! I2C devices several hashboards carry, and what a board's own devices are
//! built on: [`Shared`] puts a device on a chip's bus while the board reads
//! and sets it, [`Pointer`] selects a register; the regulator (a TPS53647,
//! the `tps53647` crate's model), a temperature sensor (a TMP1075) and the
//! fan controller (an EMC2302, or the one-fan EMC2301).

use std::{
    collections::BTreeMap,
    ops::{Deref, DerefMut},
    sync::{Arc, Mutex, MutexGuard},
};

use i2c_target::I2cTarget as I2cDevice;
use tps53647::model::{Straps, Tps53647};

/// A device on the bus that the board also reads and sets.
pub struct Shared<T>(Arc<Mutex<T>>);

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Shared(self.0.clone())
    }
}

impl<T> Shared<T> {
    pub fn new(device: T) -> Self {
        Shared(Arc::new(Mutex::new(device)))
    }

    pub fn lock(&self) -> MutexGuard<'_, T> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl<T: I2cDevice> I2cDevice for Shared<T> {
    fn start(&mut self, read: bool) -> bool {
        self.lock().start(read)
    }
    fn write(&mut self, byte: u8) -> bool {
        self.lock().write(byte)
    }
    fn read(&mut self, ack: bool) -> u8 {
        self.lock().read(ack)
    }
    fn stop(&mut self) {
        self.lock().stop()
    }
}

/// Selects a register with the first byte written after the address.
#[derive(Default)]
pub struct Pointer {
    /// The register selected.
    pub reg: u8,
    expect_reg: bool,
}

impl Pointer {
    /// A transaction starts, a read or a write.
    pub fn start(&mut self, read: bool) {
        self.expect_reg = !read;
    }

    /// None when the byte selected the register, else the register the byte
    /// is for.
    pub fn write(&mut self, byte: u8) -> Option<u8> {
        if self.expect_reg {
            self.reg = byte;
            self.expect_reg = false;
            None
        } else {
            Some(self.reg)
        }
    }
}

/// The boards' TPS53647: the `tps53647` crate's model, on the board's time
/// from its last power-up.
pub struct Regulator {
    device: Tps53647,
    /// The board's time at the device's power-up, ns.
    since: u64,
}

impl Regulator {
    /// A TPS53647 at `address` with `phases` phases fitted, its NVM at its
    /// factory values.
    pub fn new(address: u8, phases: u8) -> Self {
        let straps = Straps {
            address,
            phases,
            ..Straps::default()
        };
        Regulator {
            device: Tps53647::with_straps(straps),
            since: 0,
        }
    }

    /// Runs the device up to the board's time `now`, ps.
    pub fn run_to(&mut self, now: u64) {
        let elapsed = (now / 1000)
            .saturating_sub(self.since)
            .saturating_sub(self.device.now());
        self.device.advance(elapsed);
    }

    /// Its supplies removed and applied again at the board's time `now`, ps.
    pub fn power_on_reset(&mut self, now: u64) {
        self.device.power_on_reset();
        self.since = now / 1000;
    }

    /// The output voltage, V.
    pub fn vout(&self) -> f64 {
        f64::from(self.device.output_voltage())
    }
}

impl Deref for Regulator {
    type Target = Tps53647;
    fn deref(&self) -> &Tps53647 {
        &self.device
    }
}

impl DerefMut for Regulator {
    fn deref_mut(&mut self) -> &mut Tps53647 {
        &mut self.device
    }
}

impl I2cDevice for Regulator {
    fn start(&mut self, read: bool) -> bool {
        self.device.start(read)
    }
    fn write(&mut self, byte: u8) -> bool {
        self.device.write(byte)
    }
    fn read(&mut self, ack: bool) -> u8 {
        self.device.read(ack)
    }
    fn stop(&mut self) {
        self.device.stop()
    }
}

/// The TMP1075: 16-bit registers, most significant byte first.
pub struct Tmp1075 {
    pointer: Pointer,
    regs: [u16; 4],
    written: Vec<u8>,
    reading: [u8; 2],
    read_pos: usize,
    /// °C.
    pub temperature: f64,
}

impl Default for Tmp1075 {
    fn default() -> Self {
        Tmp1075 {
            pointer: Pointer::default(),
            regs: [0, 0x00ff, 0x4b00, 0x5000],
            written: Vec::new(),
            reading: [0; 2],
            read_pos: 0,
            temperature: 25.0,
        }
    }
}

impl Tmp1075 {
    fn value(&self, reg: u8) -> u16 {
        match reg {
            // 12 bits left aligned, 1/16 °C
            0x00 => ((self.temperature * 16.0).round().clamp(-2048.0, 2047.0) as i16 as u16) << 4,
            0x01..=0x03 => self.regs[usize::from(reg)],
            0x0f => 0x7500,
            _ => 0,
        }
    }
}

impl I2cDevice for Tmp1075 {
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
        let reg = self.pointer.reg;
        if self.written.len() >= 2 && (0x01..=0x03).contains(&reg) {
            self.regs[usize::from(reg)] = u16::from_be_bytes([self.written[0], self.written[1]]);
        }
        self.written.clear();
    }
}

const EMC_FAN1_SETTING: u8 = 0x30;
const EMC_FAN1_CONFIG1: u8 = 0x32;
const EMC_FAN1_TACH: u8 = 0x3e;
const EMC_FAN2_OFFSET: u8 = 0x10;
const EMC_PRODUCT_ID: u8 = 0xfd;
const EMC_MANUFACTURER_ID: u8 = 0xfe;
const EMC_REVISION: u8 = 0xff;
/// RPM = TACH_FACTOR × multiplier / count.
const EMC_TACH_FACTOR: f64 = 3_932_160.0;
/// The tach count of a stopped fan.
const EMC_STALLED: u16 = 0x1fff;

/// The EMC2302 in direct setting mode: each fan's drive as written, its
/// tach count from the fan's speed. With its product ID set to 0x37, the
/// one-fan EMC2301.
pub struct Emc2302 {
    pointer: Pointer,
    regs: BTreeMap<u8, u8>,
    /// The host wrote something since power-up (its watchdog then stays
    /// quiet).
    pub written: bool,
    /// Each fan's speed, RPM.
    pub rpm: [f64; 2],
    pub product_id: u8,
}

impl Default for Emc2302 {
    fn default() -> Self {
        let mut regs = BTreeMap::new();
        for offset in [0, EMC_FAN2_OFFSET] {
            regs.insert(EMC_FAN1_SETTING + offset, 0x00);
            regs.insert(EMC_FAN1_CONFIG1 + offset, 0x2b);
        }
        Emc2302 {
            pointer: Pointer::default(),
            regs,
            written: false,
            rpm: [0.0; 2],
            product_id: 0x36,
        }
    }
}

impl Emc2302 {
    /// Fan `fan`'s drive, 0 to 1 (the watchdog's full drive left to the
    /// board).
    pub fn drive(&self, fan: usize) -> f64 {
        let offset = if fan == 0 { 0 } else { EMC_FAN2_OFFSET };
        f64::from(self.regs[&(EMC_FAN1_SETTING + offset)]) / 255.0
    }

    fn tach(&self, fan: usize) -> u16 {
        let offset = if fan == 0 { 0 } else { EMC_FAN2_OFFSET };
        let range = (self.regs[&(EMC_FAN1_CONFIG1 + offset)] >> 5) & 0x03;
        let multiplier = f64::from(1u8 << range);
        let rpm = self.rpm[fan];
        if rpm < 100.0 {
            return EMC_STALLED;
        }
        ((EMC_TACH_FACTOR * multiplier / rpm).round() as u16).min(EMC_STALLED)
    }

    fn value(&self, reg: u8) -> u8 {
        match reg {
            EMC_PRODUCT_ID => self.product_id,
            EMC_MANUFACTURER_ID => 0x5d,
            EMC_REVISION => 0x80,
            r if r == EMC_FAN1_TACH || r == EMC_FAN1_TACH + EMC_FAN2_OFFSET => {
                (self.tach(usize::from(r != EMC_FAN1_TACH)) >> 5) as u8
            }
            r if r == EMC_FAN1_TACH + 1 || r == EMC_FAN1_TACH + 1 + EMC_FAN2_OFFSET => {
                ((self.tach(usize::from(r != EMC_FAN1_TACH + 1)) & 0x1f) << 3) as u8
            }
            _ => self.regs.get(&reg).copied().unwrap_or(0),
        }
    }
}

impl I2cDevice for Emc2302 {
    fn start(&mut self, read: bool) -> bool {
        self.pointer.start(read);
        true
    }

    fn write(&mut self, byte: u8) -> bool {
        if let Some(reg) = self.pointer.write(byte) {
            self.regs.insert(reg, byte);
            self.written = true;
            // auto-increment
            self.pointer.reg = reg.wrapping_add(1);
        }
        true
    }

    fn read(&mut self, _ack: bool) -> u8 {
        let reg = self.pointer.reg;
        self.pointer.reg = reg.wrapping_add(1);
        self.value(reg)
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
    fn tmp1075_reads_its_temperature_and_keeps_its_limits() {
        let mut t = Tmp1075 {
            temperature: 42.5,
            ..Default::default()
        };
        let raw = i16::from_be_bytes(write_read(&mut t, &[0x00], 2).try_into().unwrap());
        assert_eq!(raw >> 4, 42 * 16 + 8);
        write(&mut t, &[0x03, 0x55, 0x00]);
        assert_eq!(write_read(&mut t, &[0x03], 2), [0x55, 0x00]);
        assert_eq!(write_read(&mut t, &[0x0f], 2), [0x75, 0x00]);
    }

    #[test]
    fn emc2302_drive_and_tach() {
        let mut e = Emc2302::default();
        write(&mut e, &[EMC_FAN1_CONFIG1, 0x0b]);
        write(&mut e, &[EMC_FAN1_SETTING, 128]);
        assert!((e.drive(0) - 128.0 / 255.0).abs() < 1e-9);
        e.rpm[0] = 3000.0;
        let t = write_read(&mut e, &[EMC_FAN1_TACH], 1)[0];
        let l = write_read(&mut e, &[EMC_FAN1_TACH + 1], 1)[0];
        let count = (u32::from(t) << 5) | u32::from(l >> 3);
        assert!(
            (3_932_160 / count).abs_diff(3000) <= 3,
            "within the count's resolution"
        );
    }
}
