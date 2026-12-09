//! The Forge Axe's I2C devices: the chips' regulator (a TPS53647), the
//! temperature sensors (two TMP102 and a TMP464), the fan controller (an
//! EMC2302), the supervisor (an SLG46826) and the boards' EEPROMs.
//!
//! [`Shared`] puts one on the RP2350's bus, or an RP2040's, while the board
//! reads and sets it.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard},
};

use rp2350_rax::devices::i2c::I2cDevice;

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

/// The same device on an RP2040's bus.
impl<T: I2cDevice> rp2040_rax::devices::i2c::I2cDevice for Shared<T> {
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
struct Pointer {
    reg: u8,
    expect_reg: bool,
}

impl Pointer {
    fn start(&mut self, read: bool) {
        self.expect_reg = !read;
    }

    /// None when the byte selected the register, else the register the byte
    /// is for.
    fn write(&mut self, byte: u8) -> Option<u8> {
        if self.expect_reg {
            self.reg = byte;
            self.expect_reg = false;
            None
        } else {
            Some(self.reg)
        }
    }
}

/// Encodes `value` in PMBus LINEAR11 (5-bit exponent, 11-bit mantissa).
pub fn linear11(value: f64) -> u16 {
    let mut exp: i32 = -16;
    while exp < 15 && (value / 2f64.powi(exp)).abs() > 1023.0 {
        exp += 1;
    }
    let mantissa = (value / 2f64.powi(exp)).round() as i32;
    (((exp & 0x1f) as u16) << 11) | ((mantissa & 0x7ff) as u16)
}

const OPERATION: u8 = 0x01;
const ON_OFF_CONFIG: u8 = 0x02;
const CLEAR_FAULTS: u8 = 0x03;
const VOUT_MODE: u8 = 0x20;
const VOUT_COMMAND: u8 = 0x21;
const VOUT_MAX: u8 = 0x24;
const STATUS_BYTE: u8 = 0x78;
const STATUS_WORD: u8 = 0x79;
const READ_VIN: u8 = 0x88;
const READ_IIN: u8 = 0x89;
const READ_VOUT: u8 = 0x8b;
const READ_IOUT: u8 = 0x8c;
const READ_TEMPERATURE_1: u8 = 0x8d;
const READ_POUT: u8 = 0x96;
const READ_PIN: u8 = 0x97;
const PHASE_COUNT: u8 = 0xe4;
const DEVICE_CODE: u8 = 0xfc;

/// VID mode, the VR12.0 table.
const VOUT_MODE_VR12_0: u8 = 0x21;
/// ON_OFF_CONFIG: OPERATION's ON bit takes part, the ENABLE pin takes part.
const ON_OFF_CMD: u8 = 1 << 3;
const ON_OFF_CP: u8 = 1 << 2;
/// STATUS_WORD's OFF and POWER_GOOD# bits.
const STATUS_OFF: u16 = 1 << 6;
const STATUS_POWER_GOOD_NEG: u16 = 1 << 11;
/// The phases the CSP pins leave: six; a count above is refused.
const PHASES_FITTED: u8 = 6;
/// The regulator's efficiency, for READ_PIN and READ_IIN.
const EFFICIENCY: f64 = 0.9;

/// The millivolts of a VR12.0 VID code (0 is off).
pub fn vr12_0_mv(vid: u8) -> u16 {
    if vid == 0 {
        0
    } else {
        250 + (u16::from(vid) - 1) * 5
    }
}

/// The TPS53647 in VR12.0 VID mode: PMBus commands kept as written, its
/// output on when its ENABLE pin and OPERATION say so (as ON_OFF_CONFIG
/// asks), the measurements from the board.
pub struct Tps53647 {
    store: BTreeMap<u8, Vec<u8>>,
    cmd: Option<u8>,
    data: Vec<u8>,
    reading: Option<(Vec<u8>, usize)>,
    /// The ENABLE pin.
    pub enabled: bool,
    /// The supervisor lets the output on.
    pub allowed: bool,
    /// Input voltage, V; output current, A; temperature, °C.
    pub vin: f64,
    pub iout: f64,
    pub temperature: f64,
}

impl Default for Tps53647 {
    fn default() -> Self {
        let mut store = BTreeMap::new();
        store.insert(VOUT_MODE, vec![VOUT_MODE_VR12_0]);
        store.insert(OPERATION, vec![0x00]);
        // the ENABLE pin alone
        store.insert(ON_OFF_CONFIG, vec![0x17]);
        // VBOOT
        store.insert(VOUT_COMMAND, vec![0x97, 0x00]);
        store.insert(VOUT_MAX, vec![0xff, 0x00]);
        store.insert(PHASE_COUNT, vec![0x05]);
        store.insert(DEVICE_CODE, vec![0xf0, 0x01]);
        Tps53647 {
            store,
            cmd: None,
            data: Vec::new(),
            reading: None,
            enabled: false,
            allowed: true,
            vin: 12.0,
            iout: 0.0,
            temperature: 30.0,
        }
    }
}

impl Tps53647 {
    /// The value command `cmd` holds before any write, as the board's
    /// regulator was programmed.
    pub fn preset(&mut self, cmd: u8, value: &[u8]) {
        self.store.insert(cmd, value.to_vec());
    }

