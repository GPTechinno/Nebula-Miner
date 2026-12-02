//! The chain's regulator (a TPS546D24A over PMBus) and the board's
//! temperature sensors.

use embedded_hal_async::i2c::I2c;

use crate::board::{TMP451, TMP1075, TPS546};

const OPERATION: u8 = 0x01;
const CLEAR_FAULTS: u8 = 0x03;
const VOUT_MODE: u8 = 0x20;
const VOUT_COMMAND: u8 = 0x21;
const VOUT_MAX: u8 = 0x24;
const STATUS_WORD: u8 = 0x79;
const READ_VIN: u8 = 0x88;
const READ_VOUT: u8 = 0x8B;
const READ_IOUT: u8 = 0x8C;
const IC_DEVICE_ID: u8 = 0xAD;

const OPERATION_ON: u8 = 0x80;
/// The IC_DEVICE_ID of a TPS546D24A.
const DEVICE_ID: [u8; 6] = [0x54, 0x49, 0x54, 0x6D, 0x24, 0x41];
/// STATUS_WORD's OFF bit.
const STATUS_OFF: u16 = 0x0040;

/// A PMBus LINEAR11 value.
fn linear11(raw: u16) -> f32 {
    let exp = (raw as i16) >> 11;
    let mantissa = ((raw << 5) as i16) >> 5;
    f32::from(mantissa) * pow2(exp.into())
}

fn pow2(exp: i32) -> f32 {
    if exp >= 0 {
        (1u32 << exp.min(31)) as f32
    } else {
        1.0 / (1u32 << (-exp).min(31)) as f32
    }
}

pub struct Tps546 {
    /// VOUT_MODE's exponent, for VOUT_COMMAND and READ_VOUT.
    exp: i32,
}

/// What the regulator measures.
#[derive(Clone, Copy, Default)]
pub struct Reading {
    pub vin_mv: u32,
    pub vout_mv: u32,
    pub iout_ma: u32,
    pub on: bool,
}

impl Tps546 {
    /// Checks the regulator is there and reads its VOUT_MODE.
    pub async fn probe<I: I2c>(i2c: &mut I) -> Result<Self, I::Error> {
        let mut id = [0u8; 7];
        i2c.write_read(TPS546, &[IC_DEVICE_ID], &mut id).await?;
        if id[1..] != DEVICE_ID {
            defmt::warn!("TPS546: unexpected IC_DEVICE_ID {=[u8]:02x}", id);
        }
        let mut mode = [0u8];
        i2c.write_read(TPS546, &[VOUT_MODE], &mut mode).await?;
        // a signed 5-bit exponent
        let exp = i32::from(((mode[0] << 3) as i8) >> 3);
        Ok(Self { exp })
    }

    fn vout_word(&self, mv: u16) -> u16 {
        let volts = f32::from(mv) / 1000.0;
        (volts / pow2(self.exp) + 0.5) as u16
    }

    /// Sets the output to `mv` and turns it on.
    pub async fn on<I: I2c>(&self, i2c: &mut I, mv: u16) -> Result<(), I::Error> {
        i2c.write(TPS546, &[CLEAR_FAULTS]).await?;
        let max = self.vout_word(mv.saturating_add(mv / 10)).to_le_bytes();
        i2c.write(TPS546, &[VOUT_MAX, max[0], max[1]]).await?;
        let v = self.vout_word(mv).to_le_bytes();
        i2c.write(TPS546, &[VOUT_COMMAND, v[0], v[1]]).await?;
        i2c.write(TPS546, &[OPERATION, OPERATION_ON]).await
    }

    pub async fn off<I: I2c>(&self, i2c: &mut I) -> Result<(), I::Error> {
        i2c.write(TPS546, &[OPERATION, 0]).await
    }

    async fn word<I: I2c>(i2c: &mut I, cmd: u8) -> Result<u16, I::Error> {
        let mut w = [0u8; 2];
        i2c.write_read(TPS546, &[cmd], &mut w).await?;
        Ok(u16::from_le_bytes(w))
    }

    pub async fn read<I: I2c>(&self, i2c: &mut I) -> Result<Reading, I::Error> {
        let vin = linear11(Self::word(i2c, READ_VIN).await?);
        let vout = f32::from(Self::word(i2c, READ_VOUT).await?) * pow2(self.exp);
        let iout = linear11(Self::word(i2c, READ_IOUT).await?);
        let status = Self::word(i2c, STATUS_WORD).await?;
        Ok(Reading {
            vin_mv: (vin.max(0.0) * 1000.0) as u32,
            vout_mv: (vout.max(0.0) * 1000.0) as u32,
            iout_ma: (iout.max(0.0) * 1000.0) as u32,
            on: status & STATUS_OFF == 0,
        })
    }
}

/// The TMP1075's temperature, in hundredths of °C.
pub async fn tmp1075<I: I2c>(i2c: &mut I) -> Result<i16, I::Error> {
    let mut t = [0u8; 2];
    i2c.write_read(TMP1075, &[0x00], &mut t).await?;
    // 12 bits left aligned, 1/16 °C
    Ok(((i32::from(i16::from_be_bytes(t) >> 4) * 100) / 16) as i16)
}

/// The TMP451's local temperature and its remote diode's (`None` when the
/// diode is open), in hundredths of °C.
pub async fn tmp451<I: I2c>(i2c: &mut I) -> Result<(i16, Option<i16>), I::Error> {
    let mut b = [0u8];
    let mut read = async |reg: u8| -> Result<u8, I::Error> {
        i2c.write_read(TMP451, &[reg], &mut b).await?;
        Ok(b[0])
    };
    let local = temp451(read(0x00).await?, read(0x15).await?);
    let remote = temp451(read(0x01).await?, read(0x10).await?);
    // STATUS: OPEN
    let open = read(0x02).await? & 0x04 != 0;
    Ok((local, (!open).then_some(remote)))
}

/// A TMP451 reading in its default range: whole degrees, then sixteenths in
/// the high nibble of the low byte.
fn temp451(high: u8, low: u8) -> i16 {
    i16::from(high) * 100 + i16::from(low >> 4) * 100 / 16
}
