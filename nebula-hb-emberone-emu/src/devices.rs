//! The emberOne/00's own I2C devices: the chain's regulator (a TPS546D24A)
//! and the remote-diode sensor (a TMP451); its TMP1075 and [`Shared`], which
//! puts a device on the bus while the board reads and sets it, are the
//! common crate's.
//!
//! [`Shared`]: nebula_emu_common::devices::Shared

use std::collections::BTreeMap;

use nebula_emu_common::devices::Pointer;
use rp2040_rax::devices::i2c::I2cDevice;

const OPERATION: u8 = 0x01;
const CLEAR_FAULTS: u8 = 0x03;
const VOUT_MODE: u8 = 0x20;
const VOUT_COMMAND: u8 = 0x21;
const STATUS_BYTE: u8 = 0x78;
const STATUS_WORD: u8 = 0x79;
const READ_VIN: u8 = 0x88;
const READ_VOUT: u8 = 0x8b;
const READ_IOUT: u8 = 0x8c;
const READ_TEMPERATURE_1: u8 = 0x8d;
const IC_DEVICE_ID: u8 = 0xad;
const IC_DEVICE_REV: u8 = 0xae;

/// Encodes `value` in PMBus LINEAR11 (5-bit exponent, 11-bit mantissa).
pub fn linear11(value: f64) -> u16 {
    let mut exp: i32 = -16;
    while exp < 15 && (value / 2f64.powi(exp)).abs() > 1023.0 {
        exp += 1;
    }
    let mantissa = (value / 2f64.powi(exp)).round() as i32;
    (((exp & 0x1f) as u16) << 11) | ((mantissa & 0x7ff) as u16)
}

/// The TPS546D24A: PMBus commands kept as written, its output on when
/// OPERATION says so and its EN pin is high, the measurements from the
/// board.
pub struct Tps546 {
    store: BTreeMap<u8, Vec<u8>>,
    cmd: Option<u8>,
    data: Vec<u8>,
    reading: Option<(Vec<u8>, usize)>,
    /// The EN pin.
    pub enabled: bool,
    pub vin: f64,
    pub iout: f64,
    pub temperature: f64,
}

impl Default for Tps546 {
    fn default() -> Self {
        let mut store = BTreeMap::new();
        // exponent -9
        store.insert(VOUT_MODE, vec![0x17]);
        store.insert(OPERATION, vec![0x00]);
        store.insert(IC_DEVICE_ID, vec![6, 0x54, 0x49, 0x54, 0x6d, 0x24, 0x41]);
        store.insert(IC_DEVICE_REV, vec![1, 0x02]);
        Tps546 {
            store,
            cmd: None,
            data: Vec::new(),
            reading: None,
            enabled: false,
            vin: 12.0,
            iout: 0.0,
            temperature: 30.0,
        }
    }
}

impl Tps546 {
    fn byte(&self, cmd: u8) -> u8 {
        self.store
            .get(&cmd)
            .and_then(|v| v.first().copied())
            .unwrap_or(0)
    }

    fn exponent(&self) -> i32 {
        i32::from(((self.byte(VOUT_MODE) << 3) as i8) >> 3)
    }

    /// The output is on.
    pub fn output_on(&self) -> bool {
        self.enabled && self.byte(OPERATION) & 0x80 != 0
    }

    /// The output voltage, V (0 when off).
    pub fn vout(&self) -> f64 {
        if !self.output_on() {
            return 0.0;
        }
        let raw = match self.store.get(&VOUT_COMMAND) {
            Some(v) if v.len() >= 2 => u16::from_le_bytes([v[0], v[1]]),
            _ => 0,
        };
        f64::from(raw) * 2f64.powi(self.exponent())
    }

    fn response(&self, cmd: u8) -> Vec<u8> {
        let word = |v: u16| v.to_le_bytes().to_vec();
        let on = self.output_on();
        match cmd {
            READ_VIN => word(linear11(self.vin)),
            READ_IOUT => word(linear11(if on { self.iout } else { 0.0 })),
            READ_TEMPERATURE_1 => word(linear11(self.temperature)),
            READ_VOUT => word((self.vout() / 2f64.powi(self.exponent())).round() as u16),
            STATUS_BYTE => vec![if on { 0 } else { 0x40 }],
            STATUS_WORD => word(if on { 0 } else { 0x0040 }),
            _ => self.store.get(&cmd).cloned().unwrap_or_else(|| vec![0, 0]),
        }
    }
}

impl I2cDevice for Tps546 {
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
        if self.reading.take().is_none()
            && let Some(cmd) = self.cmd
            && !self.data.is_empty()
            && !matches!(cmd, CLEAR_FAULTS | VOUT_MODE | IC_DEVICE_ID | IC_DEVICE_REV)
        {
            self.store.insert(cmd, std::mem::take(&mut self.data));
        }
    }
}

/// The TMP451: 8-bit registers, local and remote temperatures in the
/// default range (0 to 127 °C, sixteenths in the low bytes' high nibble).
pub struct Tmp451 {
    pointer: Pointer,
    regs: BTreeMap<u8, u8>,
    /// °C.
    pub local: f64,
    /// The remote diode's temperature, °C (`None`: the diode is open).
    pub remote: Option<f64>,
}

impl Default for Tmp451 {
    fn default() -> Self {
        Tmp451 {
            pointer: Pointer::default(),
            regs: BTreeMap::new(),
            local: 25.0,
            remote: Some(25.0),
        }
    }
}

impl Tmp451 {
    fn split(t: f64) -> (u8, u8) {
        let sixteenths = (t.clamp(0.0, 127.9375) * 16.0).round() as u32;
        ((sixteenths >> 4) as u8, ((sixteenths & 0xf) << 4) as u8)
    }

    fn value(&self, reg: u8) -> u8 {
        let local = Self::split(self.local);
        let remote = Self::split(self.remote.unwrap_or(0.0));
        match reg {
            0x00 => local.0,
            0x01 => remote.0,
            // STATUS: OPEN
            0x02 => {
                if self.remote.is_none() {
                    0x04
                } else {
                    0
                }
            }
            0x10 => remote.1,
            0x15 => local.1,
            // the configuration and the rate, also at their read addresses
            0x03 => self.regs.get(&0x09).copied().unwrap_or(0),
            0x04 => self.regs.get(&0x0a).copied().unwrap_or(0x08),
            0xfe => 0x55,
            _ => self.regs.get(&reg).copied().unwrap_or(0),
        }
    }
}

impl I2cDevice for Tmp451 {
    fn start(&mut self, read: bool) -> bool {
        self.pointer.start(read);
        true
    }

    fn write(&mut self, byte: u8) -> bool {
        if let Some(reg) = self.pointer.write(byte) {
            self.regs.insert(reg, byte);
        }
        true
    }

    fn read(&mut self, _ack: bool) -> u8 {
        self.value(self.pointer.reg)
    }
}