    fn byte(&self, cmd: u8) -> u8 {
        self.store
            .get(&cmd)
            .and_then(|v| v.first().copied())
            .unwrap_or(0)
    }

    /// The output is on.
    pub fn output_on(&self) -> bool {
        let config = self.byte(ON_OFF_CONFIG);
        let pin = config & ON_OFF_CP == 0 || self.enabled;
        let command = config & ON_OFF_CMD == 0 || self.byte(OPERATION) & 0x80 != 0;
        self.allowed && pin && command
    }

    /// The output's VID code, below VOUT_MAX (0 when off).
    fn vid(&self) -> u8 {
        if !self.output_on() {
            return 0;
        }
        self.byte(VOUT_COMMAND).min(self.byte(VOUT_MAX))
    }

    /// The output voltage, V (0 when off).
    pub fn vout(&self) -> f64 {
        f64::from(vr12_0_mv(self.vid())) / 1000.0
    }

    /// The phases set.
    pub fn phases(&self) -> u8 {
        self.byte(PHASE_COUNT) + 1
    }

    fn response(&self, cmd: u8) -> Vec<u8> {
        let word = |v: u16| v.to_le_bytes().to_vec();
        let on = self.output_on();
        let iout = if on { self.iout } else { 0.0 };
        let pout = self.vout() * iout;
        match cmd {
            READ_VIN => word(linear11(self.vin)),
            READ_IIN => word(linear11(pout / EFFICIENCY / self.vin.max(1.0))),
            READ_IOUT => word(linear11(iout)),
            READ_TEMPERATURE_1 => word(linear11(self.temperature)),
            READ_POUT => word(linear11(pout)),
            READ_PIN => word(linear11(pout / EFFICIENCY)),
            READ_VOUT => word(u16::from(self.vid())),
            STATUS_BYTE => vec![if on { 0 } else { STATUS_OFF as u8 }],
            STATUS_WORD => word(if on {
                0
            } else {
                STATUS_OFF | STATUS_POWER_GOOD_NEG
            }),
            _ => self.store.get(&cmd).cloned().unwrap_or_else(|| vec![0, 0]),
        }
    }
}

impl I2cDevice for Tps53647 {
    fn start(&mut self, read: bool) -> bool {
        if read {
            let resp = self.cmd.map(|c| self.response(c)).unwrap_or_default();
            self.reading = Some((resp, 0));
        } else {
            self.cmd = None;
            self.data.clear();
            self.reading = None;
        }
        true
    }

    fn write(&mut self, byte: u8) -> bool {
        if self.cmd.is_none() {
            self.cmd = Some(byte);
        } else {
            self.data.push(byte);
        }
        true
    }

    fn read(&mut self, _ack: bool) -> u8 {
        match self.reading.as_mut() {
            Some((resp, pos)) => {
                let b = resp.get(*pos).copied().unwrap_or(0xff);
                *pos += 1;
                b
            }
            None => 0xff,
        }
    }

    fn stop(&mut self) {
        if self.reading.take().is_some() {
            return;
        }
        let Some(cmd) = self.cmd else { return };
        let data = std::mem::take(&mut self.data);
        match cmd {
            CLEAR_FAULTS | VOUT_MODE | DEVICE_CODE => {}
            _ if data.is_empty() => {}
            PHASE_COUNT if data[0] & 0x07 >= PHASES_FITTED => {}
            ON_OFF_CONFIG => {
                // PU and PL read 1
                self.store.insert(cmd, vec![data[0] | 0x13]);
            }
            _ => {
                self.store.insert(cmd, data);
            }
        }
    }
}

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

const TMP464_OPEN_STATUS: u8 = 0x23;
const TMP464_CONFIGURATION: u8 = 0x30;
const TMP464_BLOCK_READ: u8 = 0x80;
const TMP464_MANUFACTURER_ID: u8 = 0xfe;
const TMP464_DEVICE_ID: u8 = 0xff;

/// The TMP464: 16-bit registers, most significant byte first; the local
/// temperature and the four remote diodes', 1/16 °C in bits 15 to 3. A
/// block read from 0x80 gives the five temperatures in a row.
pub struct Tmp464 {
    pointer: Pointer,
    regs: BTreeMap<u8, u16>,
    written: Vec<u8>,
    reading: Vec<u8>,
    read_pos: usize,
    /// °C.
    pub local: f64,
    /// Each remote diode's temperature, °C (`None`: the diode is open).
    pub remote: [Option<f64>; 4],
}

impl Default for Tmp464 {
    fn default() -> Self {
        let mut regs = BTreeMap::new();
        // every channel enabled, continuous conversion
        regs.insert(TMP464_CONFIGURATION, 0x0f9c);
        Tmp464 {
            pointer: Pointer::default(),
            regs,
            written: Vec::new(),
            reading: Vec::new(),
            read_pos: 0,
            local: 25.0,
            remote: [None; 4],
        }
    }
}

impl Tmp464 {
    fn raw(t: f64) -> u16 {
        (((t * 16.0).round().clamp(-4096.0, 4095.0) as i16) << 3) as u16
    }

    fn temperature(&self, channel: u8) -> u16 {
        match channel {
            0 => Self::raw(self.local),
            1..=4 => self.remote[usize::from(channel - 1)].map_or(0, Self::raw),
            _ => 0,
        }
    }

    fn value(&self, reg: u8) -> u16 {
        match reg {
            0x00..=0x08 => self.temperature(reg),
            TMP464_OPEN_STATUS => self
                .remote
                .iter()
                .enumerate()
                .filter(|(_, t)| t.is_none())
                .fold(0, |s, (i, _)| s | 1 << (8 + i)),
            0x21 | 0x22 => 0,
            TMP464_MANUFACTURER_ID => 0x5449,
            TMP464_DEVICE_ID => 0x1468,
            _ => self.regs.get(&reg).copied().unwrap_or(0),
        }
    }
}

impl I2cDevice for Tmp464 {
    fn start(&mut self, read: bool) -> bool {
        self.pointer.start(read);
        self.written.clear();
        if read {
            let reg = self.pointer.reg;
            self.reading = if reg == TMP464_BLOCK_READ {
                (0..5)
                    .flat_map(|c| self.temperature(c).to_be_bytes())
                    .collect()
            } else {
                self.value(reg).to_be_bytes().to_vec()
            };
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
        if self.written.len() >= 2 {
            let value = u16::from_be_bytes([self.written[0], self.written[1]]);
            self.regs.insert(self.pointer.reg, value);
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
    fn tps53647_turns_on_with_its_pin_and_sets_its_vid() {
        let mut tps = Tps53647::default();
        assert_eq!(write_read(&mut tps, &[VOUT_MODE], 1), [0x21]);
        assert_eq!(write_read(&mut tps, &[DEVICE_CODE], 2), [0xf0, 0x01]);
        // three phases, read back
        write(&mut tps, &[PHASE_COUNT, 0x02]);
        assert_eq!(write_read(&mut tps, &[PHASE_COUNT], 1), [0x02]);
        assert_eq!(tps.phases(), 3);
        // 1150 mV is code 181
        write(&mut tps, &[VOUT_COMMAND, 181, 0]);
        assert_eq!(tps.vout(), 0.0);
        tps.enabled = true;
        assert!((tps.vout() - 1.15).abs() < 1e-9);
        assert_eq!(write_read(&mut tps, &[READ_VOUT], 2), [181, 0]);
        // VOUT_MAX caps it: 1200 mV is code 191
        write(&mut tps, &[VOUT_MAX, 191, 0]);
        write(&mut tps, &[VOUT_COMMAND, 200, 0]);
        assert!((tps.vout() - 1.2).abs() < 1e-9);
        tps.allowed = false;
        assert_eq!(tps.vout(), 0.0);
    }

    #[test]
    fn tmp464_block_read_and_open_diodes() {
        let mut t = Tmp464 {
            local: 40.0,
            remote: [Some(60.5), None, Some(70.0), Some(-1.0)],
            ..Default::default()
        };
        let r = write_read(&mut t, &[TMP464_BLOCK_READ], 10);
        let temps: Vec<i16> = r
            .chunks(2)
            .map(|b| i16::from_be_bytes([b[0], b[1]]) >> 3)
            .collect();
        assert_eq!(temps, [40 * 16, 968, 0, 70 * 16, -16]);
        let open = write_read(&mut t, &[TMP464_OPEN_STATUS], 2);
        assert_eq!(u16::from_be_bytes([open[0], open[1]]), 1 << 9);
        assert_eq!(write_read(&mut t, &[TMP464_DEVICE_ID], 2), [0x14, 0x68]);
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
